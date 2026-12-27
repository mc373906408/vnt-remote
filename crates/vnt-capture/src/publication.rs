//! A single capture producer publishes into independent latest-frame subscriptions.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::{CaptureError, CapturedFrame};

#[derive(Default)]
struct MailboxState {
    frame: Option<Arc<CapturedFrame>>,
    dropped: u64,
    closed: bool,
    cancelled: bool,
    interrupted: bool,
}

#[derive(Default)]
struct Mailbox {
    state: Mutex<MailboxState>,
    ready: Condvar,
}

struct Subscriber {
    mailbox: Arc<Mailbox>,
    fps: u32,
    next_due_us: Option<u64>,
    full_chroma: bool,
    hdr: bool,
    #[cfg(windows)]
    stage_bgra: bool,
}

impl Subscriber {
    fn accepts(&mut self, pts_ms: u64, source_fps: u32) -> bool {
        let now = pts_ms.saturating_mul(1000);
        // The producer already limits the fastest subscription. Applying a
        // second clock here discards fresh frames whenever WGC/compositor
        // arrival jitter crosses the millisecond tolerance. Only downsample
        // subscribers that actually request a slower rate than the source.
        if self.fps >= source_fps {
            self.next_due_us = Some(now + 1_000_000 / self.fps as u64);
            return true;
        }
        let next = self.next_due_us.get_or_insert(now);
        // Preserve the existing source-time cadence and millisecond tolerance.
        if now.saturating_add(1000) < *next {
            return false;
        }
        *next = next.saturating_add(1_000_000 / self.fps as u64).max(now);
        true
    }
}

pub(crate) struct Publication {
    #[cfg(windows)]
    wake: Option<crate::pacing::Event>,
    subscribers: Mutex<HashMap<u64, Subscriber>>,
    generation: AtomicU64,
    #[cfg(target_os = "linux")]
    pub snapshot_requested: AtomicBool,
    changed: Condvar,
    stopped: AtomicBool,
    pub(crate) target_fps: Arc<AtomicU32>,
    pub(crate) full_chroma: AtomicBool,
    pub(crate) hdr: AtomicBool,
    #[cfg(windows)]
    stage_bgra: AtomicBool,
}

impl Publication {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            #[cfg(windows)]
            wake: crate::pacing::Event::new(),
            subscribers: Mutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
            #[cfg(target_os = "linux")]
            snapshot_requested: AtomicBool::new(false),
            changed: Condvar::new(),
            stopped: AtomicBool::new(false),
            target_fps: Arc::new(AtomicU32::new(1)),
            full_chroma: AtomicBool::new(false),
            hdr: AtomicBool::new(false),
            #[cfg(windows)]
            stage_bgra: AtomicBool::new(false),
        })
    }

    fn notify_change(&self) {
        self.changed.notify_all();
        #[cfg(windows)]
        if let Some(wake) = &self.wake {
            wake.signal();
        }
    }
    #[cfg(windows)]
    pub(crate) fn wait_precise(&self, duration: Duration, timer: &crate::pacing::Timer) -> bool {
        let Some(wake) = &self.wake else {
            return false;
        };
        let subscribers = self.subscribers.lock().unwrap();
        if self.is_stopped() {
            return true;
        }
        wake.reset();
        drop(subscribers);
        timer.wait(wake, duration)
    }

    pub(crate) fn subscribe(self: &Arc<Self>, id: u64, fps: u32) -> Option<CaptureCancelHandle> {
        let mut subscribers = self.subscribers.lock().unwrap();
        if self.is_stopped() {
            return None;
        }
        let mailbox = Arc::new(Mailbox::default());
        subscribers.insert(
            id,
            Subscriber {
                mailbox: mailbox.clone(),
                fps,
                next_due_us: None,
                full_chroma: false,
                hdr: false,
                #[cfg(windows)]
                stage_bgra: false,
            },
        );
        self.update_rate(&subscribers);
        Some(CaptureCancelHandle {
            source: self.clone(),
            mailbox,
            id,
        })
    }

    fn update_rate(&self, subscribers: &HashMap<u64, Subscriber>) {
        #[cfg(windows)]
        self.stage_bgra.store(
            subscribers.values().any(|s| s.stage_bgra),
            Ordering::Release,
        );
        self.hdr
            .store(subscribers.values().any(|s| s.hdr), Ordering::Release);
        self.full_chroma.store(
            subscribers.values().any(|s| s.full_chroma),
            Ordering::Release,
        );
        let changed = if let Some(fps) = subscribers.values().map(|s| s.fps).max() {
            self.target_fps.swap(fps, Ordering::Relaxed) != fps
        } else {
            !self.stopped.swap(true, Ordering::AcqRel)
        };
        if changed {
            self.notify_change();
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Interrupt capture pacing on cancellation or a changed maximum frame rate.
    pub(crate) fn wait(&self, duration: Duration) {
        let subscribers = self.subscribers.lock().unwrap();
        if !self.is_stopped() {
            drop(self.changed.wait_timeout(subscribers, duration).unwrap());
        }
    }

    pub(crate) fn publish(&self, frame: Arc<CapturedFrame>) -> bool {
        #[cfg(windows)]
        if self.stage_bgra.load(Ordering::Acquire) {
            if let Some(native) = frame.native.as_ref() {
                // A failed optional prefetch leaves the GPU path available.
                let started = std::time::Instant::now();
                let _ = native.stage_bgra();
                if std::env::var_os("VNT_REGION_PROFILE").is_some() {
                    eprintln!(
                        "STAGE {} {}",
                        started.elapsed().as_micros(),
                        native.content_id()
                    );
                }
            }
        }
        let mut retired = Vec::new();
        {
            let mut subscribers = self.subscribers.lock().unwrap();
            if self.is_stopped()
                || frame.desktop_generation != self.generation.load(Ordering::Acquire)
            {
                return false;
            }
            let source_fps = self.target_fps.load(Ordering::Relaxed);
            for subscriber in subscribers.values_mut() {
                if !subscriber.accepts(frame.pts_ms, source_fps) {
                    continue;
                }
                let mut state = subscriber.mailbox.state.lock().unwrap();
                let old = state.frame.replace(frame.clone());
                if let Some(old) = old {
                    state.dropped += 1;
                    retired.push(old);
                } else {
                    // Only an empty mailbox can have a receiver waiting for a frame.
                    subscriber.mailbox.ready.notify_one();
                }
            }
        }
        // Destruction of a last pixel reference must never extend a critical section.
        drop(retired);
        true
    }

    pub(crate) fn invalidate(&self, generation: u64) -> Vec<Arc<CapturedFrame>> {
        let mut retired = Vec::new();
        let mut subscribers = self.subscribers.lock().unwrap();
        self.generation.store(generation, Ordering::Release);
        for subscriber in subscribers.values_mut() {
            subscriber.next_due_us = None;
            if let Some(frame) = subscriber.mailbox.state.lock().unwrap().frame.take() {
                retired.push(frame);
            }
        }
        self.notify_change();
        retired
    }

    /// Producer EOF (including panic) preserves the final pending frame.
    pub(crate) fn finish(&self) {
        let subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
        self.stopped.store(true, Ordering::Release);
        for subscriber in subscribers.values() {
            let mut state = subscriber
                .mailbox
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            subscriber.mailbox.ready.notify_all();
        }
        self.notify_change();
    }

    pub(crate) fn cancel(&self) {
        let mut retired = Vec::new();
        let subscribers = {
            let mut subscribers = self.subscribers.lock().unwrap_or_else(|e| e.into_inner());
            self.stopped.store(true, Ordering::Release);
            for subscriber in subscribers.values() {
                let mut state = subscriber
                    .mailbox
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.cancelled = true;
                retired.extend(state.frame.take());
                subscriber.mailbox.ready.notify_all();
            }
            std::mem::take(&mut *subscribers)
        };
        self.notify_change();
        drop(subscribers);
        drop(retired);
    }
}

/// Unique producer guard. Dropping it closes subscriptions even during unwinding.
/// It deliberately has no Clone implementation.
pub(crate) struct CapturePublisher(pub(crate) Arc<Publication>);

impl CapturePublisher {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.is_stopped()
    }

    pub(crate) fn send(&self, frame: CapturedFrame) -> bool {
        self.0.publish(Arc::new(frame))
    }

    pub(crate) fn send_shared(&self, frame: Arc<CapturedFrame>) -> bool {
        self.0.publish(frame)
    }

    pub(crate) fn source(&self) -> Arc<Publication> {
        self.0.clone()
    }
}

impl Drop for CapturePublisher {
    fn drop(&mut self) {
        self.0.finish();
    }
}

/// A cloneable cancellation handle; it never joins a capture or encoder thread.
#[derive(Clone)]
pub struct CaptureCancelHandle {
    source: Arc<Publication>,
    mailbox: Arc<Mailbox>,
    id: u64,
}

impl CaptureCancelHandle {
    pub(crate) fn source(&self) -> Arc<Publication> {
        self.source.clone()
    }

    /// Cancel only this subscription, clear pending pixels and wake its receiver.
    pub fn cancel(&self) {
        let (subscriber, retired) = {
            // All operations needing both locks take registry -> mailbox.
            let mut subscribers = self
                .source
                .subscribers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let subscriber = subscribers.remove(&self.id);
            let mut state = self.mailbox.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cancelled = true;
            let retired = state.frame.take();
            self.source.update_rate(&subscribers);
            (subscriber, retired)
        };
        self.mailbox.ready.notify_all();
        drop(subscriber);
        drop(retired);
    }

    pub fn is_cancelled(&self) -> bool {
        self.mailbox.state.lock().unwrap().cancelled
    }

    pub(crate) fn recv(&self) -> Option<Arc<CapturedFrame>> {
        let mut state = self.mailbox.state.lock().unwrap();
        loop {
            if state.cancelled {
                return None;
            }
            if let Some(frame) = state.frame.take() {
                return Some(frame);
            }
            if state.closed {
                return None;
            }
            state = self.mailbox.ready.wait(state).unwrap();
        }
    }

    /// Wake an encoder on output completion without consuming its newest capture.
    pub fn wake(&self) {
        self.mailbox.state.lock().unwrap().interrupted = true;
        self.mailbox.ready.notify_one();
    }
    /// After producer EOF, outstanding encoder callbacks still wake this mailbox.
    pub(crate) fn wait_output(&self, timeout: Duration) -> crate::CaptureEvent {
        let state = self.mailbox.state.lock().unwrap();
        let (mut state, _) = self
            .mailbox
            .ready
            .wait_timeout_while(state, timeout, |s| !s.cancelled && !s.interrupted)
            .unwrap();
        if state.cancelled {
            return crate::CaptureEvent::Closed;
        }
        state.interrupted = false;
        crate::CaptureEvent::Wake
    }
    pub(crate) fn recv_event(
        &self,
        take_frame: bool,
        timeout: Option<Duration>,
    ) -> crate::CaptureEvent {
        let mut state = self.mailbox.state.lock().unwrap();
        let deadline = timeout.and_then(|t| std::time::Instant::now().checked_add(t));
        loop {
            if state.cancelled {
                return crate::CaptureEvent::Closed;
            }
            if state.interrupted {
                state.interrupted = false;
                return crate::CaptureEvent::Wake;
            }
            if take_frame {
                if let Some(frame) = state.frame.take() {
                    return crate::CaptureEvent::Frame(frame);
                }
            }
            if state.closed {
                return crate::CaptureEvent::Closed;
            }
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return crate::CaptureEvent::Wake;
                }
                // A capture can beat the refinement timer. Recheck the mailbox
                // before reporting a timeout so fresh motion wins that race.
                state = self.mailbox.ready.wait_timeout(state, remaining).unwrap().0;
                continue;
            }
            state = self.mailbox.ready.wait(state).unwrap();
        }
    }
    pub(crate) fn set_fps(&self, fps: u32) -> Result<(), CaptureError> {
        if !(1..=144).contains(&fps) {
            return Err(CaptureError::Create("共享抓屏帧率须为 1–144".into()));
        }
        let mut subscribers = self.source.subscribers.lock().unwrap();
        if self.source.is_stopped() {
            return Err(CaptureError::Stopped);
        }
        let subscriber = subscribers.get_mut(&self.id).ok_or(CaptureError::Stopped)?;
        if subscriber.fps != fps {
            subscriber.fps = fps;
            subscriber.next_due_us = None;
        }
        self.source.update_rate(&subscribers);
        Ok(())
    }

    #[cfg(windows)]
    pub fn set_stage_bgra(&self, enabled: bool) {
        let mut subscribers = self.source.subscribers.lock().unwrap();
        if let Some(subscriber) = subscribers.get_mut(&self.id) {
            subscriber.stage_bgra = enabled;
        }
        self.source.update_rate(&subscribers);
    }
    pub fn set_hdr(&self, enabled: bool) {
        let mut subscribers = self.source.subscribers.lock().unwrap();
        if let Some(subscriber) = subscribers.get_mut(&self.id) {
            subscriber.hdr = enabled;
        }
        self.source.update_rate(&subscribers);
    }
    pub fn set_full_chroma(&self, enabled: bool) {
        let mut subscribers = self.source.subscribers.lock().unwrap();
        if let Some(subscriber) = subscribers.get_mut(&self.id) {
            subscriber.full_chroma = enabled;
        }
        self.source.update_rate(&subscribers);
    }
    pub(crate) fn dropped_frames(&self) -> u64 {
        self.mailbox.state.lock().unwrap().dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    fn frame(pts_ms: u64) -> Arc<CapturedFrame> {
        Arc::new(CapturedFrame {
            #[cfg(any(windows, target_os = "macos"))]
            native: None,
            source_monitor: None,
            desktop_generation: 0,
            cursor_embedded: false,
            captured_at: Instant::now(),
            width: 2,
            height: 2,
            bgra: vec![pts_ms as u8; 16],
            capture_ms: 0,
            pts_ms,
        })
    }

    #[test]
    fn encoder_wake_preserves_latest_frame_and_cancel_wins() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        source.publish(frame(0));
        subscriber.wake();
        assert!(matches!(
            subscriber.recv_event(true, None),
            crate::CaptureEvent::Wake
        ));
        source.publish(frame(17));
        assert!(
            matches!(subscriber.recv_event(true,None),crate::CaptureEvent::Frame(f) if f.pts_ms==17)
        );
        subscriber.wake();
        subscriber.cancel();
        assert!(matches!(
            subscriber.recv_event(true, None),
            crate::CaptureEvent::Closed
        ));
    }

    #[test]
    fn capture_arriving_before_refinement_deadline_wins() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        let producer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            source.publish(frame(17));
        });
        assert!(matches!(
            subscriber.recv_event(true, Some(Duration::from_secs(2))),
            crate::CaptureEvent::Frame(f) if f.pts_ms == 17
        ));
        producer.join().unwrap();
        assert!(matches!(
            subscriber.recv_event(true, Some(Duration::ZERO)),
            crate::CaptureEvent::Wake
        ));
    }

    #[test]
    fn encoder_completion_after_eof_preserves_final_capture_and_cancel_wakes() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        source.publish(frame(17));
        source.finish();
        assert!(matches!(
            subscriber.recv_event(false, None),
            crate::CaptureEvent::Closed
        ));
        let receiver = subscriber.clone();
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            done.send(receiver.wait_output(Duration::from_secs(2)))
                .unwrap();
        });
        // Producer EOF must not masquerade as completion of a pending encode.
        assert!(result.recv_timeout(Duration::from_millis(30)).is_err());
        subscriber.wake();
        assert!(matches!(
            result.recv_timeout(Duration::from_secs(1)).unwrap(),
            crate::CaptureEvent::Wake
        ));
        worker.join().unwrap();
        assert!(matches!(
            subscriber.recv_event(true, None),
            crate::CaptureEvent::Frame(f) if f.pts_ms == 17
        ));
        let receiver = subscriber.clone();
        let (done, result) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            done.send(receiver.wait_output(Duration::from_secs(2)))
                .unwrap();
        });
        subscriber.cancel();
        assert!(matches!(
            result.recv_timeout(Duration::from_secs(1)).unwrap(),
            crate::CaptureEvent::Closed
        ));
        worker.join().unwrap();
    }

    #[test]
    fn full_chroma_tracks_subscriber_lifetime() {
        let source = Publication::new();
        let a = source.subscribe(0, 60).unwrap();
        let b = source.subscribe(1, 60).unwrap();
        a.set_full_chroma(true);
        assert!(source.full_chroma.load(Ordering::Acquire));
        b.set_full_chroma(false);
        assert!(source.full_chroma.load(Ordering::Acquire));
        a.cancel();
        assert!(!source.full_chroma.load(Ordering::Acquire));
    }

    #[test]
    fn fanout_shares_pixels_and_slow_subscribers_only_drop_their_own_frames() {
        let source = Publication::new();
        let fast = source.subscribe(0, 60).unwrap();
        let slow = source.subscribe(1, 60).unwrap();
        let first = frame(0);
        source.publish(first.clone());
        let held = fast.recv().unwrap();
        assert!(Arc::ptr_eq(&first, &held));
        for pts in [17, 34] {
            let latest = frame(pts);
            source.publish(latest.clone());
            assert!(Arc::ptr_eq(&latest, &fast.recv().unwrap()));
        }
        assert_eq!(slow.recv().unwrap().pts_ms, 34);
        assert_eq!(slow.dropped_frames(), 2);
        assert_eq!(fast.dropped_frames(), 0);
        assert_eq!(held.bgra, [0; 16]);
        source.publish(frame(50));
        assert!(Arc::ptr_eq(&fast.recv().unwrap(), &slow.recv().unwrap()));
    }

    #[test]
    fn each_subscription_keeps_its_requested_cadence_without_counting_rate_skips() {
        let source = Publication::new();
        let subscribers: Vec<_> = [30, 60, 120]
            .into_iter()
            .enumerate()
            .map(|(id, fps)| (source.subscribe(id as u64, fps).unwrap(), fps))
            .collect();
        for tick in 0..120 {
            source.publish(frame(tick * 1000 / 120));
        }
        for (subscriber, fps) in subscribers {
            assert_eq!(subscriber.dropped_frames() + 1, fps as u64);
        }
    }

    #[test]
    fn compositor_jitter_does_not_drop_frames_for_the_fastest_subscriber() {
        let source = Publication::new();
        let fast = source.subscribe(0, 60).unwrap();
        let slow = source.subscribe(1, 30).unwrap();
        // An alternating 20/13 ms compositor cadence averages 60 fps. A
        // second 60 Hz limiter used to discard every short interval.
        for pts in [0, 20, 33, 53, 66, 86, 100, 120, 133, 153, 166, 186] {
            source.publish(frame(pts));
        }
        assert_eq!(fast.dropped_frames() + 1, 12);
        assert_eq!(slow.dropped_frames() + 1, 6);
        assert_eq!(fast.recv().unwrap().pts_ms, 186);
        fast.cancel();
        // Once the source slows to 30 Hz, its remaining subscriber also
        // accepts every produced frame rather than retaining the old phase.
        source.publish(frame(200));
        assert_eq!(slow.recv().unwrap().pts_ms, 200);
    }

    #[test]
    fn changing_rate_resets_one_cadence_and_cancellation_lowers_the_source_rate() {
        let source = Publication::new();
        let fast = source.subscribe(0, 60).unwrap();
        let slow = source.subscribe(1, 30).unwrap();
        for (rate, maximum) in [(20, 30), (90, 90), (10, 30)] {
            fast.set_fps(rate).unwrap();
            assert_eq!(source.target_fps.load(Ordering::Relaxed), maximum);
        }
        source.publish(frame(0));
        fast.recv().unwrap();
        fast.set_fps(60).unwrap();
        source.publish(frame(1));
        assert_eq!(fast.recv().unwrap().pts_ms, 1);
        assert_eq!(slow.dropped_frames(), 0);
        fast.cancel();
        assert_eq!(source.target_fps.load(Ordering::Relaxed), 30);
        assert!(!source.is_stopped());
        assert!(fast.set_fps(30).is_err());
        assert!(slow.set_fps(0).is_err());
        assert!(slow.set_fps(145).is_err());
        slow.cancel();
        assert!(source.is_stopped());
        assert!(!source.publish(frame(2)));
        assert!(source.subscribe(2, 30).is_none());
    }

    #[test]
    fn cancelled_and_evicted_pixels_are_released_with_live_handles() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        let pixels = frame(0);
        let first = Arc::downgrade(&pixels);
        source.publish(pixels);
        let pixels = frame(17);
        let last = Arc::downgrade(&pixels);
        source.publish(pixels);
        assert!(first.upgrade().is_none());
        assert!(last.upgrade().is_some());
        subscriber.cancel();
        assert!(last.upgrade().is_none());
        assert!(subscriber.recv().is_none());
        assert!(source.subscribers.lock().unwrap().is_empty());
    }

    #[test]
    fn consumed_pixels_are_not_retained_by_the_publisher() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        let pixels = frame(0);
        let weak = Arc::downgrade(&pixels);
        source.publish(pixels);
        drop(subscriber.recv().unwrap());
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn producer_eof_delivers_pending_pixels_then_ends() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        source.publish(frame(0));
        drop(CapturePublisher(source.clone()));
        assert_eq!(subscriber.recv().unwrap().pts_ms, 0);
        assert!(subscriber.recv().is_none());
        assert!(subscriber.set_fps(30).is_err());
    }

    #[test]
    fn explicit_source_cancel_discards_pixels_even_after_eof() {
        let source = Publication::new();
        let a = source.subscribe(0, 60).unwrap();
        let b = source.subscribe(1, 30).unwrap();
        let pixels = frame(0);
        let weak = Arc::downgrade(&pixels);
        source.publish(pixels);
        source.finish();
        source.cancel();
        assert!(weak.upgrade().is_none());
        assert!(a.recv().is_none());
        assert!(b.recv().is_none());
        assert!(a.is_cancelled() && b.is_cancelled());
    }

    fn check_wakeup(action: impl FnOnce(&Arc<Publication>, &CaptureCancelHandle)) {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 60).unwrap();
        let receiver = subscriber.clone();
        let (done, result) = mpsc::channel();
        let (started, entered) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            started.send(()).unwrap();
            done.send(receiver.recv()).unwrap();
        });
        entered.recv().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        action(&source, &subscriber);
        let received = result.recv_timeout(Duration::from_secs(1));
        if received.is_err() {
            source.cancel();
        }
        worker.join().unwrap();
        assert!(received.is_ok(), "subscriber did not wake");
    }

    #[test]
    fn arrival_cancel_and_eof_wake_receivers_without_polling() {
        check_wakeup(|source, _| {
            source.publish(frame(0));
        });
        check_wakeup(|_, subscriber| subscriber.cancel());
        check_wakeup(|source, _| source.finish());
        check_wakeup(|source, _| source.cancel());
    }

    #[test]
    fn producer_panic_wakes_all_blocked_subscribers() {
        let source = Publication::new();
        let a = source.subscribe(0, 60).unwrap();
        let b = source.subscribe(1, 30).unwrap();
        let producer = CapturePublisher(source.clone());
        let thread = std::thread::spawn(move || {
            let _guard = producer;
            panic!("simulated capture failure");
        });
        assert!(thread.join().is_err());
        assert!(a.recv().is_none());
        assert!(b.recv().is_none());
    }

    #[test]
    fn stalled_subscribers_never_apply_capacity_backpressure() {
        let source = Publication::new();
        let subscriber = source.subscribe(0, 120).unwrap();
        let producer = source.clone();
        let (done, result) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            for tick in 0..2000 {
                assert!(producer.publish(frame(tick * 10)));
            }
            done.send(()).unwrap();
        });
        let completed = result.recv_timeout(Duration::from_secs(2));
        if completed.is_err() {
            source.cancel();
        }
        thread.join().unwrap();
        assert!(completed.is_ok());
        assert_eq!(subscriber.recv().unwrap().pts_ms, 19990);
        assert_eq!(subscriber.dropped_frames(), 1999);
    }

    #[test]
    #[ignore = "explicit direct-publication microbenchmark"]
    fn publication_cost() {
        for count in [1, 8, 32] {
            let source = Publication::new();
            let subscribers: Vec<_> = (0..count)
                .map(|id| source.subscribe(id, 120).unwrap())
                .collect();
            let started = Instant::now();
            for tick in 0..100_000 {
                source.publish(frame(tick * 10));
            }
            eprintln!(
                "PUBLICATION {count} stalled subscribers: {:.3} us/frame",
                started.elapsed().as_secs_f64() * 10.0
            );
            drop(subscribers);
        }
    }
}

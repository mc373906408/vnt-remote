use crate::CapturePublisher;
use std::time::{Duration, Instant};

/// Keep the requested cadence across timer overshoot and short driver stalls.
/// Do not add each wakeup's scheduling delay to every subsequent frame.
#[derive(Default)]
pub(crate) struct FramePacer {
    fps: u32,
    deadline: Option<Instant>,
    #[cfg(windows)]
    timer: Timer,
    #[cfg(windows)]
    dxgi: DxgiPacer,
}
impl FramePacer {
    fn advance(&mut self, fps: u32, started: Instant, now: Instant) -> Instant {
        if fps == 0 {
            self.deadline = None;
            self.fps = 0;
            return now;
        }
        let interval = Duration::from_nanos(1_000_000_000 / fps as u64);
        let anchor = if self.fps == fps {
            self.deadline.unwrap_or(started)
        } else {
            started
        };
        let mut next = anchor + interval;
        // A long idle period or driver hang must not produce a catch-up burst.
        if now.saturating_duration_since(next) >= interval {
            next = now;
        }
        self.fps = fps;
        self.deadline = Some(next);
        next
    }
    pub(crate) fn wait(&mut self, tx: &CapturePublisher, fps: u32, started: Instant) {
        let next = self.advance(fps, started, Instant::now());
        self.wait_until(tx, next);
    }

    #[cfg(windows)]
    pub(crate) fn capture_timeout_ms(&self) -> u32 {
        self.dxgi.timeout_ms(Instant::now())
    }

    /// A pending picture stays in the native pool while DXGI waits for a newer
    /// one. Only publishing new pixels spends a slot in the requested cadence.
    #[cfg(windows)]
    pub(crate) fn dxgi_timestamp(
        &mut self,
        tx: &CapturePublisher,
        frame: &crate::NativeFrame,
        refresh_hz: Option<u32>,
        started: Instant,
    ) -> Option<Instant> {
        let fps = tx
            .source()
            .target_fps
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(1);
        let now = Instant::now();
        let fresh = self.dxgi.last_content != Some(frame.content_id());
        let presented = if fresh && frame.desktop_present_qpc > 0 {
            let present_us = vnt_proto::transport::qpc_us(frame.desktop_present_qpc);
            let age_us = vnt_proto::transport::now_us().saturating_sub(present_us);
            now.checked_sub(Duration::from_micros(age_us))
                .unwrap_or(started)
        } else {
            started
        };
        self.dxgi
            .publish_at(fps, refresh_hz, frame.content_id(), now, presented)
            .then_some(presented)
    }

    fn wait_until(&self, tx: &CapturePublisher, next: Instant) {
        let wait = next.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            #[cfg(windows)]
            if tx.source().wait_precise(wait, &self.timer) {
                return;
            }
            tx.source().wait(wait);
        }
    }
}

#[cfg(windows)]
#[derive(Default)]
struct DxgiPacer {
    fps: u32,
    due: Option<Instant>,
    last_content: Option<u64>,
    last_update: Option<(u64, Instant)>,
    last_publish: Option<Instant>,
    pending: bool,
}

#[cfg(windows)]
impl DxgiPacer {
    fn timeout_ms(&self, now: Instant) -> u32 {
        match self.due.filter(|_| self.pending) {
            Some(due) => due
                .saturating_duration_since(now)
                .as_micros()
                .div_ceil(1000)
                .min(16) as u32,
            None => 16,
        }
    }

    #[cfg(test)]
    fn publish(&mut self, fps: u32, refresh_hz: Option<u32>, content: u64, now: Instant) -> bool {
        self.publish_at(fps, refresh_hz, content, now, now)
    }

    fn publish_at(
        &mut self,
        fps: u32,
        refresh_hz: Option<u32>,
        content: u64,
        now: Instant,
        presented: Instant,
    ) -> bool {
        let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps));
        if self.last_content == Some(content) {
            // Keep static desktop maintenance and recovery responsive without
            // letting a timeout immediately before a refresh delay that refresh.
            if self.last_publish.is_some_and(|last| {
                now.duration_since(last) < interval.max(Duration::from_millis(32))
            }) {
                return false;
            }
        } else {
            let slack = (interval / 8).min(Duration::from_millis(2));
            // At native refresh DXGI already paces new images. A second
            // clock drifts behind it and eventually skips a refresh.
            let limit = refresh_hz.is_none_or(|hz| hz > fps);
            let mut due = self.due.filter(|_| limit && self.fps == fps);
            // A virtual 120 Hz output can actually update at 60.03 Hz. Follow
            // fractional drift (up to 0.1%) on consecutive source updates near
            // the requested cadence. Never adjust again on timeout or cursor wakes.
            if let Some((id, last)) = self.last_update {
                let gap = presented.saturating_duration_since(last);
                if id != content && gap.abs_diff(interval) <= slack {
                    due = due.map(|deadline| {
                        let early = (deadline + slack).saturating_duration_since(presented);
                        deadline - early.min(interval / 1000)
                    });
                }
            }
            self.last_update = Some((content, presented));
            self.due = due;
            self.pending = due.is_some_and(|deadline| now < deadline);
            if self.pending {
                return false;
            }
            self.fps = fps;
            self.due = limit.then(|| {
                // Preserve phase across short stalls. After a longer gap,
                // start a new cadence instead of sending a catch-up burst.
                match due {
                    Some(deadline) if now.duration_since(deadline) < interval / 2 => {
                        deadline + interval
                    }
                    _ => presented.max(now - interval / 2) + interval - slack,
                }
            });
            self.last_content = Some(content);
        }
        self.last_publish = Some(now);
        true
    }
}

#[cfg(windows)]
pub(crate) struct Event(isize);
#[cfg(windows)]
impl Event {
    pub fn new() -> Option<Self> {
        use windows::Win32::System::Threading::CreateEventW;
        unsafe {
            CreateEventW(None, true, false, None)
                .ok()
                .map(|h| Self(h.0 as isize))
        }
    }
    pub fn handle(&self) -> windows::Win32::Foundation::HANDLE {
        windows::Win32::Foundation::HANDLE(self.0 as *mut _)
    }
    pub fn signal(&self) {
        unsafe {
            let _ = windows::Win32::System::Threading::SetEvent(self.handle());
        }
    }
    pub fn reset(&self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ResetEvent(self.handle());
        }
    }
}
#[cfg(windows)]
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle());
        }
    }
}

#[cfg(windows)]
pub(crate) struct Timer(Option<Event>);
#[cfg(windows)]
impl Default for Timer {
    fn default() -> Self {
        use windows::Win32::System::Threading::*;
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .or_else(|_| CreateWaitableTimerExW(None, None, Default::default(), TIMER_ALL_ACCESS.0))
        };
        Self(timer.ok().map(|h| Event(h.0 as isize)))
    }
}
#[cfg(windows)]
impl Timer {
    pub fn wait(&self, event: &Event, duration: Duration) -> bool {
        use windows::Win32::System::Threading::*;
        let Some(timer) = &self.0 else {
            return false;
        };
        let due = -(duration.as_nanos().div_ceil(100).min(i64::MAX as u128) as i64).max(1);
        unsafe {
            if SetWaitableTimerEx(timer.handle(), &due, 0, None, None, None, 0).is_err() {
                return false;
            }
            WaitForMultipleObjects(&[event.handle(), timer.handle()], false, INFINITE);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn dxgi_timeouts_do_not_consume_a_refresh_or_delay_motion_after_idle() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut pacer = DxgiPacer::default();
        assert!(pacer.publish(60, Some(60), 1, start));
        assert!(!pacer.publish(60, Some(60), 1, at(16)));
        assert!(pacer.publish(60, Some(60), 2, at(17)));
        assert!(pacer.publish(60, Some(60), 2, at(85)));
        assert!(pacer.publish(60, Some(60), 3, at(86)));
        assert!(pacer.publish(60, Some(60), 4, at(98)));
    }

    #[cfg(windows)]
    #[test]
    fn dxgi_keeps_only_the_latest_pending_picture_until_due() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut pacer = DxgiPacer::default();
        assert!(pacer.publish(50, Some(144), 1, start));
        assert!(!pacer.publish(50, Some(144), 2, at(6)));
        assert_eq!(pacer.timeout_ms(at(6)), 12);
        assert!(!pacer.publish(50, Some(144), 3, at(12)));
        assert_eq!(pacer.timeout_ms(at(12)), 6);
        assert!(pacer.publish(50, Some(144), 3, at(20)));
        assert_eq!(pacer.timeout_ms(at(20)), 16);
        assert!(pacer.publish(120, Some(144), 4, at(28)));
    }

    #[cfg(windows)]
    #[test]
    fn dxgi_late_delivery_does_not_delay_following_on_time_frames() {
        let start = Instant::now();
        let mut pacer = DxgiPacer::default();
        // A 120 Hz virtual monitor can deliver only 60 desktop updates per
        // second. A single slow acquisition must not shift the whole stream.
        for i in 0..1800 {
            let refresh = start + Duration::from_nanos(i * 16_658_600);
            let late = if i == 0 || i % 20 == 10 { 5 } else { 0 };
            let now = refresh + Duration::from_millis(late);
            assert!(
                pacer.publish_at(60, Some(120), i, now, refresh),
                "delayed frame {i}"
            );
        }

        // A long idle gap must not allow a catch-up burst.
        let resume = start + Duration::from_secs(32);
        assert!(pacer.publish(60, Some(120), 1800, resume));
        assert!(!pacer.publish(60, Some(120), 1801, resume + Duration::from_millis(8)));
    }

    #[cfg(windows)]
    #[test]
    fn dxgi_downsampling_keeps_the_requested_rate_with_fractional_refresh() {
        let start = Instant::now();
        let mut pacer = DxgiPacer::default();
        let mut published = 0;
        for i in 0..7200 {
            let refresh = start + Duration::from_nanos(i * 8_329_300);
            if pacer.publish(60, Some(120), i, refresh) {
                published += 1;
            } else {
                let wait = Duration::from_millis(pacer.timeout_ms(refresh).into());
                if wait < Duration::from_nanos(8_329_300)
                    && pacer.publish(60, Some(120), i, refresh + wait)
                {
                    published += 1;
                }
            }
        }
        // 7,200 updates at 120.058 Hz span just under 59.972 seconds.
        assert_eq!(published, 3599);
    }

    #[cfg(windows)]
    #[test]
    fn dxgi_millisecond_rounding_does_not_accumulate_after_a_late_wakeup() {
        let start = Instant::now();
        let mut pacer = DxgiPacer::default();
        for i in 0..600 {
            let refresh = start + Duration::from_nanos(i * 16_666_667);
            let now = refresh + Duration::from_millis(if i % 20 == 0 { 4 } else { 0 });
            if !pacer.publish(60, None, i, now) {
                let wait = pacer.timeout_ms(now);
                assert!(wait <= 2);
                assert!(pacer.publish(60, None, i, now + Duration::from_millis(wait.into())));
            }
        }
    }
    #[test]
    fn a_short_slow_frame_does_not_permanently_reduce_the_capture_rate() {
        let start = Instant::now();
        let mut pacer = FramePacer::default();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(pacer.advance(50, at(0), at(5)), at(20));
        assert_eq!(pacer.advance(50, at(22), at(42)), at(40));
        assert_eq!(pacer.advance(50, at(42), at(47)), at(60));
    }
    #[test]
    fn idle_gaps_and_rate_changes_reset_the_schedule_without_bursts() {
        let start = Instant::now();
        let mut pacer = FramePacer::default();
        let at = |ms| start + Duration::from_millis(ms);
        pacer.advance(50, at(0), at(5));
        assert_eq!(pacer.advance(50, at(20), at(250)), at(250));
        assert_eq!(pacer.advance(50, at(250), at(255)), at(270));
        assert_eq!(pacer.advance(25, at(270), at(275)), at(310));
    }
}

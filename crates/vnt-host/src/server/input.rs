//! Input injection never runs on a network reader or Tokio executor thread.
use super::{agent_message, apply_input, HeldInput, InputOutcome};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use vnt_proto::{control::ControlMessage, pb};
enum Work {
    Input(pb::InputEvent, u64, Instant),
    Reset,
}
#[derive(Default)]
struct Queue {
    pending: VecDeque<Work>,
    closed: bool,
}
pub(super) struct Dispatcher {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}
impl Dispatcher {
    pub fn new(
        injector: Arc<dyn vnt_input::InputInjector + Send + Sync>,
        ticket: Arc<AtomicU64>,
        desktop: Option<Arc<vnt_capture::DesktopCapture>>,
        allowed: Arc<dyn Fn() -> bool + Send + Sync>,
        feedback: tokio::sync::mpsc::Sender<ControlMessage>,
    ) -> std::io::Result<Self> {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let worker_queue = queue.clone();
        let worker = std::thread::Builder::new()
            .name("remote-input".into())
            .spawn(move || {
                let mut held = HeldInput::default();
                let mut held_generation = 0;
                let mut available = None;
                let mut last_error = Instant::now();
                let mut last_activity = Instant::now();
                let mut expired = false;
                let mut last_ack = Instant::now() - Duration::from_secs(1);
                let mut keys_received = 0u64;
                let mut keys_applied = 0u64;
                let mut keys_failed = 0u64;
                loop {
                    let work = {
                        let mut q = worker_queue.0.lock().unwrap();
                        while q.pending.is_empty() && !q.closed {
                            let (next, _) = worker_queue
                                .1
                                .wait_timeout(q, Duration::from_millis(25))
                                .unwrap();
                            q = next;
                            if !allowed()
                                || last_activity.elapsed()
                                    >= Duration::from_millis(vnt_proto::input::LEASE_MS)
                            {
                                break;
                            }
                        }
                        if q.closed {
                            break;
                        }
                        q.pending.pop_front()
                    };
                    if !allowed()
                        || last_activity.elapsed()
                            >= Duration::from_millis(vnt_proto::input::LEASE_MS)
                    {
                        held.release_all(&*injector);
                        // Keep the cumulative baseline: elapsed motion is discarded below.
                        held.keys.clear();
                        held.buttons.clear();
                        expired = true;
                    }
                    let Some(work) = work else {
                        continue;
                    };
                    let Work::Input(event, generation, queued) = work else {
                        held.release_all(&*injector);
                        held = Default::default();
                        last_activity = Instant::now();
                        expired = false;
                        continue;
                    };
                    let key = matches!(event.ev, Some(pb::input_event::Ev::Key(_)));
                    if key {
                        keys_received += 1;
                    }
                    if !allowed() || desktop.as_ref().is_some_and(|d| !d.accepts(generation)) {
                        continue;
                    }
                    if queued.elapsed() >= Duration::from_millis(vnt_proto::input::LEASE_MS) {
                        continue;
                    }
                    last_activity = Instant::now();
                    if held_generation != generation {
                        held.release_all(&*injector);
                        held = Default::default();
                        held_generation = generation;
                    }
                    if expired {
                        if let Some(pb::input_event::Ev::MouseRelative(relative)) = event.ev {
                            held.relative = relative;
                            expired = false;
                        }
                    }
                    ticket.store(generation, Ordering::Release);
                    let started = Instant::now();
                    let execute_start_us = vnt_proto::transport::now_us();
                    let result = apply_input(&*injector, &event, &mut held);
                    let execute_end_us = vnt_proto::transport::now_us();
                    let (ok, reason) = match result {
                        InputOutcome::Applied => (true, String::new()),
                        InputOutcome::Rejected => continue,
                        InputOutcome::Failed(error) => (false, format!("键鼠输入失败：{error}")),
                    };
                    if key {
                        if ok {
                            keys_applied += 1;
                        } else {
                            keys_failed += 1;
                        }
                    }
                    if last_ack.elapsed() >= Duration::from_millis(50) {
                        if let Some(order) =
                            event.order.filter(|o| o.sequence != 0 && o.sent_us != 0)
                        {
                            let ack = pb::InputExecution {
                                sequence: order.sequence,
                                client_sent_us: order.sent_us,
                                host_received_us: execute_start_us.saturating_sub(
                                    started.saturating_duration_since(queued).as_micros() as u64,
                                ),
                                execute_start_us,
                                execute_end_us,
                                applied: ok,
                            };
                            if feedback
                                .try_send(ControlMessage::InputExecution(ack))
                                .is_ok()
                            {
                                last_ack = Instant::now();
                            }
                        }
                    }
                    if queued.elapsed().as_millis() >= 50 {
                        tracing::debug!(
                            queue_ms = started.duration_since(queued).as_secs_f64() * 1000.,
                            execute_ms = started.elapsed().as_secs_f64() * 1000.,
                            "输入调度延迟"
                        );
                    }
                    if available != Some(ok) || (!ok && last_error.elapsed().as_secs() >= 5) {
                        let state = pb::DesktopState {
                            ready: true,
                            reason,
                            ..Default::default()
                        };
                        let message = if desktop.is_some() {
                            agent_message(
                                generation,
                                pb::agent_message::Payload::InputFeedback(state),
                            )
                        } else {
                            ControlMessage::DesktopState(state)
                        };
                        let _ = feedback.try_send(message);
                        available = Some(ok);
                        if !ok {
                            last_error = Instant::now();
                        }
                    }
                }
                held.release_all(&*injector);
                if keys_received > 0 {
                    tracing::info!(
                        keys_received,
                        keys_applied,
                        keys_failed,
                        skipped = keys_received - keys_applied - keys_failed,
                        "被控键盘事件统计"
                    );
                }
            })?;
        Ok(Self {
            queue,
            worker: Some(worker),
        })
    }
    pub fn push(&self, event: pb::InputEvent, generation: u64) -> bool {
        if !vnt_proto::validation::valid_input(&event) {
            return true;
        }
        let mut q = self.queue.0.lock().unwrap();
        if q.closed {
            return false;
        }
        if vnt_proto::input::is_move(&event) {
            if let Some(Work::Input(previous, epoch, at)) = q.pending.back_mut() {
                if *epoch == generation && vnt_proto::input::is_move(previous) {
                    *previous = event;
                    *at = Instant::now();
                    return true;
                }
            }
        }
        if q.pending.len() >= 128 {
            q.pending.clear();
            q.pending.push_back(Work::Reset);
            self.queue.1.notify_one();
            return false;
        }
        q.pending
            .push_back(Work::Input(event, generation, Instant::now()));
        self.queue.1.notify_one();
        true
    }
    pub fn reset(&self) {
        let mut q = self.queue.0.lock().unwrap();
        q.pending.clear();
        q.pending.push_back(Work::Reset);
        self.queue.1.notify_one();
    }
}
impl Drop for Dispatcher {
    fn drop(&mut self) {
        {
            let mut q = self.queue.0.lock().unwrap();
            q.closed = true;
            q.pending.clear();
            self.queue.1.notify_one();
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Injector(
        std::sync::mpsc::Sender<(String, f32)>,
        Arc<(Mutex<bool>, Condvar)>,
    );
    impl vnt_input::InputInjector for Injector {
        fn mouse_relative(&self, dx: i32, _: i32) -> vnt_input::InputResult<()> {
            self.0.send(("relative".into(), dx as f32)).unwrap();
            Ok(())
        }
        fn mouse_move(&self, x: f32, _: f32) -> vnt_input::InputResult<()> {
            self.0.send(("move".into(), x)).unwrap();
            if x == 0.0 {
                let mut blocked = self.1 .0.lock().unwrap();
                while *blocked {
                    blocked = self.1 .1.wait(blocked).unwrap();
                }
            }
            Ok(())
        }
        fn mouse_button(
            &self,
            _: vnt_input::MouseButton,
            down: bool,
        ) -> vnt_input::InputResult<()> {
            self.0
                .send((if down { "down" } else { "up" }.into(), 0.))
                .unwrap();
            Ok(())
        }
        fn key(&self, _: u16, _: bool, _: bool) -> vnt_input::InputResult<()> {
            Ok(())
        }
        fn wheel(&self, _: f32, _: f32) -> vnt_input::InputResult<()> {
            Ok(())
        }
    }
    #[test]
    fn lease_expires_without_network_or_video_and_coalesced_totals_preserve_motion() {
        let (tx, rx) = std::sync::mpsc::channel();
        let injector = Arc::new(Injector(tx, Arc::new((Mutex::new(false), Condvar::new()))));
        let (feedback, _) = tokio::sync::mpsc::channel(8);
        let dispatch = Dispatcher::new(
            injector,
            Default::default(),
            None,
            Arc::new(|| true),
            feedback,
        )
        .unwrap();
        let movement = |x| pb::InputEvent {
            order: None,
            ev: Some(pb::input_event::Ev::MouseRelative(pb::MouseRelative {
                total_x: x,
                total_y: 0,
            })),
        };
        dispatch.push(movement(10), 0);
        let timeout = Duration::from_secs(2);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("relative".into(), 10.));
        dispatch.push(movement(30), 0);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("relative".into(), 20.));
        dispatch.push(
            pb::InputEvent {
                order: None,
                ev: Some(pb::input_event::Ev::MouseButton(pb::MouseButtonEvent {
                    button: 1,
                    down: true,
                })),
            },
            0,
        );
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("down".into(), 0.));
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("up".into(), 0.));
        dispatch.push(
            pb::InputEvent {
                order: None,
                ev: Some(pb::input_event::Ev::Heartbeat(pb::InputHeartbeat {})),
            },
            0,
        );
        dispatch.push(movement(50), 0);
        assert!(
            rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "expired motion must not replay"
        );
        dispatch.push(movement(55), 0);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("relative".into(), 5.));
    }
    #[test]
    fn worker_coalesces_only_adjacent_moves_and_releases_held_buttons_on_drop() {
        let (tx, rx) = std::sync::mpsc::channel();
        let gate = Arc::new((Mutex::new(true), Condvar::new()));
        let injector = Arc::new(Injector(tx, gate.clone()));
        let (feedback, _) = tokio::sync::mpsc::channel(8);
        let dispatch = Dispatcher::new(
            injector,
            Default::default(),
            None,
            Arc::new(|| true),
            feedback,
        )
        .unwrap();
        let movement = |x| pb::InputEvent {
            ev: Some(pb::input_event::Ev::MouseMove(pb::MouseMove { x, y: 0.5 })),
            order: None,
        };
        dispatch.push(movement(0.), 0);
        let timeout = std::time::Duration::from_secs(2);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("move".into(), 0.));
        dispatch.push(movement(0.1), 0);
        dispatch.push(movement(0.2), 0);
        dispatch.push(
            pb::InputEvent {
                ev: Some(pb::input_event::Ev::MouseButton(pb::MouseButtonEvent {
                    button: 1,
                    down: true,
                })),
                order: None,
            },
            0,
        );
        dispatch.push(movement(0.3), 0);
        dispatch.push(movement(0.4), 0);
        assert_eq!(dispatch.queue.0.lock().unwrap().pending.len(), 3);
        *gate.0.lock().unwrap() = false;
        gate.1.notify_one();
        for wanted in [("move", 0.2), ("down", 0.), ("move", 0.4)] {
            assert_eq!(
                rx.recv_timeout(timeout).unwrap(),
                (wanted.0.into(), wanted.1)
            );
        }
        drop(dispatch);
        assert_eq!(rx.recv_timeout(timeout).unwrap(), ("up".into(), 0.));
    }
}

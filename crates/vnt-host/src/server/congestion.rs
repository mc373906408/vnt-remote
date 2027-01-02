//! 拥塞控制：关键帧节流、接收端反馈驱动的码率/帧率自适应。
//!
//! 要防的死循环：拥塞丢帧 → 每个丢包都请求关键帧 → 大关键帧突发发送 →
//! 更拥塞。旧代码在发送队列每次打满时都置关键帧标志，持续拥塞下等于
//! 每帧都发 IDR（数倍于 P 帧），链路永远排不空。
//!
//! - [`SendCongestion`]：发送预算收紧时先减少编码提交，保留每帧码量和
//!   会话分辨率。持续丢帧和发送压力施加的限制在链路稳定后逐级解除。
//!
//! 其他组件：
//! - [`KeyframeGate`]：所有关键帧请求（发送队列打满、客户端
//!   `RequestKeyframe`）共用一秒两次的预算。等待时继续发送普通画面。

mod adaptive;
pub use adaptive::{FeedbackInbox, FeedbackSample, SendCongestion};

use std::sync::Mutex;
use std::time::{Duration, Instant};

use vnt_proto::recovery::IdrPacer;

/// 客户端重复请求关键帧、且 IDR 已欠这么久，才算"接收端受害"证据。
/// 即使上次提前重试用尽了一秒的预算，仍留出 500 ms 的调度余量。
const RECEIVER_DISTRESS_AFTER: Duration = Duration::from_millis(1500);

/// 关键帧闸门：跨线程共享（会话 reader 与管线线程）。
/// 内部互斥锁从不在调用方代码执行期间持有。
pub struct KeyframeGate {
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    /// 有未满足的关键帧需求（丢帧后重建参考链 / 客户端请求）。
    wanted: bool,
    /// 紧急需求：不受节流间隔限制（首帧、分辨率变化——客户端要凭 IDR
    /// 重配解码器，晚一个间隔就是一两秒花屏）。
    urgent: bool,
    /// `wanted` 由 false 转 true 的时刻（判断接收端是否等太久）。
    wanted_since: Option<Instant>,
    receiver_request: bool,
    last_was_response: bool,
    /// 首帧和编码器自行产生的 IDR 也需要留出发送间隔，但不占普通恢复配额。
    last_automatic: Option<Instant>,
    responses: IdrPacer,
}

impl KeyframeGate {
    /// 新闸门：首帧即关键帧。
    pub fn new() -> Self {
        Self {
            state: Mutex::new(GateState {
                wanted: true,
                urgent: true,
                ..Default::default()
            }),
        }
    }

    /// 记录一次关键帧请求（客户端请求 / 丢帧后重建参考链）。
    /// 返回 true 表示这是"IDR 已欠很久仍未发出"的重复请求——接收端长
    /// 时间解不了码，属于拥塞/丢包证据，调用方可据此降码率。
    pub fn request(&self, now: Instant) -> bool {
        self.schedule(now, false)
    }

    pub fn request_from_receiver(&self, now: Instant) -> bool {
        self.schedule(now, true)
    }

    fn schedule(&self, now: Instant, from_receiver: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        state.receiver_request |= from_receiver;
        let distress = state.wanted
            && state
                .wanted_since
                .is_some_and(|since| now.duration_since(since) >= RECEIVER_DISTRESS_AFTER);
        if !state.wanted {
            state.wanted = true;
            state.wanted_since = Some(now);
        }
        distress
    }

    /// 紧急请求（分辨率变化）：立即满足，绕过节流间隔。
    pub fn request_urgent(&self) {
        let mut state = self.state.lock().unwrap();
        state.wanted = true;
        state.urgent = true;
        state.wanted_since.get_or_insert_with(Instant::now);
    }

    /// 是否欠着关键帧；不代表现有参考帧失效。
    #[cfg(test)]
    pub fn wanted(&self) -> bool {
        self.state.lock().unwrap().wanted
    }

    /// 现在是否允许发关键帧（节流窗口已过，或紧急需求）。
    pub fn due(&self, now: Instant) -> bool {
        let state = self.state.lock().unwrap();
        if state.urgent || !state.wanted {
            return state.urgent;
        }
        if let Some(last) = state.last_automatic {
            let spacing = if state.receiver_request {
                Duration::from_millis(150)
            } else {
                Duration::from_millis(500)
            };
            if now.saturating_duration_since(last) < spacing {
                return false;
            }
        }
        let retry = state.receiver_request && state.last_was_response;
        state.responses.due(now, retry)
    }

    /// 关键帧已实际入队：清除需求、重置节流时钟。
    pub fn mark_emitted(&self, now: Instant) {
        let mut state = self.state.lock().unwrap();
        if state.wanted && !state.urgent {
            state.responses.record(now);
            state.last_was_response = state.receiver_request;
            state.last_automatic = None;
        } else {
            state.last_automatic = Some(now);
            state.last_was_response = false;
        }
        state.receiver_request = false;
        state.wanted = false;
        state.urgent = false;
        state.wanted_since = None;
    }
}

impl Default for KeyframeGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEYFRAME_MIN_INTERVAL: Duration = Duration::from_millis(500);

    fn t0() -> Instant {
        Instant::now()
    }

    #[test]
    fn first_frame_is_due_immediately() {
        let gate = KeyframeGate::new();
        assert!(gate.wanted(), "首帧必须关键帧");
        assert!(gate.due(t0()));
    }

    #[test]
    fn request_is_throttled_within_interval() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        assert!(!gate.wanted());
        // 间隔内的请求：记下需求但不放行
        assert!(!gate.request(start + Duration::from_millis(100)));
        assert!(gate.wanted());
        assert!(!gate.due(start + Duration::from_millis(100)));
        // 窗口过后放行
        assert!(gate.due(start + KEYFRAME_MIN_INTERVAL));
    }

    #[test]
    fn startup_and_bitrate_reset_leave_room_to_recover_a_lost_reference() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        let reset = start + Duration::from_millis(80);
        gate.mark_emitted(reset);
        gate.request_from_receiver(reset + Duration::from_millis(40));
        assert!(!gate.due(reset + Duration::from_millis(149)));
        let first = reset + Duration::from_millis(150);
        assert!(gate.due(first));
        gate.mark_emitted(first);
        let retry = first + Duration::from_millis(150);
        gate.request_from_receiver(retry);
        assert!(gate.due(retry));
        gate.mark_emitted(retry);

        // An urgent reconfiguration cannot replenish the two response slots.
        gate.request_urgent();
        gate.mark_emitted(retry + Duration::from_millis(30));
        gate.request_from_receiver(retry + Duration::from_millis(200));
        assert!(!gate.due(first + Duration::from_millis(999)));
        assert!(gate.due(first + Duration::from_secs(1)));
    }

    #[test]
    fn recovery_retry_uses_the_second_slot_without_enabling_an_idr_storm() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        let first = start + Duration::from_secs(2);
        gate.request_from_receiver(first);
        assert!(gate.due(first));
        gate.mark_emitted(first);
        gate.request(first + Duration::from_millis(10));
        assert!(!gate.due(first + Duration::from_millis(150)));
        let retry = first + Duration::from_millis(151);
        gate.request_from_receiver(retry);
        assert!(gate.due(retry));
        gate.mark_emitted(retry);
        gate.request_from_receiver(first + Duration::from_millis(300));
        assert!(!gate.due(first + Duration::from_millis(999)));
        assert!(gate.due(first + Duration::from_secs(1)));
    }

    #[test]
    fn repeated_requests_coalesce_into_one_keyframe() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        for i in 1..10 {
            gate.request(start + Duration::from_millis(i * 10));
        }
        // 十个请求只应产生一个待发关键帧
        assert!(gate.wanted());
        assert!(gate.due(start + KEYFRAME_MIN_INTERVAL));
        gate.mark_emitted(start + KEYFRAME_MIN_INTERVAL);
        assert!(!gate.wanted(), "发出后需求必须清除，否则每帧都是 IDR");
    }

    #[test]
    fn urgent_request_bypasses_throttle() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        gate.request_urgent();
        // 刚发过 IDR，普通请求会被节流；紧急（分辨率变化）必须立即放行
        assert!(gate.due(start + Duration::from_millis(1)));
        gate.mark_emitted(start + Duration::from_millis(1));
        assert!(!gate.wanted());
        assert!(!gate.due(start + Duration::from_millis(2)));
    }

    #[test]
    fn distress_only_after_long_outstanding_idr() {
        let gate = KeyframeGate::new();
        let start = t0();
        gate.mark_emitted(start);
        // 欠了 IDR，但还在节流窗口内：不算受害
        let asked_at = start + Duration::from_millis(200);
        gate.request(asked_at);
        assert!(!gate.request(asked_at + Duration::from_millis(200)));
        // 从"欠着 IDR"起算超过阈值：接收端真的解不了，记为受害
        assert!(gate.request(asked_at + RECEIVER_DISTRESS_AFTER));
        // 没有欠着 IDR 时的重复请求不算受害（客户端可能只是话多）
        gate.mark_emitted(asked_at + RECEIVER_DISTRESS_AFTER);
        assert!(!gate.request(asked_at + RECEIVER_DISTRESS_AFTER + Duration::from_millis(1)));
        assert!(!gate.request(asked_at + RECEIVER_DISTRESS_AFTER + Duration::from_millis(2)));
    }
}

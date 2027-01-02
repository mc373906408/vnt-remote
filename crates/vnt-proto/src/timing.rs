//! Bounded clock estimation and stage measurements. A present submission must
//! never be relabelled as physical display time.
use crate::{pb, transport::now_us};
use serde::Serialize;
use std::collections::VecDeque;

pub fn reply(request: &pb::ClockSync, session: u32) -> Option<pb::ClockSync> {
    if request.session_id != session
        || request.client_sent_us == 0
        || request.host_received_us != 0
        || request.host_sent_us != 0
    {
        return None;
    }
    let received = now_us();
    Some(pb::ClockSync {
        session_id: session,
        client_sent_us: request.client_sent_us,
        host_received_us: received,
        host_sent_us: now_us(),
    })
}
pub fn valid(t: &pb::FrameTiming) -> bool {
    t.capture_start_us > 0
        && t.capture_start_us <= t.capture_end_us
        && t.capture_end_us <= t.encode_start_us
        && t.encode_start_us <= t.encode_end_us
        && t.encode_end_us.saturating_sub(t.capture_start_us) <= 30_000_000
        && (t.send_queue_us == 0 || t.send_queue_us >= t.encode_end_us)
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct ClockEstimate {
    /// host minus client. Network asymmetry is bounded by error_us, not assumed absent.
    pub offset_us: i64,
    pub error_us: u64,
    pub measured_us: u64,
}
impl ClockEstimate {
    pub fn current(self, now: u64) -> Option<Self> {
        let age = now.checked_sub(self.measured_us)?;
        (age <= 10_000_000).then_some(Self {
            error_us: self.error_us + age / 10_000 + 1,
            ..self
        })
    }
    pub fn local(self, host: u64) -> Option<u64> {
        u64::try_from(i128::from(host) - i128::from(self.offset_us)).ok()
    }
}
#[derive(Default)]
pub struct ClockEstimator {
    pending: VecDeque<u64>,
    samples: VecDeque<ClockEstimate>,
}
impl ClockEstimator {
    pub fn request(&mut self, session: u32, sent: u64) -> pb::ClockSync {
        if self.pending.len() == 16 {
            self.pending.pop_front();
        }
        self.pending.push_back(sent);
        pb::ClockSync {
            session_id: session,
            client_sent_us: sent,
            ..Default::default()
        }
    }
    pub fn observe(&mut self, reply: &pb::ClockSync, received: u64) -> Option<ClockEstimate> {
        let index = self
            .pending
            .iter()
            .position(|&t| t == reply.client_sent_us)?;
        self.pending.remove(index);
        let remote = reply.host_sent_us.checked_sub(reply.host_received_us)?;
        let roundtrip = received.checked_sub(reply.client_sent_us)?;
        if reply.host_received_us == 0 || roundtrip > 2_000_000 || remote > roundtrip {
            return None;
        }
        let offset = ((i128::from(reply.host_received_us) - i128::from(reply.client_sent_us))
            + (i128::from(reply.host_sent_us) - i128::from(received)))
            / 2;
        let sample = ClockEstimate {
            offset_us: i64::try_from(offset).ok()?,
            error_us: (roundtrip - remote).div_ceil(2) + 1,
            measured_us: received,
        };
        self.samples
            .retain(|s| received.saturating_sub(s.measured_us) <= 10_000_000);
        if self.samples.len() == 32 {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.estimate(received)
    }
    pub fn estimate(&self, now: u64) -> Option<ClockEstimate> {
        self.samples
            .iter()
            .filter_map(|s| s.current(now))
            .min_by_key(|s| s.error_us)
    }
    pub fn reset(&mut self) {
        self.pending.clear();
        self.samples.clear();
    }
}

/// Receiver-owned values. Never deserialize these from an untrusted peer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameTrace {
    pub epoch: u64,
    pub frame_id: u64,
    pub region_base: Option<u64>,
    pub refinement_continues: bool,
    pub cursor_embedded: bool,
    pub host: Option<pb::FrameTiming>,
    pub first_received_us: u64,
    /// Paired sender/receiver stamps of the first observed original/RTX packet.
    /// Reconstructed FEC packets have no synthetic transmission timestamp.
    pub packet_sent_us: u64,
    pub packet_received_us: u64,
    pub assembled_us: u64,
    pub clock: Option<ClockEstimate>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Quantiles {
    pub samples: usize,
    pub p50_ms: f64,
    pub p90_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
}
#[derive(Default, Clone)]
pub struct Distribution(VecDeque<u64>);
impl Distribution {
    pub fn push(&mut self, micros: u64) {
        if self.0.len() == 600 {
            self.0.pop_front();
        }
        self.0.push_back(micros);
    }
    pub fn snapshot(&self) -> Quantiles {
        let mut v: Vec<_> = self.0.iter().copied().collect();
        v.sort_unstable();
        let q = |percent: usize| {
            v.get((v.len() * percent).div_ceil(100).saturating_sub(1))
                .copied()
                .unwrap_or(0) as f64
                / 1000.
        };
        Quantiles {
            samples: v.len(),
            p50_ms: q(50),
            p90_ms: q(90),
            p95_ms: q(95),
            p99_ms: q(99),
        }
    }
}

#[derive(Default)]
pub struct InputMetrics {
    sequence: u64,
    queue: Distribution,
    execution: Distribution,
    roundtrip: Distribution,
    sent_to_execute: Distribution,
    failures: u64,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputStatistics {
    pub dispatch_queue: Quantiles,
    pub execution: Quantiles,
    pub acknowledgement: Quantiles,
    pub sent_to_execute: Quantiles,
    pub clock_error_us: Option<u64>,
    pub failures: u64,
}
impl InputMetrics {
    pub fn observe(
        &mut self,
        ack: &pb::InputExecution,
        received: u64,
        clock: Option<ClockEstimate>,
    ) -> Option<InputStatistics> {
        if ack.sequence <= self.sequence
            || ack.client_sent_us == 0
            || ack.client_sent_us > received
            || received - ack.client_sent_us > 5_000_000
            || ack.host_received_us == 0
            || ack.host_received_us > ack.execute_start_us
            || ack.execute_start_us > ack.execute_end_us
            || ack.execute_end_us - ack.host_received_us > 5_000_000
        {
            return None;
        }
        self.sequence = ack.sequence;
        self.queue.push(ack.execute_start_us - ack.host_received_us);
        self.execution
            .push(ack.execute_end_us - ack.execute_start_us);
        self.roundtrip.push(received - ack.client_sent_us);
        if !ack.applied {
            self.failures += 1;
        }
        let clock = clock.and_then(|c| c.current(received));
        if let Some(local) = clock.and_then(|c| c.local(ack.execute_end_us)) {
            if local >= ack.client_sent_us && local <= received {
                self.sent_to_execute.push(local - ack.client_sent_us);
            }
        }
        Some(InputStatistics {
            dispatch_queue: self.queue.snapshot(),
            execution: self.execution.snapshot(),
            acknowledgement: self.roundtrip.snapshot(),
            sent_to_execute: self.sent_to_execute.snapshot(),
            clock_error_us: clock.map(|c| c.error_us),
            failures: self.failures,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_stages_require_valid_order_and_a_fresh_clock_for_one_way_latency() {
        let mut metrics = InputMetrics::default();
        let mut ack = pb::InputExecution {
            sequence: 1,
            client_sent_us: 1000,
            host_received_us: 12_000,
            execute_start_us: 12_500,
            execute_end_us: 12_700,
            applied: true,
        };
        let stats = metrics.observe(&ack, 4000, None).unwrap();
        assert_eq!(stats.dispatch_queue.p99_ms, 0.5);
        assert_eq!(stats.execution.p99_ms, 0.2);
        assert_eq!(stats.acknowledgement.p99_ms, 3.0);
        assert_eq!(stats.sent_to_execute.samples, 0);
        assert!(metrics.observe(&ack, 4001, None).is_none());
        ack.sequence = 2;
        let clock = ClockEstimate {
            offset_us: 10_000,
            error_us: 500,
            measured_us: 3000,
        };
        let stats = metrics.observe(&ack, 4000, Some(clock)).unwrap();
        assert_eq!(stats.sent_to_execute.p99_ms, 1.7);
        assert_eq!(stats.clock_error_us, Some(501));
        ack.sequence = 3;
        ack.execute_start_us = 11_000;
        assert!(metrics.observe(&ack, 4000, Some(clock)).is_none());
        ack.execute_start_us = 12_500;
        ack.applied = false;
        assert_eq!(
            metrics.observe(&ack, 4000, Some(clock)).unwrap().failures,
            1
        );
    }
    #[test]
    fn clock_bounds_asymmetry_rejects_replay_and_expires() {
        let mut c = ClockEstimator::default();
        let mut p = c.request(1, 100_000);
        p.host_received_us = 1_103_000;
        p.host_sent_us = 1_104_000;
        let e = c.observe(&p, 109_000).unwrap();
        assert_eq!(e.offset_us, 999_000);
        assert!(e.error_us >= 4000);
        assert!(c.observe(&p, 109_000).is_none());
        assert!(c.estimate(10_109_001).is_none());
        assert_eq!(e.local(1_200_000), Some(201_000));
    }
    #[test]
    fn quantiles_are_nearest_rank_and_storage_is_bounded() {
        let mut d = Distribution::default();
        for i in 1..=100 {
            d.push(i * 1000);
        }
        let q = d.snapshot();
        assert_eq!(
            (q.p50_ms, q.p90_ms, q.p95_ms, q.p99_ms),
            (50., 90., 95., 99.)
        );
        for i in 0..1000 {
            d.push(i);
        }
        assert_eq!(d.snapshot().samples, 600);
    }
}

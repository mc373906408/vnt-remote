use serde::Serialize;
use std::collections::BTreeMap;
use vnt_proto::timing::{Distribution, FrameTrace, Quantiles};
static TRACE_DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Default)]
pub(crate) struct DecodedTrace {
    pub frame: FrameTrace,
    pub decode_started_us: u64,
    pub decoded_us: u64,
}
#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStats {
    pub stages: BTreeMap<&'static str, Quantiles>,
    pub drops: BTreeMap<&'static str, u64>,
    pub stalls: u64,
    pub clock_error_us: Option<u64>,
    /// Physical scan-out requires an external timestamp/camera measurement.
    pub actual_display_us: Option<u64>,
    pub trace_dropped: u64,
}
#[derive(Default, Clone)]
pub(crate) struct Metrics {
    stages: BTreeMap<&'static str, Distribution>,
    pub drops: BTreeMap<&'static str, u64>,
    stalls: u64,
    previous_submit: u64,
    clock_error: Option<u64>,
}
impl Metrics {
    pub fn drop_frame(&mut self, reason: &'static str, count: u64) {
        *self.drops.entry(reason).or_default() += count;
    }
    fn stage(&mut self, name: &'static str, start: u64, end: u64) {
        if start > 0 && end >= start && end - start <= 30_000_000 {
            self.stages.entry(name).or_default().push(end - start);
        }
    }
    pub fn submitted(&mut self, t: &DecodedTrace, acquired: u64, submitted: u64, fps: u32) {
        let f = &t.frame;
        self.stage("reassembly", f.first_received_us, f.assembled_us);
        self.stage("decodeQueue", f.assembled_us, t.decode_started_us);
        self.stage("decode", t.decode_started_us, t.decoded_us);
        self.stage("displayWait", t.decoded_us, acquired);
        self.stage("submit", acquired, submitted);
        self.stage("receiveToSubmit", f.first_received_us, submitted);
        self.clock_error = f
            .clock
            .and_then(|c| c.current(submitted))
            .map(|c| c.error_us);
        if let Some(host) = &f.host {
            self.stage("capture", host.capture_start_us, host.capture_end_us);
            self.stage("captureToEncode", host.capture_end_us, host.encode_start_us);
            self.stage("encode", host.encode_start_us, host.encode_end_us);
            self.stage("sendQueue", host.encode_end_us, host.send_queue_us);
            self.stage("firstPacketSendWait", host.send_queue_us, f.packet_sent_us);
            if let Some(clock) = f.clock.and_then(|c| c.current(submitted)) {
                if let Some(start) = clock.local(host.capture_start_us) {
                    self.stage("captureToSubmit", start, submitted);
                }
                if let Some(start) = clock
                    .local(f.packet_sent_us)
                    .filter(|_| f.packet_sent_us > 0)
                {
                    self.stage("network", start, f.packet_received_us);
                }
            }
        }
        // Long pauses of a static desktop are not rendering stalls: count only
        // when this frame was already decoded and waiting during the gap.
        let limit = (3_000_000 / fps.max(1) as u64).max(50_000);
        if self.previous_submit > 0
            && submitted - self.previous_submit > limit
            && t.decoded_us <= self.previous_submit + limit
        {
            self.stalls += 1;
        }
        self.previous_submit = submitted;
    }
    pub fn snapshot(&self) -> PipelineStats {
        PipelineStats {
            stages: self
                .stages
                .iter()
                .map(|(&n, v)| (n, v.snapshot()))
                .collect(),
            drops: self.drops.clone(),
            stalls: self.stalls,
            clock_error_us: self.clock_error,
            actual_display_us: None,
            trace_dropped: TRACE_DROPPED.load(std::sync::atomic::Ordering::Relaxed),
        }
    }
}

/// Opt-in raw samples, one process-local file. No disk I/O in normal operation.
pub(crate) fn record(
    stream: u32,
    generation: u32,
    pts: i64,
    t: &DecodedTrace,
    acquired: u64,
    submitted: u64,
    window_wait: Option<crate::gpu::WindowWait>,
) {
    use std::{
        io::Write,
        sync::{mpsc, OnceLock},
        time::Duration,
    };
    static LOG: OnceLock<Option<mpsc::SyncSender<String>>> = OnceLock::new();
    let sender = LOG.get_or_init(|| {
        let path = std::env::var_os("VNT_VIDEO_TRACE_DIR")?;
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).ok()?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.join(format!("frames-{}.jsonl", std::process::id())))
            .ok()?;
        let (tx, rx) = mpsc::sync_channel::<String>(256);
        std::thread::Builder::new()
            .name("video-trace".into())
            .spawn(move || {
                let mut file = std::io::BufWriter::new(file);
                let mut flushed = std::time::Instant::now();
                loop {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(line) => {
                            if writeln!(file, "{line}").is_err() {
                                TRACE_DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            if flushed.elapsed() >= Duration::from_millis(100) {
                                let _ = file.flush();
                                flushed = std::time::Instant::now();
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            let _ = file.flush();
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            let _ = file.flush();
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(sender) = sender {
        let h = t.frame.host.as_ref();
        let value = serde_json::json!({"stream":stream,"generation":generation,"pts":pts,
            "captureStartUs":h.map(|h|h.capture_start_us),"captureEndUs":h.map(|h|h.capture_end_us),
            "encodeStartUs":h.map(|h|h.encode_start_us),"encodeEndUs":h.map(|h|h.encode_end_us),
            "sendQueueUs":h.map(|h|h.send_queue_us),"firstReceivedUs":t.frame.first_received_us,
            "packetSentUs":t.frame.packet_sent_us,"packetReceivedUs":t.frame.packet_received_us,
            "assembledUs":t.frame.assembled_us,"decodeStartedUs":t.decode_started_us,
            "decodedUs":t.decoded_us,"acquiredUs":acquired,"submittedUs":submitted,
            "windowWaitUs":window_wait.as_ref().map(|w| w.total_us),"windowWait":window_wait,
            "actualDisplayUs":null,"clock":t.frame.clock});
        if sender.try_send(value.to_string()).is_err() {
            TRACE_DROPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timing_keeps_send_wait_network_and_physical_display_distinct() {
        let trace = DecodedTrace {
            frame: FrameTrace {
                host: Some(vnt_proto::pb::FrameTiming {
                    capture_start_us: 11_000,
                    capture_end_us: 12_000,
                    encode_start_us: 14_000,
                    encode_end_us: 18_000,
                    send_queue_us: 19_000,
                }),
                first_received_us: 11_000,
                assembled_us: 12_000,
                packet_sent_us: 20_000,
                packet_received_us: 11_000,
                clock: Some(vnt_proto::timing::ClockEstimate {
                    offset_us: 10_000,
                    error_us: 200,
                    measured_us: 16_000,
                }),
                ..Default::default()
            },
            decode_started_us: 13_000,
            decoded_us: 15_000,
        };
        let mut metrics = Metrics::default();
        metrics.submitted(&trace, 16_000, 17_000, 60);
        let stats = metrics.snapshot();
        for stage in [
            "sendQueue",
            "firstPacketSendWait",
            "network",
            "reassembly",
            "decodeQueue",
            "displayWait",
            "submit",
        ] {
            assert_eq!(stats.stages[stage].p99_ms, 1.0, "{stage}");
        }
        assert_eq!(stats.stages["captureToSubmit"].p99_ms, 16.0);
        assert!(stats.actual_display_us.is_none());
        assert!(stats.clock_error_us.is_some());
        let mut without_packet = trace.clone();
        without_packet.frame.packet_sent_us = 0;
        without_packet.frame.packet_received_us = 0;
        let mut recovered = Metrics::default();
        recovered.submitted(&without_packet, 16_000, 17_000, 60);
        assert!(!recovered.snapshot().stages.contains_key("network"));
        let mut stale = Metrics::default();
        stale.submitted(&trace, 11_016_000, 11_017_000, 60);
        assert!(!stale.snapshot().stages.contains_key("network"));
        assert!(!stale.snapshot().stages.contains_key("captureToSubmit"));
    }
}

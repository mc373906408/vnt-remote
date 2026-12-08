//! Media envelope. Feedback uses monotonic microseconds at each endpoint;
//! arrival-spacing trends do not require synchronized machine clocks.
#[cfg(not(windows))]
use std::{sync::OnceLock, time::Instant};
pub const HEADER: usize = 32;
pub const MAX_ARRIVALS: usize = 1024;
pub const FEEDBACK_MS: u64 = 50;
#[cfg(not(windows))]
pub fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_micros()
        .min(u64::MAX as u128) as u64
}
#[cfg(windows)]
pub fn now_us() -> u64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(value: *mut i64) -> i32;
        fn QueryPerformanceFrequency(value: *mut i64) -> i32;
    }
    static FREQUENCY: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let frequency = *FREQUENCY.get_or_init(|| {
        let mut f = 0;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1) as u64
    });
    let mut value = 0;
    unsafe { QueryPerformanceCounter(&mut value) };
    (value.max(0) as u128 * 1_000_000 / frequency as u128).min(u64::MAX as u128) as u64
}
#[derive(Clone, Copy, Debug)]
pub struct Header {
    pub session: u32,
    pub epoch: u32,
    pub id: u64,
    pub sent_us: u64,
}
impl Header {
    pub fn wrap(self, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + payload.len());
        out.extend_from_slice(b"VN4D");
        out.extend(self.session.to_be_bytes());
        out.extend(self.epoch.to_be_bytes());
        out.extend(0u32.to_be_bytes());
        out.extend(self.id.to_be_bytes());
        out.extend(self.sent_us.to_be_bytes());
        out.extend(payload);
        out
    }
    pub fn decode(data: &[u8]) -> Option<(Self, &[u8])> {
        if data.len() < HEADER || &data[..4] != b"VN4D" || data[12..16] != [0; 4] {
            return None;
        }
        let h = Self {
            session: u32::from_be_bytes(data[4..8].try_into().ok()?),
            epoch: u32::from_be_bytes(data[8..12].try_into().ok()?),
            id: u64::from_be_bytes(data[16..24].try_into().ok()?),
            sent_us: u64::from_be_bytes(data[24..32].try_into().ok()?),
        };
        (h.epoch != 0 && h.id != 0).then_some((h, &data[HEADER..]))
    }
}
pub fn valid_feedback(report: &crate::pb::TransportFeedback) -> bool {
    report.path_epoch != 0
        && report.sequence != 0
        && report.arrivals.len() <= MAX_ARRIVALS
        && report.arrivals.iter().all(|p| {
            p.packet_id != 0
                && p.received_us <= report.reported_us
                && report.reported_us - p.received_us <= 2_000_000
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v4_envelope_is_bounded_and_rejects_old_or_reserved_headers() {
        let p = Header {
            session: 3,
            epoch: 1,
            id: 5,
            sent_us: 42,
        }
        .wrap(b"frame");
        let (h, data) = Header::decode(&p).unwrap();
        assert_eq!(h.id, 5);
        assert_eq!(data, b"frame");
        assert!(Header::decode(&p[..31]).is_none());
        let mut old = p.clone();
        old[..4].copy_from_slice(b"VN3D");
        assert!(Header::decode(&old).is_none());
        let mut bad = p;
        bad[12] = 1;
        assert!(Header::decode(&bad).is_none());
    }
}

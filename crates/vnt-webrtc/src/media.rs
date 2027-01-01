//! Annex-B access units to RFC 7798 / RFC 6184, without interleaving or DONL.
use anyhow::{ensure, Result};
use bytes::{BufMut, Bytes, BytesMut};
use std::{collections::HashMap, sync::Arc};
use webrtc::{
    rtp::{
        extension::{playout_delay_extension::PlayoutDelayExtension, HeaderExtension},
        header::Header,
        packet::Packet,
    },
    track::track_local::track_local_static_rtp::TrackLocalStaticRTP,
};

const MTU: usize = 1150;
// In 10 ms units. Leave room for reordering without accumulating seconds of video.
pub(super) const PLAYOUT: HeaderExtension = HeaderExtension::PlayoutDelay(PlayoutDelayExtension {
    min_delay: 0,
    max_delay: 5,
});

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct HevcLimits {
    level: u8,
    tier: u8,
}

impl HevcLimits {
    pub fn offered(params: &HashMap<&str, &str>) -> Option<Self> {
        // RFC 7798 §7.1 defaults to Main, main tier, level 3.1 and a single RTP stream.
        let value = |key, default| params.get(key).copied().unwrap_or(default);
        if value("profile-space", "0") != "0"
            || value("profile-id", "1") != "1"
            || value("sprop-max-don-diff", "0") != "0"
            || !value("tx-mode", "SRST").eq_ignore_ascii_case("SRST")
        {
            return None;
        }
        let tier = value("tier-flag", "0").parse::<u8>().ok()?;
        let level = value("level-id", "93").parse::<u8>().ok()?;
        let maximum = match params.get("max-recv-level-id") {
            Some(v) => v.parse::<u8>().ok()?,
            None => level,
        };
        (tier <= 1 && level > 0 && maximum >= level).then_some(Self {
            level: maximum,
            tier,
        })
    }

    fn check_sps(self, nal: &[u8]) -> Result<()> {
        // Skip the two-byte NAL header and remove emulation prevention bytes only
        // through general_level_idc, the last byte of the fixed profile_tier_level prefix.
        let prefix: Vec<u8> = nal
            .windows(3)
            .filter(|w| *w != [0, 0, 3])
            .map(|w| w[2])
            .take(13)
            .collect();
        ensure!(
            prefix.len() == 13,
            "HEVC SPS 缺少完整的 Profile、Tier 和 Level"
        );
        let profile = prefix[1] & 31;
        let compatible_main = prefix[2] & 0x40 != 0;
        ensure!(
            prefix[1] >> 6 == 0 && (profile == 1 || compatible_main),
            "编码器输出与 HEVC Main 不兼容"
        );
        let tier = (prefix[1] >> 5) & 1;
        let level = prefix[12];
        ensure!(tier <= self.tier && level <= self.level,
            "HEVC 编码器输出 tier-flag={tier}、level-id={level} 超出浏览器接收能力 tier-flag={}、level-id={}",
            self.tier, self.level);
        Ok(())
    }
}

#[derive(Default)]
pub struct Packetizer {
    hevc: Option<HevcLimits>,
    sets: [Bytes; 3],
}
fn annex_b(data: &Bytes) -> Vec<Bytes> {
    let mut nals = vec![];
    let mut start = 0;
    let mut zeros = 0;
    for (i, &b) in data.iter().enumerate() {
        if b == 1 && zeros >= 2 {
            if i - zeros > start {
                nals.push(data.slice(start..i - zeros));
            }
            start = i + 1;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    if data.len() > start {
        nals.push(data.slice(start..));
    }
    nals
}
impl Packetizer {
    pub fn new(hevc: Option<HevcLimits>) -> Self {
        Self {
            hevc,
            ..Default::default()
        }
    }
    pub fn reset(&mut self, config: Vec<u8>) {
        self.sets = Default::default();
        self.read_nals(config);
    }
    fn read_nals(&mut self, data: Vec<u8>) -> Vec<Bytes> {
        let nals = annex_b(&Bytes::from(data));
        let mut video = vec![];
        for nal in nals.into_iter().filter(|n| n.len() >= 2) {
            let kind = if self.hevc.is_some() {
                (nal[0] >> 1) & 63
            } else {
                nal[0] & 31
            };
            match (self.hevc.is_some(), kind) {
                (true, 32..=34) => self.sets[(kind - 32) as usize] = nal,
                (false, 7..=8) => self.sets[(kind - 7) as usize] = nal,
                (true, 35) | (false, 9) => {}
                _ => video.push(nal),
            }
        }
        video
    }
    pub fn frame(&mut self, data: Vec<u8>, key: bool) -> Result<Vec<Bytes>> {
        let video = self.read_nals(data);
        let mut packets = vec![];
        if key {
            let sets = &self.sets[..if self.hevc.is_some() { 3 } else { 2 }];
            ensure!(
                sets.iter().all(|s| !s.is_empty()),
                "关键帧缺少完整的视频参数集"
            );
            if let Some(limits) = self.hevc {
                limits.check_sps(&sets[1])?;
            }
            if self.hevc.is_some() && sets.iter().map(|s| s.len() + 2).sum::<usize>() + 2 <= MTU {
                let mut ap = BytesMut::from(&[48 << 1, 1][..]);
                for set in sets {
                    ap.put_u16(set.len() as u16);
                    ap.extend_from_slice(set);
                }
                packets.push(ap.freeze());
            } else {
                for set in sets {
                    self.fragment(set.clone(), &mut packets);
                }
            }
        }
        for nal in video {
            self.fragment(nal, &mut packets);
        }
        Ok(packets)
    }
    fn fragment(&self, nal: Bytes, packets: &mut Vec<Bytes>) {
        if nal.len() <= MTU {
            packets.push(nal);
            return;
        }
        let (header, kind) = if self.hevc.is_some() {
            (2, (nal[0] >> 1) & 63)
        } else {
            (1, nal[0] & 31)
        };
        let size = MTU - header - 1;
        let chunks = nal[header..].chunks(size);
        let count = chunks.len();
        for (i, chunk) in chunks.enumerate() {
            let mut fu = BytesMut::with_capacity(MTU);
            if self.hevc.is_some() {
                fu.put_u8((nal[0] & 0x81) | (49 << 1));
                fu.put_u8(nal[1]);
            } else {
                fu.put_u8((nal[0] & 0xe0) | 28);
            }
            fu.put_u8(kind | if i == 0 { 128 } else { 0 } | if i + 1 == count { 64 } else { 0 });
            fu.extend_from_slice(chunk);
            packets.push(fu.freeze());
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum MediaTime {
    Video {
        pts_ms: u32,
        capture_us: Option<u64>,
    },
    Audio(u32),
}

impl MediaTime {
    fn step(self, previous: Option<Self>) -> u32 {
        match (self, previous) {
            (
                Self::Video { pts_ms, capture_us },
                Some(Self::Video {
                    pts_ms: last,
                    capture_us: first,
                }),
            ) => {
                // Sample the source clock, not the time the encoder thread happened
                // to run. Convert before subtracting to preserve fractional ticks.
                if let (Some(start), Some(end)) = (first, capture_us) {
                    if start != 0 && end > start {
                        let ticks = |us: u64| u128::from(us) * 90 / 1000;
                        return (ticks(end) - ticks(start)).clamp(1, 90_000) as u32;
                    }
                }
                // A repeated surface has no fresh capture time. A replacement
                // encoder can also restart its PTS at zero on a screen change.
                let elapsed = pts_ms.wrapping_sub(last);
                if (1..=1000).contains(&elapsed) {
                    elapsed * 90
                } else {
                    90
                }
            }
            (Self::Video { .. }, _) => 90,
            (Self::Audio(samples), Some(Self::Audio(last)))
                if (1..48000).contains(&samples.wrapping_sub(last)) =>
            {
                samples.wrapping_sub(last)
            }
            (Self::Audio(_), _) => 480,
        }
    }
}

pub struct Stream {
    pub track: Arc<TrackLocalStaticRTP>,
    seq: u16,
    last: Option<MediaTime>,
    pub(super) timestamp: u32,
}
impl Stream {
    pub fn new(track: Arc<TrackLocalStaticRTP>) -> Self {
        Self {
            track,
            seq: getrandom::u32().unwrap_or_default() as u16,
            last: None,
            timestamp: getrandom::u32().unwrap_or_default(),
        }
    }
    pub async fn write(&mut self, pts: MediaTime, packets: Vec<Bytes>) -> anyhow::Result<()> {
        let video = matches!(pts, MediaTime::Video { .. });
        let step = pts.step(self.last.replace(pts));
        self.timestamp = self.timestamp.wrapping_add(step);
        let len = packets.len();
        let playout = [PLAYOUT];
        for (i, payload) in packets.into_iter().enumerate() {
            self.seq = self.seq.wrapping_add(1);
            let packet = Packet {
                header: Header {
                    version: 2,
                    marker: video && i + 1 == len,
                    sequence_number: self.seq,
                    timestamp: self.timestamp,
                    ..Default::default()
                },
                payload,
            };
            // The track resolves the negotiated extmap ID per binding and skips unknown URIs.
            let extensions: &[_] = if video && i == 0 { &playout } else { &[] };
            self.track
                .write_rtp_with_extensions(&packet, extensions)
                .await?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_uses_the_capture_clock_across_encoder_jitter_and_pts_restarts() {
        let video = |pts_ms, capture_us| MediaTime::Video { pts_ms, capture_us };
        let first = video(1000, Some(1_000_000));
        let second = video(1025, Some(1_016_667));
        let third = video(0, Some(1_033_334));
        assert_eq!(second.step(Some(first)), 1500);
        assert_eq!(third.step(Some(second)), 1500);
        assert_eq!(video(17, None).step(Some(third)), 1530);
        assert_eq!(video(0, None).step(Some(first)), 90);
        assert_eq!(video(8, None).step(Some(video(u32::MAX - 7, None))), 1440);
        assert_eq!(
            MediaTime::Audio(9).step(Some(MediaTime::Audio(u32::MAX - 950))),
            960
        );
    }
    const SPS: &[u8] = &[
        66, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 123,
    ];

    #[test]
    fn negotiated_hevc_limits_apply_to_the_actual_sps() {
        let mut params = HashMap::new();
        assert!(HevcLimits::offered(&params)
            .unwrap()
            .check_sps(SPS)
            .is_err());
        params.insert("max-recv-level-id", "123");
        let limits = HevcLimits::offered(&params).unwrap();
        limits.check_sps(SPS).unwrap();
        assert!(limits.check_sps(&SPS[..13]).is_err());
        let mut high = SPS.to_vec();
        high[3] |= 0x20;
        assert!(limits.check_sps(&high).is_err());
        params.insert("tier-flag", "1");
        HevcLimits::offered(&params)
            .unwrap()
            .check_sps(&high)
            .unwrap();
        params.insert("tx-mode", "MRST");
        assert!(HevcLimits::offered(&params).is_none());
    }

    #[test]
    fn parameter_sets_and_exactly_divisible_fu() {
        let mut p = Packetizer::new(Some(HevcLimits {
            level: 123,
            tier: 0,
        }));
        let mut config = vec![0, 0, 0, 1, 64, 1, 3, 0, 0, 1];
        config.extend_from_slice(SPS);
        config.extend_from_slice(&[0, 0, 1, 68, 1, 5]);
        p.reset(config);
        let mut frame = vec![0, 0, 1, 40, 1];
        frame.resize(5 + 2 * (MTU - 3), 7);
        let payloads = p.frame(frame, true).unwrap();
        assert_eq!(payloads.len(), 3);
        assert_eq!(&payloads[0][..4], &[96, 1, 0, 3]);
        assert_eq!(&payloads[1][..3], &[98, 1, 148]);
        assert_eq!(&payloads[2][..3], &[98, 1, 84]);
        assert_eq!(p.frame(vec![0, 0, 1, 38, 1, 22], true).unwrap().len(), 2);
        p.reset(vec![]);
        assert!(p.frame(vec![0, 0, 1, 38, 1, 22], true).is_err());
    }
}

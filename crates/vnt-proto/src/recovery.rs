//! Protocol-v4 video repair. All time enters explicitly so deadlines can be
//! tested without sleeping. A transport loss is distinct from a broken chain.
use crate::{
    pb,
    udp::{FragHeader, ReassembledFrame, MAX_FRAGS, MAX_FRAME_BYTES},
};
use prost::Message;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::{Duration, Instant},
};

pub const FLAG_DEPENDENCIES: u8 = 0x10;
pub const FLAG_REPAIR: u8 = 0x20;
pub const FLAG_FRAME_END: u8 = 0x40;

/// Fixed-size completion signal, outside FEC. It cannot establish a stream or
/// epoch; only authenticated media can do that. Fragment counts never allocate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameEnd {
    pub session: u32,
    pub route: Route,
    pub epoch: u64,
    pub frame_id: u64,
    pub fragments: u16,
}
impl FrameEnd {
    pub const SIZE: usize = crate::udp::FRAG_HEADER_LEN + 24;
    pub fn valid(self) -> bool {
        self.route.stream <= 128
            && (self.route.stream == 0) == (self.route.generation == 0)
            && self.epoch != 0
            && self.frame_id != 0
            && self.fragments != 0
    }
    pub fn encode(self) -> Option<Vec<u8>> {
        if !self.valid() {
            return None;
        }
        let mut packet = vec![0; crate::udp::FRAG_HEADER_LEN];
        FragHeader {
            session_id: self.session,
            frame_seq: 0,
            frag_idx: 0,
            frag_count: self.fragments,
            flags: FLAG_FRAME_END,
            pts_ms: 0,
        }
        .encode_to(&mut packet);
        packet.extend(self.route.stream.to_be_bytes());
        packet.extend(self.route.generation.to_be_bytes());
        packet.extend(self.epoch.to_be_bytes());
        packet.extend(self.frame_id.to_be_bytes());
        Some(packet)
    }
    pub fn decode(packet: &[u8]) -> Option<Self> {
        if packet.len() != Self::SIZE {
            return None;
        }
        let (h, p) = FragHeader::decode(packet)?;
        if h.flags != FLAG_FRAME_END || h.frame_seq != 0 || h.frag_idx != 0 || h.pts_ms != 0 {
            return None;
        }
        let marker = Self {
            session: h.session_id,
            route: Route {
                stream: u32::from_be_bytes(p[..4].try_into().ok()?),
                generation: u32::from_be_bytes(p[4..8].try_into().ok()?),
            },
            epoch: u64::from_be_bytes(p[8..16].try_into().ok()?),
            frame_id: u64::from_be_bytes(p[16..24].try_into().ok()?),
            fragments: h.frag_count,
        };
        marker.valid().then_some(marker)
    }
}
pub const MAX_REFERENCES: usize = 32;
pub const MAX_METADATA: usize = 384;
pub const MAX_MEMORY: usize = 32 * 1024 * 1024;
pub const MAX_PENDING: usize = 16;
pub const POLL: Duration = Duration::from_millis(2);
const NACK_DELAY: Duration = Duration::from_millis(5);
// A cold QUIC congestion window can hold only the first few fragments of a
// desktop IDR. While there is no reference yet, its ordered tail can arrive
// in flights one RTT apart. A hole, frame end or later frame still wins.
const INITIAL_FLIGHT_FRAGMENTS: usize = 10;
const STARTUP_WINDOW: Duration = Duration::from_millis(500);

/// One earlier retry after a quiet period, still at most two requests (or
/// responses on the host) in any half-open second. A burst of repeated
/// requests must not turn the entire stream into keyframes.
#[derive(Default)]
pub struct IdrPacer {
    previous: Option<Instant>,
    last: Option<Instant>,
}

impl IdrPacer {
    const EARLIEST: Duration = Duration::from_millis(150);
    const REGULAR: Duration = Duration::from_millis(500);

    pub fn due(&self, now: Instant, allow_retry: bool) -> bool {
        let spacing = if allow_retry {
            Self::EARLIEST
        } else {
            Self::REGULAR
        };
        self.due_after(now, spacing)
    }

    fn due_after(&self, now: Instant, retry_after: Duration) -> bool {
        let Some(last) = self.last else {
            return true;
        };
        let window = Duration::from_secs(1);
        if self
            .previous
            .is_some_and(|t| now.saturating_duration_since(t) < window)
        {
            return false;
        }
        let quiet = self
            .previous
            .is_none_or(|t| last.saturating_duration_since(t) >= window);
        let interval = if quiet { retry_after } else { Self::REGULAR };
        now.saturating_duration_since(last) >= interval
    }

    pub fn record(&mut self, now: Instant) {
        self.previous = self.last.replace(now);
    }
}

/// Namespace encoder-local epochs across Broker worker restarts. Reference IDs
/// stay encoder-local; only the epoch changes when a producer is replaced.
#[derive(Default)]
pub struct EpochMapper {
    source: Option<(u64, u64)>,
    previous: u64,
    epoch: u64,
}
impl EpochMapper {
    pub fn configure(&mut self, producer: u64, source_epoch: u64) -> u64 {
        let source = (producer, source_epoch);
        if self.source != Some(source) {
            self.epoch = self.epoch.saturating_add(1);
            self.source = Some(source);
            self.previous = 0;
        }
        self.epoch
    }
    pub fn source_epoch(&self, producer: u64, epoch: u64) -> Option<u64> {
        self.source
            .filter(|source| source.0 == producer && self.epoch == epoch)
            .map(|source| source.1)
    }
    /// Map only frames in the announced epoch. A control-priority writer can
    /// deliver a replacement configuration ahead of queued old media.
    pub fn map(&mut self, producer: u64, d: &mut pb::VideoDependencies) -> bool {
        if self.source != Some((producer, d.epoch)) || d.frame_id <= self.previous {
            return false;
        }
        self.previous = d.frame_id;
        d.epoch = self.epoch;
        true
    }
}

pub fn valid_dependencies(d: &pb::VideoDependencies) -> bool {
    d.epoch != 0
        && d.timing.as_ref().is_none_or(crate::timing::valid)
        && d.frame_id != 0
        && (!d.refinement_continues || d.region)
        && (!d.region
            || (!d.independent
                && !d.unknown
                && d.base_frame_id != 0
                && d.frame_id.checked_sub(1) == Some(d.base_frame_id)
                && d.references == [d.base_frame_id]))
        && d.references.len() <= MAX_REFERENCES
        && !(d.independent && (d.unknown || !d.references.is_empty()))
        && d.references.iter().all(|&r| r != 0 && r < d.frame_id)
        && d.references.windows(2).all(|w| w[0] < w[1])
}
pub fn valid_nack(n: &pb::VideoNack) -> bool {
    n.stream_id <= 128
        && (1..=50).contains(&n.remaining_ms)
        && ((n.stream_id == 0) == (n.generation == 0))
        && n.epoch != 0
        && n.frame_id != 0
        && n.ranges.len() <= 128
        && n.ranges
            .iter()
            .all(|r| r.first <= r.last && r.last < MAX_FRAGS as u32)
        && n.ranges.windows(2).all(|w| w[0].last < w[1].first)
}
pub fn encode_dependencies(d: &pb::VideoDependencies, out: &mut Vec<u8>) {
    let bytes = d.encode_to_vec();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend(bytes);
}
pub fn decode_dependencies(bytes: &[u8]) -> Option<(pb::VideoDependencies, &[u8])> {
    let len = u16::from_be_bytes(bytes.get(..2)?.try_into().ok()?) as usize;
    if len > MAX_METADATA {
        return None;
    }
    let d = pb::VideoDependencies::decode(bytes.get(2..2 + len)?).ok()?;
    valid_dependencies(&d).then_some((d, &bytes[2 + len..]))
}
pub fn budget(rtt: Option<u32>) -> Duration {
    Duration::from_millis(
        rtt.map_or(30, |r| r.saturating_mul(2).saturating_add(8).clamp(20, 50)) as u64,
    )
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct Route {
    pub stream: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BreakReason {
    MissingReference,
    UnknownDependencies,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub nack_requests: u64,
    /// Holes observed at the first NACK, retained even after repair succeeds.
    /// Entirely absent frames have an unknown fragment count and are separate.
    pub observed_missing_fragments: u64,
    pub observed_missing_whole_frames: u64,
    pub recovered_frames: u64,
    /// A NACK was emitted, but only original (possibly reordered) fragments
    /// contributed to the completed frame. Do not attribute these to RTX.
    pub late_original_frames: u64,
    pub timed_out_frames: u64,
    pub lost_frames: u64,
    pub skipped_frames: u64,
    /// Complete payloads suppressed because their references were missing.
    pub skipped_bytes: u64,
    pub late_fragments: u64,
    pub idr_requests: u64,
    pub idr_early_retries: u64,
    pub idr_missing_reference: u64,
    pub idr_unknown_dependencies: u64,
}

struct Pending {
    first_received_us: u64,
    packet_sent_us: u64,
    packet_received_us: u64,
    meta: Option<pb::VideoDependencies>,
    header: Option<FragHeader>,
    end_fragments: Option<u16>,
    fragments: Vec<Option<Vec<u8>>>,
    stride: Option<usize>,
    bytes: usize,
    // Suspicion begins on a sequence gap, an observed fragment hole, or quiet
    // tail. New/duplicate fragments never move a recovery deadline.
    started: Instant,
    last_progress: Instant,
    suspected: Option<Instant>,
    deadline: Option<Instant>,
    next_nack: Instant,
    requests: u8,
    repaired: bool,
}
impl Pending {
    fn missing(now: Instant, wait: Duration) -> Self {
        Self {
            first_received_us: 0,
            packet_sent_us: 0,
            packet_received_us: 0,
            meta: None,
            header: None,
            end_fragments: None,
            fragments: vec![],
            stride: None,
            bytes: 0,
            started: now,
            last_progress: now,
            suspected: Some(now),
            deadline: Some(now + wait),
            next_nack: now + NACK_DELAY,
            requests: 0,
            repaired: false,
        }
    }
    fn complete(&self) -> bool {
        !self.fragments.is_empty() && self.fragments.iter().all(Option::is_some)
    }
    fn quiet_tail(&self, now: Instant, joining: bool, rtt: Option<u32>) -> bool {
        let quiet = if joining
            && self.fragments.len() > INITIAL_FLIGHT_FRAGMENTS
            && self.meta.as_ref().is_some_and(|d| d.independent)
            && now.saturating_duration_since(self.started) < STARTUP_WINDOW
        {
            Duration::from_millis((u64::from(rtt.unwrap_or(75)) * 2).clamp(20, 150))
        } else {
            crate::udp::FRAME_QUIET
        };
        now.saturating_duration_since(self.last_progress) >= quiet
    }
    fn suspect(&mut self, now: Instant, wait: Duration) {
        if self.suspected.is_none() {
            self.suspected = Some(now);
            self.deadline = Some(now + wait);
            self.next_nack = now + NACK_DELAY;
        }
    }
    fn allocation(&self) -> usize {
        self.bytes + self.fragments.len() * std::mem::size_of::<Option<Vec<u8>>>() + 512
    }
}

struct Stream {
    epoch: u64,
    retired: u64,
    anchor: u64,
    maximum: u64,
    // Only failed IDs need storage: everything else up to retired was delivered.
    failed: BTreeSet<u64>,
    history_overflow: bool,
    pending: BTreeMap<u64, Pending>,
    broken: Option<BreakReason>,
    idr: IdrPacer,
    last_skipped: Option<Instant>,
    reset_expired: bool,
    stats: Stats,
}
impl Stream {
    fn new(epoch: u64) -> Self {
        Self {
            epoch,
            retired: 0,
            anchor: 0,
            maximum: 0,
            failed: BTreeSet::new(),
            history_overflow: false,
            pending: BTreeMap::new(),
            broken: None,
            idr: IdrPacer::default(),
            last_skipped: None,
            reset_expired: false,
            stats: Stats::default(),
        }
    }

    fn retry_after(&self, now: Instant, rtt: Option<u32>) -> Duration {
        // A known reset missed its deadline. Otherwise allow a round trip,
        // another for jitter, and a frame repair window before asking again.
        if self.reset_expired {
            return IdrPacer::EARLIEST;
        }
        if let (Some(ms), Some(skipped)) = (rtt, self.last_skipped) {
            let wait = budget(rtt);
            if now.saturating_duration_since(skipped) <= wait {
                return (Duration::from_millis(2 * u64::from(ms)) + wait)
                    .clamp(IdrPacer::EARLIEST, IdrPacer::REGULAR);
            }
        }
        IdrPacer::REGULAR
    }

    fn fail(&mut self, id: u64) {
        self.retired = self.retired.max(id);
        if self.failed.len() < 4096 {
            self.failed.insert(id);
        } else {
            self.history_overflow = true;
        }
        self.stats.lost_frames += 1;
    }
}

#[derive(Default)]
pub struct Receiver {
    streams: BTreeMap<Route, Stream>,
    ready: VecDeque<(Route, ReassembledFrame)>,
    rtt: Option<u32>,
}
impl Receiver {
    pub fn set_rtt(&mut self, rtt: Option<u32>) {
        self.rtt = rtt;
    }
    pub fn clear(&mut self) {
        self.streams.clear();
        self.ready.clear();
    }
    pub fn retain(&mut self, ids: &[u32]) {
        self.streams
            .retain(|r, _| r.stream == 0 || ids.contains(&r.stream));
        self.ready
            .retain(|(r, _)| r.stream == 0 || ids.contains(&r.stream));
    }
    pub fn stats(&self, stream: u32) -> Stats {
        self.streams
            .iter()
            .find(|(r, _)| r.stream == stream)
            .map_or(Stats::default(), |(_, s)| s.stats)
    }
    pub fn diagnostics(&self) -> Vec<(Route, Stats)> {
        self.streams
            .iter()
            .map(|(route, stream)| (*route, stream.stats))
            .collect()
    }
    pub fn pop(&mut self) -> Option<(Route, ReassembledFrame)> {
        self.ready.pop_front()
    }

    /// An original from a retired FEC group may only fill an existing hole.
    /// The normal push path still validates the fragment and enforces expiry.
    pub fn needs_fragment(
        &self,
        route: Route,
        meta: &pb::VideoDependencies,
        index: u16,
        now: Instant,
    ) -> bool {
        let Some(frame) = self
            .streams
            .get(&route)
            .and_then(|stream| stream.pending.get(&meta.frame_id))
        else {
            return false;
        };
        frame.meta.as_ref() == Some(meta)
            && frame.deadline.is_none_or(|end| now < end)
            && frame
                .fragments
                .get(index as usize)
                .is_some_and(Option::is_none)
    }

    pub fn frame_end(&mut self, marker: FrameEnd, now: Instant) {
        if !marker.valid() {
            return;
        }
        self.advance(now);
        let Some(s) = self.streams.get_mut(&marker.route) else {
            return;
        };
        let id = marker.frame_id;
        if s.epoch != marker.epoch
            || s.maximum == 0
            || id <= s.retired
            || id > s.maximum.saturating_add(MAX_PENDING as u64)
        {
            return;
        }
        if s.pending.get(&id).is_some_and(|p| {
            p.header.is_some_and(|h| h.frag_count != marker.fragments)
                || p.end_fragments.is_some_and(|n| n != marker.fragments)
        }) {
            return;
        }
        let wait = budget(self.rtt);
        if id > s.maximum {
            for missing in s.maximum + 1..=id {
                s.pending
                    .entry(missing)
                    .or_insert_with(|| Pending::missing(now, wait));
            }
            s.maximum = id;
        }
        if let Some(p) = s.pending.get_mut(&id) {
            p.end_fragments = Some(marker.fragments);
        }
        for (_, p) in s.pending.range_mut(..=id) {
            if !p.complete() {
                p.suspect(now, wait);
            }
        }
        self.enforce_limits();
        self.advance(now);
    }

    pub fn push(
        &mut self,
        route: Route,
        h: FragHeader,
        meta: pb::VideoDependencies,
        data: &[u8],
        now: Instant,
    ) {
        self.push_timed(route, h, meta, data, now, None);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn push_timed(
        &mut self,
        route: Route,
        h: FragHeader,
        meta: pb::VideoDependencies,
        data: &[u8],
        now: Instant,
        packet: Option<(u64, u64)>,
    ) {
        if !valid_dependencies(&meta)
            || data.is_empty()
            || data.len() > crate::udp::DEFAULT_MTU
            || route.stream > 128
            || (route.stream == 0) != (route.generation == 0)
            || h.frag_count == 0
            || h.frag_idx >= h.frag_count
            || (meta.region && h.is_keyframe())
            || (meta.independent && !h.is_keyframe())
        {
            return;
        }
        // Expire before accepting a packet: a late last fragment must not turn
        // a frame whose hard deadline passed into a successful recovery.
        self.advance(now);
        // A screen generation supersedes every older epoch/repair for that screen.
        if self
            .streams
            .keys()
            .any(|r| r.stream == route.stream && r.generation > route.generation)
        {
            return;
        }
        let previous_stats = self.stats(route.stream);
        self.streams
            .retain(|r, _| r.stream != route.stream || r.generation == route.generation);
        self.ready
            .retain(|(r, _)| r.stream != route.stream || r.generation == route.generation);
        let s = self.streams.entry(route).or_insert_with(|| {
            let mut s = Stream::new(meta.epoch);
            s.stats = previous_stats;
            s
        });
        if meta.epoch < s.epoch {
            return;
        }
        if meta.epoch > s.epoch {
            self.ready.retain(|(ready_route, _)| *ready_route != route);
            *s = Stream {
                stats: s.stats,
                idr: std::mem::take(&mut s.idr),
                ..Stream::new(meta.epoch)
            };
        }
        let id = meta.frame_id;
        if id <= s.retired {
            s.stats.late_fragments += 1;
            return;
        }
        let wait = budget(self.rtt);
        // Joining at an independent frame does not imply loss of every frame
        // encoded before UDP was bound (or before a screen was opened).
        if s.maximum == 0 && meta.independent {
            s.maximum = id - 1;
            s.retired = id - 1;
        }
        if id > s.maximum {
            // Bound malicious jumps; unknown skipped history remains unsafe until
            // an independently decodable frame arrives.
            let start = (s.maximum + 1).max(id.saturating_sub(MAX_PENDING as u64));
            if start > s.maximum + 1 {
                s.history_overflow = true;
            }
            for missing in start..id {
                s.pending
                    .entry(missing)
                    .or_insert_with(|| Pending::missing(now, wait));
            }
            for (_, p) in s.pending.range_mut(..id) {
                if !p.complete() {
                    p.suspect(now, wait);
                }
            }
            s.maximum = id;
        }
        let p = s.pending.entry(id).or_insert_with(|| Pending {
            first_received_us: 0,
            packet_sent_us: 0,
            packet_received_us: 0,
            meta: None,
            header: None,
            end_fragments: None,
            fragments: vec![],
            stride: None,
            bytes: 0,
            started: now,
            last_progress: now,
            suspected: None,
            deadline: None,
            next_nack: now,
            requests: 0,
            repaired: false,
        });
        if p.end_fragments.is_some_and(|count| count != h.frag_count) {
            return;
        }
        if let Some(previous) = &p.meta {
            if previous != &meta
                || p.header.is_some_and(|old| {
                    old.frag_count != h.frag_count
                        || old.pts_ms != h.pts_ms
                        || old.is_keyframe() != h.is_keyframe()
                        || old.frame_seq != h.frame_seq
                })
            {
                return;
            }
        } else {
            p.first_received_us = crate::transport::now_us();
            p.meta = Some(meta);
            p.header = Some(h);
            p.fragments.resize(h.frag_count as usize, None);
        }
        let idx = h.frag_idx as usize;
        if p.fragments.get(idx).is_none() || p.fragments[idx].is_some() {
            return;
        }
        if p.bytes + data.len() > MAX_FRAME_BYTES {
            return;
        }
        if idx + 1 < p.fragments.len() {
            if p.stride.is_some_and(|stride| stride != data.len())
                || p.fragments
                    .last()
                    .and_then(Option::as_ref)
                    .is_some_and(|tail| tail.len() > data.len())
            {
                return;
            }
            p.stride = Some(data.len());
        } else if p.stride.is_some_and(|stride| data.len() > stride) {
            return;
        }
        if p.fragments[..idx].iter().any(Option::is_none) {
            p.suspect(now, wait);
        }
        p.bytes += data.len();
        if p.packet_sent_us == 0 {
            if let Some((sent, received)) =
                packet.filter(|(sent, received)| *sent > 0 && *received > 0)
            {
                p.packet_sent_us = sent;
                p.packet_received_us = received;
            }
        }
        p.repaired |= h.flags & FLAG_REPAIR != 0;
        p.fragments[idx] = Some(data.to_vec());
        p.last_progress = now;
        self.enforce_limits();
        self.advance(now);
    }

    fn enforce_limits(&mut self) {
        loop {
            let count: usize = self.ready.len()
                + self
                    .streams
                    .values()
                    .map(|s| s.pending.len())
                    .sum::<usize>();
            let memory: usize = self
                .ready
                .iter()
                .map(|(_, f)| f.data.len() + 512)
                .sum::<usize>()
                + self
                    .streams
                    .values()
                    .flat_map(|s| s.pending.values())
                    .map(Pending::allocation)
                    .sum::<usize>();
            if count <= MAX_PENDING && memory <= MAX_MEMORY {
                break;
            }
            let oldest = self
                .streams
                .iter()
                .flat_map(|(r, s)| {
                    s.pending
                        .iter()
                        .map(move |(id, p)| (*r, *id, p.last_progress))
                })
                .min_by_key(|(_, _, at)| *at)
                .map(|(r, id, _)| (r, id));
            let Some((r, id)) = oldest else {
                break;
            };
            let s = self.streams.get_mut(&r).unwrap();
            // Retire in decode order, even if a newer pending frame happened to
            // have less recent progress than an older one.
            let ids: Vec<_> = s.pending.range(..=id).map(|(&i, _)| i).collect();
            for id in ids {
                s.pending.remove(&id);
                s.fail(id);
            }
        }
    }

    pub fn advance(&mut self, now: Instant) {
        let wait = budget(self.rtt);
        for (route, s) in &mut self.streams {
            // A complete reset supersedes any blocked older data. Never request
            // an IDR if one already in hand can restore the decoder.
            if let Some(id) = s
                .pending
                .iter()
                .find(|(_, p)| p.complete() && p.meta.as_ref().is_some_and(|d| d.independent))
                .map(|(&id, _)| id)
            {
                let older: Vec<_> = s.pending.range(..id).map(|(&id, _)| id).collect();
                for id in older {
                    if let Some(p) = s.pending.remove(&id) {
                        if !p.complete() {
                            s.fail(id);
                        }
                    }
                }
            }
            while let Some((&id, p)) = s.pending.first_key_value() {
                if !p.complete() {
                    let p = s.pending.get_mut(&id).unwrap();
                    if p.quiet_tail(now, s.anchor == 0, self.rtt) {
                        p.suspect(now, wait);
                    }
                    if p.deadline.is_none_or(|deadline| now < deadline) {
                        break;
                    }
                    if s.broken.is_some() && p.meta.as_ref().is_some_and(|d| d.independent) {
                        s.reset_expired = true;
                    }
                    s.pending.remove(&id);
                    s.stats.timed_out_frames += 1;
                    s.fail(id);
                    continue;
                }
                let p = s.pending.remove(&id).unwrap();
                let d = p.meta.unwrap();
                let h = p.header.unwrap();
                let reason = if d.independent {
                    None
                } else if d.unknown
                    && (s.anchor == 0
                        || !s.failed.is_empty()
                        || s.history_overflow
                        || s.broken.is_some())
                {
                    Some(BreakReason::UnknownDependencies)
                } else if !d.unknown
                    && (s.anchor == 0
                        || s.history_overflow
                        || d.references
                            .iter()
                            .any(|r| *r < s.anchor || *r > s.retired || s.failed.contains(r)))
                {
                    Some(BreakReason::MissingReference)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    s.broken = Some(reason);
                    s.last_skipped = Some(p.last_progress);
                    s.stats.skipped_frames += 1;
                    s.stats.skipped_bytes += p.bytes as u64;
                    s.fail(id);
                    // The transport delivered this frame intact. Keep decoder
                    // suppression separate from the network-loss feedback.
                    s.stats.lost_frames -= 1;
                    continue;
                }
                if d.independent {
                    s.anchor = id;
                    s.failed.clear();
                    s.history_overflow = false;
                    s.broken = None;
                    // A usable reset repairs references, not the per-screen quota.
                    s.last_skipped = None;
                    s.reset_expired = false;
                }
                if p.repaired {
                    s.stats.recovered_frames += 1;
                } else if p.requests > 0 {
                    s.stats.late_original_frames += 1;
                }
                s.retired = id;
                self.ready.push_back((
                    *route,
                    ReassembledFrame {
                        trace: crate::timing::FrameTrace {
                            epoch: d.epoch,
                            frame_id: d.frame_id,
                            region_base: d.region.then_some(d.base_frame_id),
                            refinement_continues: d.refinement_continues,
                            cursor_embedded: d.cursor_embedded,
                            host: d.timing,
                            first_received_us: p.first_received_us,
                            packet_sent_us: p.packet_sent_us,
                            packet_received_us: p.packet_received_us,
                            assembled_us: crate::transport::now_us(),
                            clock: None,
                        },
                        dependencies: Some(d),
                        keyframe: h.is_keyframe(),
                        pts_ms: h.pts_ms,
                        frame_seq: h.frame_seq,
                        data: p.fragments.into_iter().flatten().flatten().collect(),
                    },
                ));
            }
        }
    }

    pub fn nacks(&mut self, now: Instant) -> Vec<pb::VideoNack> {
        self.advance(now);
        let rtt = Duration::from_millis(self.rtt.unwrap_or(10).max(1) as u64);
        let mut out = Vec::new();
        for (route, s) in &mut self.streams {
            for (&id, p) in &mut s.pending {
                if p.complete()
                    || p.requests >= 2
                    || now < p.next_nack
                    || p.deadline.is_none_or(|end| now + rtt > end)
                {
                    continue;
                }
                // Reordering can start the timer long before the sender reaches
                // the tail. Only a newer frame, a completion marker or a pause
                // in progress makes that trailing range eligible for repair.
                let mut fragments = p.fragments.as_slice();
                if id == s.maximum
                    && p.end_fragments.is_none()
                    && now.saturating_duration_since(p.last_progress) < NACK_DELAY
                {
                    let Some(last) = fragments.iter().rposition(Option::is_some) else {
                        continue;
                    };
                    fragments = &fragments[..=last];
                }
                let mut ranges: Vec<pb::VideoFragmentRange> = Vec::new();
                for (i, fragment) in fragments.iter().enumerate() {
                    if fragment.is_none() {
                        if let Some(last) = ranges.last_mut().filter(|r| r.last + 1 == i as u32) {
                            last.last = i as u32;
                        } else {
                            ranges.push(pb::VideoFragmentRange {
                                first: i as u32,
                                last: i as u32,
                            });
                        }
                    }
                }
                // An empty list on the wire requests the entire frame.
                if ranges.is_empty() && !fragments.is_empty() {
                    continue;
                }
                // Fragmented holes can exceed one bounded NACK; request the
                // whole frame instead of silently omitting later holes.
                if ranges.len() > 128 {
                    ranges.clear();
                }
                if p.requests == 0 {
                    if p.fragments.is_empty() {
                        s.stats.observed_missing_whole_frames += 1;
                    } else {
                        s.stats.observed_missing_fragments +=
                            fragments.iter().filter(|f| f.is_none()).count() as u64;
                    }
                }
                out.push(pb::VideoNack {
                    remaining_ms: p
                        .deadline
                        .map(|end| end.saturating_duration_since(now).as_millis().min(50) as u32)
                        .unwrap_or(0),
                    stream_id: route.stream,
                    generation: route.generation,
                    epoch: s.epoch,
                    frame_id: id,
                    ranges,
                });
                p.requests += 1;
                p.next_nack = now + rtt.max(NACK_DELAY);
                s.stats.nack_requests += 1;
            }
        }
        out
    }
    pub fn idrs(&mut self, now: Instant) -> Vec<(Route, BreakReason)> {
        let mut requests = Vec::new();
        self.try_send_idrs(now, |route, reason| {
            requests.push((route, reason));
            true
        });
        requests
    }

    /// Charge the screen only when its request enters the control queue.
    pub fn try_send_idrs(
        &mut self,
        now: Instant,
        mut send: impl FnMut(Route, BreakReason) -> bool,
    ) {
        self.advance(now);
        for (&route, s) in &mut self.streams {
            let Some(reason) = s.broken else { continue };
            if s.pending
                .values()
                .any(|p| p.meta.as_ref().is_some_and(|d| d.independent))
            {
                continue;
            }
            if !s.idr.due_after(now, s.retry_after(now, self.rtt)) || !send(route, reason) {
                continue;
            }
            if s.idr
                .last
                .is_some_and(|last| now.saturating_duration_since(last) < IdrPacer::REGULAR)
            {
                s.stats.idr_early_retries += 1;
            }
            s.idr.record(now);
            s.last_skipped = None;
            s.reset_expired = false;
            s.stats.idr_requests += 1;
            match reason {
                BreakReason::MissingReference => s.stats.idr_missing_reference += 1,
                BreakReason::UnknownDependencies => s.stats.idr_unknown_dependencies += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn meta(id: u64, refs: &[u64]) -> pb::VideoDependencies {
        pb::VideoDependencies {
            region: false,
            refinement_continues: false,
            base_frame_id: 0,
            cursor_embedded: false,
            timing: None,
            epoch: 1,
            frame_id: id,
            references: refs.to_vec(),
            independent: id == 1,
            unknown: false,
        }
    }
    fn fragment(r: &mut Receiver, id: u64, refs: &[u64], index: u16, count: u16, now: Instant) {
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: id as u16,
                frag_idx: index,
                frag_count: count,
                flags: u8::from(id == 1),
                pts_ms: id as u32,
            },
            meta(id, refs),
            &[index as u8; 16],
            now,
        );
    }
    fn started(now: Instant) -> Receiver {
        let mut r = Receiver::default();
        fragment(&mut r, 1, &[], 0, 1, now);
        assert!(r.pop().is_some());
        r
    }

    fn reset_fragment(r: &mut Receiver, id: u64, index: u16, now: Instant) {
        let mut reset = meta(id, &[]);
        reset.independent = true;
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: id as u16,
                frag_idx: index,
                frag_count: 2,
                flags: 1,
                pts_ms: id as u32,
            },
            reset,
            &[1; 16],
            now,
        );
    }
    #[test]
    fn mapped_format_epochs_follow_configuration_and_reject_old_producers() {
        let mut mapper = EpochMapper::default();
        let epoch = mapper.configure(4, 2);
        assert_eq!(mapper.source_epoch(4, epoch), Some(2));
        let mut frame = pb::VideoDependencies {
            epoch: 2,
            frame_id: 1,
            independent: true,
            ..Default::default()
        };
        assert!(mapper.map(4, &mut frame));
        assert_eq!(frame.epoch, epoch);
        let next = mapper.configure(5, 2);
        assert!(next > epoch);
        assert_eq!(mapper.source_epoch(4, epoch), None);
        assert_eq!(mapper.source_epoch(5, epoch), None);
        assert_eq!(mapper.source_epoch(5, next), Some(2));
    }

    #[test]
    fn budgets_are_bounded() {
        assert_eq!(budget(None), Duration::from_millis(30));
        for (rtt, expected) in [(0, 20), (10, 28), (100, 50), (u32::MAX, 50)] {
            assert_eq!(budget(Some(rtt)), Duration::from_millis(expected));
        }
    }
    #[test]
    fn refinement_hint_survives_reassembly_only_for_chained_regions() {
        let now = Instant::now();
        let mut receiver = started(now);
        let mut d = meta(2, &[1]);
        d.refinement_continues = true;
        assert!(!valid_dependencies(&d));
        d.region = true;
        d.base_frame_id = 1;
        let mut bytes = Vec::new();
        encode_dependencies(&d, &mut bytes);
        let (decoded, _) = decode_dependencies(&bytes).unwrap();
        receiver.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: 2,
                frag_idx: 0,
                frag_count: 1,
                flags: 0,
                pts_ms: 2,
            },
            decoded,
            &[0; 16],
            now,
        );
        let (_, frame) = receiver.pop().unwrap();
        assert_eq!(frame.trace.region_base, Some(1));
        assert!(frame.trace.refinement_continues);
    }

    #[test]
    fn encoder_restarts_get_unique_epochs_and_metadata_and_nacks_are_validated() {
        let mut mapper = EpochMapper::default();
        let mut d = meta(1, &[]);
        let first = mapper.configure(1, d.epoch);
        assert!(mapper.map(1, &mut d));
        let mut next = meta(2, &[1]);
        assert!(mapper.map(1, &mut next));
        assert_eq!(next.epoch, first);
        let mut restarted = meta(1, &[]);
        restarted.epoch += 1;
        assert!(!mapper.map(1, &mut restarted));
        let replacement = mapper.configure(1, restarted.epoch);
        assert!(replacement > first);
        let mut late = meta(3, &[2]);
        assert!(!mapper.map(1, &mut late));
        assert!(mapper.map(1, &mut restarted));
        assert_eq!(restarted.epoch, replacement);
        let mut reconfigured = meta(2, &[1]);
        let new_producer = mapper.configure(2, reconfigured.epoch);
        assert!(!mapper.map(1, &mut reconfigured));
        assert!(mapper.map(2, &mut reconfigured));
        assert!(new_producer > replacement);
        assert_eq!(reconfigured.epoch, new_producer);
        let mut packet = vec![];
        encode_dependencies(&next, &mut packet);
        packet.extend_from_slice(&[7; 16]);
        assert_eq!(decode_dependencies(&packet), Some((next, &[7; 16][..])));
        assert!(decode_dependencies(&[255, 255]).is_none());
        let n = pb::VideoNack {
            remaining_ms: 30,
            stream_id: 2,
            generation: 3,
            epoch: 4,
            frame_id: 5,
            ranges: vec![pb::VideoFragmentRange { first: 1, last: 3 }],
        };
        let wire = crate::control::ControlMessage::VideoNack(n.clone()).encode_frame();
        let (kind, len) = crate::control::parse_header(wire[..5].try_into().unwrap()).unwrap();
        assert_eq!(len, wire.len() - 5);
        assert_eq!(
            crate::control::decode_message(kind, &wire[5..]).unwrap(),
            crate::control::ControlMessage::VideoNack(n.clone())
        );
        let mut bad = n;
        bad.ranges
            .push(pb::VideoFragmentRange { first: 2, last: 4 });
        assert!(crate::control::decode_message(kind, &bad.encode_to_vec()).is_err());
    }
    #[test]
    fn fragment_repair_wins_before_deadline_without_idr_or_loss() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 3, t);
        fragment(&mut r, 2, &[1], 2, 3, t);
        assert!(r.nacks(t + Duration::from_millis(4)).is_empty());
        let nacks = r.nacks(t + Duration::from_millis(5));
        assert_eq!(nacks.len(), 1);
        assert_eq!((nacks[0].ranges[0].first, nacks[0].ranges[0].last), (1, 1));
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: 2,
                frag_idx: 1,
                frag_count: 3,
                flags: FLAG_REPAIR,
                pts_ms: 2,
            },
            meta(2, &[1]),
            &[1; 16],
            t + Duration::from_millis(12),
        );
        assert_eq!(r.pop().unwrap().1.frame_seq, 2);
        assert!(r.idrs(t + Duration::from_secs(1)).is_empty());
        assert_eq!(r.stats(0).lost_frames, 0);
        assert_eq!(r.stats(0).recovered_frames, 1);
        assert_eq!(r.stats(0).observed_missing_fragments, 1);
    }
    #[test]
    fn reordering_does_not_spend_repairs_on_a_tail_still_in_flight() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 6, t);
        fragment(&mut r, 2, &[1], 2, 6, t);
        fragment(&mut r, 2, &[1], 1, 6, t + Duration::from_millis(4));
        assert!(r.nacks(t + Duration::from_millis(5)).is_empty());
        assert_eq!(r.stats(0).nack_requests, 0);
        assert_eq!(r.stats(0).observed_missing_fragments, 0);

        fragment(&mut r, 2, &[1], 3, 6, t + Duration::from_millis(6));
        r.frame_end(end(2, 6), t + Duration::from_millis(7));
        let requests = r.nacks(t + Duration::from_millis(7));
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].ranges,
            [pb::VideoFragmentRange { first: 4, last: 5 }]
        );
        assert_eq!(requests[0].remaining_ms, 23);
        assert_eq!(r.stats(0).observed_missing_fragments, 2);
    }

    #[test]
    fn a_real_hole_is_repaired_before_a_moving_tail_goes_quiet() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 5, t);
        fragment(&mut r, 2, &[1], 2, 5, t);
        fragment(&mut r, 2, &[1], 3, 5, t + Duration::from_millis(4));
        let first = r.nacks(t + Duration::from_millis(5));
        assert_eq!(
            first[0].ranges,
            [pb::VideoFragmentRange { first: 1, last: 1 }]
        );
        assert_eq!(r.stats(0).observed_missing_fragments, 1);
        fragment(&mut r, 2, &[1], 1, 5, t + Duration::from_millis(7));
        let retry = r.nacks(t + Duration::from_millis(15));
        assert_eq!(
            retry[0].ranges,
            [pb::VideoFragmentRange { first: 4, last: 4 }]
        );
    }

    #[test]
    fn late_original_after_nack_is_not_attributed_to_retransmission() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 3, t);
        fragment(&mut r, 2, &[1], 2, 3, t);
        assert_eq!(r.nacks(t + Duration::from_millis(5)).len(), 1);
        fragment(&mut r, 2, &[1], 1, 3, t + Duration::from_millis(12));
        assert_eq!(r.pop().unwrap().1.frame_seq, 2);
        assert_eq!(r.stats(0).recovered_frames, 0);
        assert_eq!(r.stats(0).late_original_frames, 1);
    }
    #[test]
    fn cold_idr_can_span_multiple_ordered_round_trips_before_the_first_picture() {
        for rtt in [None, Some(65)] {
            let t = Instant::now();
            let mut r = Receiver::default();
            r.set_rtt(rtt);
            for flight in 0..4 {
                let now = t + Duration::from_millis(65 * flight);
                for index in 0..10 {
                    fragment(&mut r, 1, &[], flight as u16 * 10 + index, 40, now);
                }
                for ms in [20, 35, 60] {
                    assert!(r.nacks(now + Duration::from_millis(ms)).is_empty());
                }
            }
            assert_eq!(r.pop().unwrap().1.data.len(), 40 * 16);
            assert_eq!(r.stats(0).lost_frames, 0);
        }
    }

    #[test]
    fn initial_flight_grace_does_not_extend_a_hole_or_a_stalled_tail() {
        let t = Instant::now();
        let mut r = Receiver::default();
        fragment(&mut r, 1, &[], 0, 40, t);
        fragment(&mut r, 1, &[], 2, 40, t);
        r.advance(t + budget(None));
        assert_eq!(r.stats(0).timed_out_frames, 1);

        let mut r = Receiver::default();
        for index in 0..=4 {
            fragment(
                &mut r,
                1,
                &[],
                index,
                40,
                t + Duration::from_millis(100 * u64::from(index)),
            );
        }
        r.advance(t + STARTUP_WINDOW);
        r.advance(t + STARTUP_WINDOW + budget(None));
        assert_eq!(r.stats(0).timed_out_frames, 1);
    }

    #[test]
    fn joining_at_an_independent_frame_does_not_count_unsent_history_as_loss() {
        let t = Instant::now();
        let mut r = Receiver::default();
        let mut d = meta(500, &[]);
        d.independent = true;
        for index in [1, 0] {
            r.push(
                Route::default(),
                FragHeader {
                    session_id: 7,
                    frame_seq: 0,
                    frag_idx: index,
                    frag_count: 2,
                    flags: 1,
                    pts_ms: 0,
                },
                d.clone(),
                &[1; 16],
                t,
            );
        }
        assert!(r.pop().is_some());
        assert_eq!(r.stats(0).lost_frames, 0);
        assert!(r.nacks(t + Duration::from_millis(5)).is_empty());
        assert!(r.idrs(t + Duration::from_secs(1)).is_empty());
    }
    #[test]
    fn missing_nonreference_picture_does_not_poison_later_references() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 3, &[1], 0, 1, t);
        assert_eq!(r.nacks(t + Duration::from_millis(5))[0].frame_id, 2);
        r.advance(t + Duration::from_millis(30));
        assert_eq!(r.pop().unwrap().1.frame_seq, 3);
        assert_eq!(r.stats(0).lost_frames, 1);
        assert!(r.idrs(t + Duration::from_secs(1)).is_empty());
    }
    #[test]
    fn missing_reset_on_a_short_path_gets_one_early_retry() {
        let t = Instant::now();
        let mut r = started(t);
        r.set_rtt(Some(4));
        fragment(&mut r, 3, &[2], 0, 1, t);
        let first = t + Duration::from_millis(30);
        assert_eq!(r.idrs(first).len(), 1);
        assert_eq!(r.stats(0).lost_frames, 1);
        assert_eq!(r.stats(0).skipped_frames, 1);
        assert_eq!(r.stats(0).skipped_bytes, 16);
        assert!(r.pop().is_none());
        assert!(r.idrs(first + Duration::from_millis(150)).is_empty());
        fragment(&mut r, 4, &[3], 0, 1, first + Duration::from_millis(151));
        assert_eq!(r.idrs(first + Duration::from_millis(151)).len(), 1);
        fragment(&mut r, 5, &[4], 0, 1, first + Duration::from_millis(250));
        assert!(r.idrs(first + Duration::from_millis(999)).is_empty());
        assert_eq!(r.idrs(first + Duration::from_secs(1)).len(), 1);
        assert!(r.idrs(first + Duration::from_millis(1499)).is_empty());
        assert_eq!(r.idrs(first + Duration::from_millis(1500)).len(), 1);
    }

    #[test]
    fn relay_retry_tracks_rtt_while_undecodable_frames_keep_arriving() {
        for (rtt, expected_ms) in [
            (50, 150),
            (51, 152),
            (60, 170),
            (100, 250),
            (188, 426),
            (390, 500),
            (u32::MAX, 500),
        ] {
            let t = Instant::now();
            let mut r = started(t);
            r.set_rtt(Some(rtt));
            fragment(&mut r, 3, &[2], 0, 1, t);
            let first = t + Duration::from_millis(50);
            assert_eq!(r.idrs(first).len(), 1);
            let retry = first + Duration::from_millis(expected_ms);
            let before = retry - Duration::from_millis(1);
            fragment(&mut r, 4, &[3], 0, 1, before);
            assert!(r.idrs(before).is_empty(), "RTT {rtt}");
            assert_eq!(r.idrs(retry).len(), 1, "RTT {rtt}");
            assert!(r.idrs(first + Duration::from_millis(999)).is_empty());
            assert_eq!(r.stats(0).idr_requests, 2);
            assert_eq!(r.stats(0).idr_early_retries, u64::from(expected_ms < 500));
        }
    }

    #[test]
    fn old_skips_and_a_reset_in_progress_do_not_trigger_retries() {
        let t = Instant::now();
        let mut r = started(t);
        r.set_rtt(Some(4));
        fragment(&mut r, 3, &[2], 0, 1, t);
        let first = t + Duration::from_millis(20);
        assert_eq!(r.idrs(first).len(), 1);
        fragment(&mut r, 4, &[3], 0, 1, first + Duration::from_millis(10));
        assert!(r.idrs(first + Duration::from_millis(150)).is_empty());
        reset_fragment(&mut r, 5, 0, first + Duration::from_millis(490));
        assert!(r.idrs(first + Duration::from_millis(500)).is_empty());
        reset_fragment(&mut r, 5, 1, first + Duration::from_millis(505));
        assert_eq!(r.pop().unwrap().1.frame_seq, 5);
        assert!(r.idrs(first + Duration::from_secs(1)).is_empty());
    }

    #[test]
    fn expired_reset_gets_one_fast_retry_and_success_does_not_refill_quota() {
        let t = Instant::now();
        let mut r = started(t);
        r.set_rtt(Some(100));
        fragment(&mut r, 3, &[2], 0, 1, t);
        let first = t + Duration::from_millis(50);
        assert_eq!(r.idrs(first).len(), 1);
        let arrival = first + Duration::from_millis(120);
        reset_fragment(&mut r, 4, 0, arrival);
        r.frame_end(end(4, 2), arrival);
        assert!(r.idrs(first + Duration::from_millis(169)).is_empty());
        assert_eq!(r.idrs(first + Duration::from_millis(170)).len(), 1);
        assert_eq!(r.stats(0).idr_early_retries, 1);
        let restored = first + Duration::from_millis(300);
        reset_fragment(&mut r, 5, 0, restored);
        reset_fragment(&mut r, 5, 1, restored);
        assert_eq!(r.pop().unwrap().1.frame_seq, 5);
        fragment(&mut r, 7, &[6], 0, 1, restored);
        assert!(r.idrs(first + Duration::from_millis(350)).is_empty());
        assert!(r.idrs(first + Duration::from_millis(999)).is_empty());
        assert_eq!(r.idrs(first + Duration::from_secs(1)).len(), 1);
    }

    #[test]
    fn broken_chain_is_gated_retried_and_reset_is_used_before_requesting_idr() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 3, &[2], 0, 1, t);
        assert!(r.idrs(t + Duration::from_millis(29)).is_empty());
        assert_eq!(
            r.idrs(t + Duration::from_millis(30))[0].1,
            BreakReason::MissingReference
        );
        assert!(r.pop().is_none());
        fragment(&mut r, 4, &[3], 0, 1, t + Duration::from_millis(31));
        assert!(r.pop().is_none());
        assert!(r.idrs(t + Duration::from_millis(529)).is_empty());
        assert_eq!(r.idrs(t + Duration::from_millis(530)).len(), 1);
        let mut d = meta(5, &[]);
        d.independent = true;
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: 5,
                frag_idx: 0,
                frag_count: 1,
                flags: 1,
                pts_ms: 5,
            },
            d,
            &[5],
            t + Duration::from_millis(531),
        );
        assert_eq!(r.pop().unwrap().1.frame_seq, 5);
        assert!(r.idrs(t + Duration::from_secs(2)).is_empty());
        // An already complete reset must supersede a pending broken chain.
        let mut r = started(t);
        fragment(&mut r, 3, &[2], 0, 1, t);
        let mut d = meta(4, &[]);
        d.independent = true;
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: 4,
                frag_idx: 0,
                frag_count: 1,
                flags: 1,
                pts_ms: 4,
            },
            d,
            &[4],
            t,
        );
        assert_eq!(r.pop().unwrap().1.frame_seq, 4);
        assert!(r.idrs(t + Duration::from_secs(1)).is_empty());
    }
    #[test]
    fn duplicates_and_progress_do_not_extend_recovery_deadline() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 4, t);
        fragment(&mut r, 2, &[1], 2, 4, t);
        for ms in [10, 20, 29] {
            fragment(&mut r, 2, &[1], 2, 4, t + Duration::from_millis(ms));
        }
        fragment(&mut r, 2, &[1], 1, 4, t + Duration::from_millis(29));
        r.advance(t + Duration::from_millis(30));
        assert_eq!(r.stats(0).timed_out_frames, 1);
        fragment(&mut r, 2, &[1], 3, 4, t + Duration::from_millis(31));
        assert!(r.pop().is_none());
        assert_eq!(r.stats(0).late_fragments, 1);
        assert!(r.nacks(t + Duration::from_millis(31)).is_empty());
    }
    #[test]
    fn late_last_fragment_is_expired_without_an_explicit_timer_tick() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 3, t);
        fragment(&mut r, 2, &[1], 2, 3, t);
        fragment(&mut r, 2, &[1], 1, 3, t + Duration::from_millis(31));
        assert!(r.pop().is_none());
        assert_eq!(r.stats(0).lost_frames, 1);
        assert_eq!(r.stats(0).late_fragments, 1);
    }
    #[test]
    fn a_broken_screen_does_not_block_another_and_new_generations_reject_old_repairs() {
        let t = Instant::now();
        let mut r = Receiver::default();
        let push = |r: &mut Receiver, route, id, refs: &[u64], now| {
            let d = meta(id, refs);
            r.push(
                route,
                FragHeader {
                    session_id: 7,
                    frame_seq: id as u16,
                    frag_idx: 0,
                    frag_count: 1,
                    flags: u8::from(id == 1),
                    pts_ms: id as u32,
                },
                d,
                &[id as u8],
                now,
            );
        };
        let a = Route {
            stream: 1,
            generation: 1,
        };
        let b = Route {
            stream: 2,
            generation: 1,
        };
        push(&mut r, a, 1, &[], t);
        push(&mut r, b, 1, &[], t);
        assert!(r.pop().is_some());
        assert!(r.pop().is_some());
        push(&mut r, a, 3, &[2], t);
        push(&mut r, b, 2, &[1], t);
        assert_eq!(r.pop().unwrap().0, b);
        assert_eq!(r.idrs(t + Duration::from_millis(30))[0].0, a);
        let new = Route {
            stream: 1,
            generation: 2,
        };
        push(&mut r, new, 1, &[], t + Duration::from_millis(31));
        assert_eq!(r.pop().unwrap().0, new);
        push(&mut r, a, 4, &[1], t + Duration::from_millis(32));
        assert!(r.pop().is_none());
        assert!(r.idrs(t + Duration::from_secs(1)).is_empty());
    }
    #[test]
    fn quiet_tail_and_unknown_metadata_fail_closed() {
        let t = Instant::now();
        let mut r = started(t);
        fragment(&mut r, 2, &[1], 0, 2, t);
        assert!(r.nacks(t + Duration::from_millis(20)).is_empty());
        assert_eq!(r.nacks(t + Duration::from_millis(25)).len(), 1);
        r.advance(t + Duration::from_millis(50));
        let mut d = meta(3, &[]);
        d.unknown = true;
        r.push(
            Route::default(),
            FragHeader {
                session_id: 7,
                frame_seq: 3,
                frag_idx: 0,
                frag_count: 1,
                flags: 0,
                pts_ms: 3,
            },
            d,
            &[3],
            t + Duration::from_millis(51),
        );
        assert_eq!(
            r.idrs(t + Duration::from_millis(51))[0].1,
            BreakReason::UnknownDependencies
        );
    }
    #[test]
    fn rtt_too_large_skips_futile_requests_and_retries_are_bounded() {
        let t = Instant::now();
        let mut r = started(t);
        r.set_rtt(Some(100));
        fragment(&mut r, 3, &[2], 0, 1, t);
        assert!(r.nacks(t + Duration::from_millis(5)).is_empty());
        assert_eq!(r.idrs(t + Duration::from_millis(50)).len(), 1);
        let mut r = started(t);
        fragment(&mut r, 3, &[1], 0, 1, t);
        assert_eq!(r.nacks(t + Duration::from_millis(5)).len(), 1);
        assert_eq!(r.nacks(t + Duration::from_millis(15)).len(), 1);
        assert!(r.nacks(t + Duration::from_millis(20)).is_empty());
    }
    #[test]
    fn routes_epochs_metadata_validation_and_memory_are_bounded() {
        let t = Instant::now();
        let mut r = Receiver::default();
        for stream in 1..=20 {
            let d = meta(1, &[]);
            r.push(
                Route {
                    stream,
                    generation: 2,
                },
                FragHeader {
                    session_id: 7,
                    frame_seq: 65535,
                    frag_idx: 0,
                    frag_count: 65535,
                    flags: 1,
                    pts_ms: 1,
                },
                d,
                &[1],
                t,
            );
        }
        assert!(r.streams.values().map(|s| s.pending.len()).sum::<usize>() <= MAX_PENDING);
        assert!(
            r.streams
                .values()
                .flat_map(|s| s.pending.values())
                .map(Pending::allocation)
                .sum::<usize>()
                <= MAX_MEMORY
        );
        let mut d = meta(2, &[1]);
        d.epoch = 2;
        r.push(
            Route {
                stream: 1,
                generation: 3,
            },
            FragHeader {
                session_id: 7,
                frame_seq: 0,
                frag_idx: 0,
                frag_count: 1,
                flags: 0,
                pts_ms: 2,
            },
            d,
            &[2],
            t,
        );
        assert!(!r.streams.contains_key(&Route {
            stream: 1,
            generation: 2
        }));
        r.retain(&[1]);
        assert_eq!(r.streams.len(), 1);
        assert!(!valid_dependencies(&meta(2, &[2])));
        let n = pb::VideoNack {
            remaining_ms: 30,
            stream_id: 1,
            generation: 0,
            epoch: 1,
            frame_id: 1,
            ranges: vec![],
        };
        assert!(!valid_nack(&n));
    }
    fn end(id: u64, fragments: u16) -> FrameEnd {
        FrameEnd {
            session: 7,
            route: Route::default(),
            epoch: 1,
            frame_id: id,
            fragments,
        }
    }
    #[test]
    fn frame_end_exposes_static_whole_frame_without_new_pixels() {
        let t = Instant::now();
        let mut r = started(t);
        r.frame_end(end(2, 3), t);
        assert!(r.nacks(t + Duration::from_millis(4)).is_empty());
        let n = r.nacks(t + Duration::from_millis(5));
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].frame_id, 2);
        assert!(n[0].ranges.is_empty());
        assert_eq!(r.stats(0).observed_missing_whole_frames, 1);
        // Marker count is descriptive, not an allocation request.
        assert!(r.streams[&Route::default()].pending[&2]
            .fragments
            .is_empty());
        fragment(&mut r, 2, &[1], 2, 3, t + Duration::from_millis(6));
        fragment(&mut r, 2, &[1], 0, 3, t + Duration::from_millis(7));
        fragment(&mut r, 2, &[1], 1, 3, t + Duration::from_millis(8));
        assert_eq!(r.pop().unwrap().1.frame_seq, 2);
        assert_eq!(r.stats(0).lost_frames, 0);
    }
    #[test]
    fn frame_end_is_scoped_bounded_and_does_not_extend_deadline() {
        let t = Instant::now();
        let mut r = started(t);
        for bad in [
            FrameEnd {
                epoch: 2,
                ..end(2, 3)
            },
            FrameEnd {
                route: Route {
                    stream: 1,
                    generation: 1,
                },
                ..end(2, 3)
            },
            end(u64::MAX, 3),
        ] {
            r.frame_end(bad, t);
        }
        assert!(r.streams[&Route::default()].pending.is_empty());
        fragment(&mut r, 2, &[1], 0, 3, t);
        r.frame_end(end(2, 4), t); // conflicting fragment count cannot suspect.
        assert!(r.nacks(t + Duration::from_millis(5)).is_empty());
        r.frame_end(end(2, 3), t + Duration::from_millis(5));
        let n = r.nacks(t + Duration::from_millis(10));
        assert_eq!(n[0].ranges, [pb::VideoFragmentRange { first: 1, last: 2 }]);
        for ms in [20, 34, 35, 40, 70] {
            r.frame_end(end(2, 3), t + Duration::from_millis(ms));
        }
        assert_eq!(r.stats(0).timed_out_frames, 1);
        assert!(r.streams[&Route::default()].pending.is_empty());
        assert!(r.nacks(t + Duration::from_millis(75)).is_empty());
        assert_eq!(r.streams[&Route::default()].epoch, 1);
    }
    #[test]
    fn frame_end_wire_rejects_truncation_extra_flags_and_invalid_routes() {
        let m = end(2, 65535);
        let wire = m.encode().unwrap();
        assert_eq!(FrameEnd::decode(&wire), Some(m));
        for length in 0..wire.len() {
            assert!(FrameEnd::decode(&wire[..length]).is_none());
        }
        for index in [4, 6, 10, 11] {
            let mut bad = wire.clone();
            bad[index] |= 1;
            assert!(FrameEnd::decode(&bad).is_none());
        }
        let mut bad = wire.clone();
        bad.push(0);
        assert!(FrameEnd::decode(&bad).is_none());
        assert!(FrameEnd {
            route: Route {
                stream: 0,
                generation: 1
            },
            ..m
        }
        .encode()
        .is_none());
        let mut r = Receiver::default();
        r.frame_end(m, Instant::now());
        assert!(r.streams.is_empty());
    }
}

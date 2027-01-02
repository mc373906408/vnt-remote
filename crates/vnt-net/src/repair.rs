use crate::datagram::Datagram as UdpSocket;
// Per-connection repair cache and wire budget, shared by all screen senders.
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, RwLock};
use vnt_proto::{
    pb,
    recovery::{self, Route},
    udp::FragHeader,
};

const TTL: Duration = Duration::from_millis(150);
const MAX_BYTES: usize = 32 * 1024 * 1024;
type Key = (Route, u64, u64);
struct Request {
    nack: pb::VideoNack,
    at: tokio::time::Instant,
}
struct Cached {
    key: Key,
    created: Instant,
    target: SocketAddr,
    packets: BTreeMap<u16, (Vec<u8>, u8)>,
    bytes: usize,
    peak_kbps: u32,
    completed: Option<(recovery::FrameEnd, Instant)>,
}

#[derive(Default)]
struct State {
    frames: VecDeque<Cached>,
    bytes: usize,
}
impl State {
    fn expire(&mut self, now: Instant) {
        while self.frames.front().is_some_and(|f| {
            now.saturating_duration_since(f.created) >= TTL || self.bytes > MAX_BYTES
        }) {
            self.bytes -= self.frames.pop_front().unwrap().bytes;
        }
    }
}

#[derive(Clone)]
pub struct VideoRepair {
    state: Arc<Mutex<State>>,
    requests: mpsc::Sender<Request>,
}
/// Own this guard for the lifetime of the authenticated connection.
pub struct RepairTask(tokio::task::JoinHandle<()>);
impl Drop for RepairTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl VideoRepair {
    pub fn start(
        socket: Arc<UdpSocket>,
        peer: Arc<RwLock<Option<SocketAddr>>>,
    ) -> (Self, RepairTask) {
        let (requests, mut rx) = mpsc::channel::<Request>(32);
        let repair = Self {
            state: Default::default(),
            requests,
        };
        let worker = repair.clone();
        let task = tokio::spawn(async move {
            let mut expiry = tokio::time::interval(Duration::from_millis(10));
            loop {
                let request = tokio::select! {
                    request = rx.recv() => { let Some(request) = request else { break; }; request },
                    _ = expiry.tick() => {
                        let target = *peer.read().await;
                        if let Some(target) = target {
                            for (marker, peak) in worker.completions(target, Instant::now()) {
                                if *peer.read().await != Some(target) { break; }
                                if let (Some(packet), Ok(budget)) = (marker.encode(),
                                    crate::transport::connection(&socket, target, marker.session, peak)) {
                                    let _ = tokio::time::timeout(Duration::from_millis(5),
                                        budget.send(&socket, target, &packet, crate::transport::Class::Signal)).await;
                                }
                            }
                        } else { worker.state.lock().unwrap().expire(Instant::now()); }
                        continue;
                    },
                };
                let deadline = request.at + Duration::from_millis(request.nack.remaining_ms as u64);
                if tokio::time::Instant::now() >= deadline {
                    continue;
                }
                let Some(target) = *peer.read().await else {
                    continue;
                };
                let packets = worker.take(&request.nack, target, Instant::now());
                log::debug!(
                    "RTX request: stream={} frame={} packets={} remaining_ms={}",
                    request.nack.stream_id,
                    request.nack.frame_id,
                    packets.len(),
                    request.nack.remaining_ms
                );
                for (packet, peak) in packets {
                    // No stale request may monopolize the wire or delay input.
                    if tokio::time::Instant::now() >= deadline {
                        break;
                    }
                    let result = tokio::time::timeout_at(deadline, async {
                        let Some((header, _)) = FragHeader::decode(&packet) else {
                            return Ok(());
                        };
                        let budget =
                            crate::transport::connection(&socket, target, header.session_id, peak)?;
                        // Account for both control delivery and the return trip.
                        if tokio::time::Instant::now() + budget.rtt() >= deadline {
                            return Ok(());
                        }
                        // A rebind invalidates the old destination/cache entry.
                        if *peer.read().await == Some(target) {
                            let send_by = deadline - budget.rtt();
                            if tokio::time::timeout_at(
                                send_by,
                                budget.send(&socket, target, &packet, crate::transport::Class::Rtx),
                            )
                            .await
                            .map_err(|_| {
                                std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "repair playback deadline",
                                )
                            })?? > 0
                            {
                                worker.sent(&request.nack, target, header.frag_idx);
                            }
                        }
                        Ok::<_, std::io::Error>(())
                    })
                    .await;
                    if !matches!(result, Ok(Ok(()))) {
                        break;
                    }
                }
            }
        });
        (repair, RepairTask(task))
    }
    pub fn request(&self, nack: pb::VideoNack) {
        if recovery::valid_nack(&nack) {
            let _ = self.requests.try_send(Request {
                nack,
                at: tokio::time::Instant::now(),
            });
        }
    }
    pub(crate) fn cache(
        &self,
        route: Route,
        d: &pb::VideoDependencies,
        h: FragHeader,
        packet: &[u8],
        target: SocketAddr,
        peak_kbps: u32,
    ) {
        let now = Instant::now();
        let key = (route, d.epoch, d.frame_id);
        let mut s = self.state.lock().unwrap();
        s.expire(now);
        // Remove obsolete encoder epochs and screen generations immediately.
        let mut removed = 0;
        s.frames.retain(|f| {
            let stale = f.key.0.stream == route.stream
                && (f.key.0 != route || f.key.1 != d.epoch || f.target != target);
            if stale {
                removed += f.bytes;
            }
            !stale
        });
        s.bytes -= removed;
        if !s.frames.iter().any(|f| f.key == key) {
            let overhead = std::mem::size_of::<Cached>() + 128;
            s.frames.push_back(Cached {
                key,
                created: now,
                target,
                packets: BTreeMap::new(),
                bytes: overhead,
                peak_kbps,
                completed: None,
            });
            s.bytes += overhead;
        }
        let f = s.frames.iter_mut().find(|f| f.key == key).unwrap();
        if f.packets.contains_key(&h.frag_idx) {
            return;
        }
        // Include tree/vector overhead in the bound, not just media payload.
        let allocation = packet.len() + 128;
        f.packets.insert(h.frag_idx, (packet.to_vec(), 0));
        f.bytes += allocation;
        s.bytes += allocation;
        s.expire(now);
    }
    /// Only complete originals may announce an idle tail. A cancelled or failed
    /// send leaves no marker; it cannot request fragments that were never sent.
    pub(crate) fn complete(&self, marker: recovery::FrameEnd, target: SocketAddr) {
        let mut state = self.state.lock().unwrap();
        if let Some(frame) = state.frames.iter_mut().find(|f| {
            f.key == (marker.route, marker.epoch, marker.frame_id)
                && f.target == target
                && f.packets.len() == marker.fragments as usize
        }) {
            frame.completed = Some((marker, Instant::now()));
        }
    }
    fn completions(&self, target: SocketAddr, now: Instant) -> Vec<(recovery::FrameEnd, u32)> {
        let mut state = self.state.lock().unwrap();
        state.expire(now);
        let mut latest = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for frame in state.frames.iter_mut().rev() {
            if frame.target != target {
                continue;
            }
            // A newer partially sent frame does not hide the last completed one.
            let Some((marker, at)) = &mut frame.completed else {
                continue;
            };
            if !latest.insert(marker.route) {
                continue;
            }
            if now.saturating_duration_since(*at) >= Duration::from_millis(10) {
                *at = now;
                out.push((*marker, frame.peak_kbps));
            }
        }
        out
    }
    fn take(&self, nack: &pb::VideoNack, target: SocketAddr, now: Instant) -> Vec<(Vec<u8>, u32)> {
        if !recovery::valid_nack(nack) {
            return Vec::new();
        }
        let key = (
            Route {
                stream: nack.stream_id,
                generation: nack.generation,
            },
            nack.epoch,
            nack.frame_id,
        );
        let mut s = self.state.lock().unwrap();
        s.expire(now);
        let Some(f) = s
            .frames
            .iter_mut()
            .find(|f| f.key == key && f.target == target)
        else {
            return Vec::new();
        };
        f.packets
            .iter_mut()
            .filter_map(|(&idx, (packet, attempts))| {
                if *attempts >= 2
                    || !nack.ranges.is_empty()
                        && !nack
                            .ranges
                            .iter()
                            .any(|r| (r.first..=r.last).contains(&(idx as u32)))
                {
                    return None;
                }
                let mut packet = packet.clone();
                packet[10] |= recovery::FLAG_REPAIR;
                Some((packet, f.peak_kbps))
            })
            .collect()
    }
    // Only the single repair worker commits successful sends. Merely selecting
    // packets (or cancelling during pacing) must not exhaust retry allowance.
    fn sent(&self, nack: &pb::VideoNack, target: SocketAddr, index: u16) {
        let key = (
            Route {
                stream: nack.stream_id,
                generation: nack.generation,
            },
            nack.epoch,
            nack.frame_id,
        );
        if let Some((_, attempts)) = self
            .state
            .lock()
            .unwrap()
            .frames
            .iter_mut()
            .find(|f| f.key == key && f.target == target)
            .and_then(|f| f.packets.get_mut(&index))
        {
            *attempts = attempts.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> VideoRepair {
        let (requests, _rx) = mpsc::channel(32);
        VideoRepair {
            state: Default::default(),
            requests,
        }
    }
    fn cache(r: &VideoRepair, id: u64, idx: u16) {
        let h = FragHeader {
            session_id: 7,
            frame_seq: id as u16,
            frag_idx: idx,
            frag_count: 3,
            flags: recovery::FLAG_DEPENDENCIES,
            pts_ms: 0,
        };
        let d = pb::VideoDependencies {
            region: false,
            refinement_continues: false,
            base_frame_id: 0,
            cursor_embedded: false,
            timing: None,
            epoch: 2,
            frame_id: id,
            references: vec![],
            independent: false,
            unknown: true,
        };
        let mut packet = vec![0; 1415];
        h.encode_to(&mut packet);
        r.cache(
            Route::default(),
            &d,
            h,
            &packet,
            "127.0.0.1:1234".parse().unwrap(),
            1000,
        );
    }
    fn nack() -> pb::VideoNack {
        pb::VideoNack {
            remaining_ms: 30,
            stream_id: 0,
            generation: 0,
            epoch: 2,
            frame_id: 1,
            ranges: vec![pb::VideoFragmentRange { first: 1, last: 1 }],
        }
    }
    #[test]
    fn cache_is_scoped_bounded_expires_and_limits_duplicate_requests() {
        let r = fixture();
        let peer = "127.0.0.1:1234".parse().unwrap();
        for idx in 0..3 {
            cache(&r, 1, idx);
        }
        let n = nack();
        let packets = r.take(&n, peer, Instant::now());
        assert_eq!(packets.len(), 1);
        assert_ne!(packets[0].0[10] & recovery::FLAG_REPAIR, 0);
        assert_eq!(FragHeader::decode(&packets[0].0).unwrap().0.frag_idx, 1);
        // A denied budget does not consume either of the two wire attempts.
        assert_eq!(r.take(&n, peer, Instant::now()).len(), 1);
        r.sent(&n, peer, 1);
        assert_eq!(r.take(&n, peer, Instant::now()).len(), 1);
        r.sent(&n, peer, 1);
        assert!(r.take(&n, peer, Instant::now()).is_empty());
        let mut n = nack();
        n.epoch = 3;
        assert!(r.take(&n, peer, Instant::now()).is_empty());
        n.epoch = 2;
        n.ranges.clear();
        assert!(r
            .take(&n, "127.0.0.1:5678".parse().unwrap(), Instant::now())
            .is_empty());
        assert_eq!(r.take(&n, peer, Instant::now()).len(), 2);
        assert!(r.take(&n, peer, Instant::now() + TTL).is_empty());
        assert_eq!(r.state.lock().unwrap().bytes, 0);
        for id in 1..=24000 {
            cache(&r, id, 0);
        }
        let mut state = r.state.lock().unwrap();
        assert!(state.bytes <= MAX_BYTES);
        state.expire(Instant::now() + TTL);
        assert!(state.frames.is_empty());
    }
    #[test]
    fn only_completed_latest_frame_repeats_until_cache_expiry() {
        let r = fixture();
        let target = "127.0.0.1:1234".parse().unwrap();
        let marker = recovery::FrameEnd {
            session: 7,
            route: Route::default(),
            epoch: 2,
            frame_id: 1,
            fragments: 3,
        };
        cache(&r, 1, 0);
        r.complete(marker, target);
        assert!(r.completions(target, Instant::now()).is_empty());
        for index in 1..3 {
            cache(&r, 1, index);
        }
        r.complete(marker, target);
        let now = Instant::now();
        assert!(r.completions(target, now).is_empty());
        assert_eq!(
            r.completions(target, now + Duration::from_millis(10))[0].0,
            marker
        );
        assert!(r
            .completions(target, now + Duration::from_millis(11))
            .is_empty());
        cache(&r, 2, 0);
        assert_eq!(
            r.completions(target, now + Duration::from_millis(20))[0].0,
            marker
        );
        for index in 1..3 {
            cache(&r, 2, index);
        }
        let next = recovery::FrameEnd {
            frame_id: 2,
            ..marker
        };
        r.complete(next, target);
        let items = r.completions(target, now + Duration::from_millis(30));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, next);
        assert!(r
            .completions(
                "127.0.0.1:2345".parse().unwrap(),
                now + Duration::from_millis(40)
            )
            .is_empty());
        assert!(r.completions(target, Instant::now() + TTL).is_empty());
    }
}

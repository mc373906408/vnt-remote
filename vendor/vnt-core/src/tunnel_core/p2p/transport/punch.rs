use crate::context::config::{PunchRule, allow_punch, punch_model_for};
use crate::context::nat::PunchBackoff;
use crate::context::{AppState, SharedNetworkAddr};
use crate::crypto::PacketCrypto;
use crate::protocol::client_message::{
    NETWORK_CODE_HASH_LEN, NodeIdentityTemplate, PunchInfo, network_code_hash,
};
use crate::protocol::ip_packet_protocol::{HEAD_LENGTH, MsgType, NetPacket};
use crate::protocol::transmission::TransmissionBytes;
use crate::runtime_config::RuntimePolicyStore;
use crate::tunnel_core::outbound::BasicOutbound;
use crate::tunnel_core::p2p::transport::nat_test::{
    my_nat_info, query_tcp_public_addr_loop, query_udp_public_addr_loop,
};
use anyhow::bail;
use rustp2p_core::nat::NatType;
use rustp2p_core::punch::{PunchModel, PunchPolicy, PunchPolicySet, Puncher};
use rustp2p_core::socket::LocalInterface;
use std::collections::HashSet;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const MAX_CONCURRENT_PUNCHES: usize = 4;
const PUNCH_POLICIES: [PunchPolicy; 4] = [
    PunchPolicy::IPv4Tcp,
    PunchPolicy::IPv4Udp,
    PunchPolicy::IPv6Tcp,
    PunchPolicy::IPv6Udp,
];

#[derive(Clone)]
struct PunchLimiter {
    semaphore: Arc<Semaphore>,
    peers: Arc<parking_lot::Mutex<HashSet<Ipv4Addr>>>,
}

struct PunchPermit {
    _permit: OwnedSemaphorePermit,
    peer: Ipv4Addr,
    peers: Arc<parking_lot::Mutex<HashSet<Ipv4Addr>>>,
}

impl Drop for PunchPermit {
    fn drop(&mut self) {
        self.peers.lock().remove(&self.peer);
    }
}

impl Default for PunchLimiter {
    fn default() -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_PUNCHES)),
            peers: Default::default(),
        }
    }
}

impl PunchLimiter {
    fn try_acquire(&self, peer: Ipv4Addr) -> Option<PunchPermit> {
        let permit = self.semaphore.clone().try_acquire_owned().ok()?;
        if !self.peers.lock().insert(peer) {
            return None;
        }
        Some(PunchPermit {
            _permit: permit,
            peer,
            peers: self.peers.clone(),
        })
    }
}

pub type PunchInfoGetter = std::sync::Arc<dyn Fn(Ipv4Addr) -> Option<PunchInfo> + Send + Sync>;

struct AssistantCleanup(Puncher);

impl Drop for AssistantCleanup {
    fn drop(&mut self) {
        if let Err(error) = self.0.apply_nat_model(NatType::Cone) {
            log::debug!("release idle punch sockets: {error}");
        }
    }
}

fn is_other_peer(src_ip: Ipv4Addr, dest_ip: Ipv4Addr) -> bool {
    dest_ip != src_ip
}

pub async fn punch_task(
    state: AppState,
    outbound: BasicOutbound,
    sockets: Puncher,
    interface: Option<LocalInterface>,
    policy: RuntimePolicyStore,
) -> anyhow::Result<()> {
    let _cleanup = AssistantCleanup(sockets.clone());
    let mut sessions = state.punch_backoff.subscribe();
    let mut policy_changes = policy.subscribe_punch();
    loop {
        let active = active_peers(&mut sessions, &policy);
        if !active.is_empty() && state.network.ip().is_some() {
            // These are owned futures: dropping this scope closes STUN TCP
            // connections and cancels probes before assistant sockets release.
            {
                let local_tcp_port = state
                    .p2p_listen_addrs()
                    .into_iter()
                    .find(|addr| addr.protocol == "TCP" && addr.addr.is_ipv4())
                    .map_or(0, |addr| addr.addr.port());
                let probes = async {
                    tokio::join!(
                        my_nat_info(state.clone(), sockets.clone(), policy.clone()),
                        query_udp_public_addr_loop(state.clone(), sockets.clone(), policy.clone()),
                        query_tcp_public_addr_loop(
                            state.clone(),
                            local_tcp_port,
                            interface.clone(),
                            policy.clone(),
                        ),
                    );
                };
                tokio::pin!(probes);
                loop {
                    let active = active_peers(&mut sessions, &policy);
                    if active.is_empty() || state.network.ip().is_none() {
                        break;
                    }
                    tokio::select! {
                        _ = &mut probes => break,
                        _ = async {
                            if let Err(error) = negotiate_active(&state, &outbound, &policy, active).await {
                                log::debug!("active peer negotiation failed: {error}");
                            }
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        } => {},
                        changed = sessions.changed() => if changed.is_err() { return Ok(()); },
                        changed = policy_changes.changed() => if changed.is_err() { return Ok(()); },
                    }
                }
            }
            sockets.apply_nat_model(NatType::Cone)?;
        } else {
            tokio::select! {
                changed = sessions.changed() => if changed.is_err() { return Ok(()); },
                changed = policy_changes.changed() => if changed.is_err() { return Ok(()); },
                _ = tokio::time::sleep(Duration::from_secs(1)), if !active.is_empty() => {},
            }
        }
    }
}

fn active_peers(
    sessions: &mut tokio::sync::watch::Receiver<crate::context::nat::PeerSessions>,
    policy: &RuntimePolicyStore,
) -> Vec<Ipv4Addr> {
    let policy = policy.load();
    sessions
        .borrow_and_update()
        .peers
        .keys()
        .copied()
        .filter(|peer| !policy.no_punch && allow_punch(&policy.turn, peer))
        .collect()
}

async fn negotiate_active(
    state: &AppState,
    outbound: &BasicOutbound,
    policy: &RuntimePolicyStore,
    peers: Vec<Ipv4Addr>,
) -> anyhow::Result<()> {
    let Some(net) = state.network.get() else {
        return Ok(());
    };
    for peer in peers {
        if !is_other_peer(net.ip, peer) || !state.punch_backoff.is_active(peer) {
            continue;
        }
        let Some(mut info) = state.get_punch_info(peer) else {
            continue;
        };
        info.punch_model = punch_model_for(&policy.load().punch_model, &peer);
        let missing = state
            .route_table
            .missing_punch_policies(&peer, &info.punch_model);
        if !has_any_punch_policy(&missing) || !state.punch_backoff.try_begin(peer) {
            continue;
        }
        info.punch_model = missing;
        let payload = info.encode();
        let mut packet = NetPacket::new(TransmissionBytes::zeroed_size(
            HEAD_LENGTH + payload.len(),
            outbound.encrypt_reserve(),
        ))?;
        packet.set_msg_type(MsgType::PunchStart1);
        packet.set_ttl(15);
        packet.set_src_id(net.ip.into());
        packet.set_dest_id(peer.into());
        packet.set_payload(&payload)?;
        if let Err(error) = outbound.send_encrypted_packet(net, peer, packet).await {
            log::debug!("punch negotiation failed for {peer}: {error}");
        }
    }
    Ok(())
}
#[derive(Clone)]
pub struct NatPuncher {
    network: SharedNetworkAddr,
    punch_backoff: PunchBackoff,
    puncher: Option<Puncher>,
    packet_crypto: PacketCrypto,
    limiter: PunchLimiter,
    policy: RuntimePolicyStore,
    network_code_hash: [u8; NETWORK_CODE_HASH_LEN],
}

impl NatPuncher {
    pub fn new(
        network: SharedNetworkAddr,
        punch_backoff: PunchBackoff,
        puncher: Option<Puncher>,
        packet_crypto: PacketCrypto,
        policy: RuntimePolicyStore,
        identity: NodeIdentityTemplate,
    ) -> Self {
        Self {
            network,
            punch_backoff,
            puncher,
            packet_crypto,
            limiter: PunchLimiter::default(),
            policy,
            network_code_hash: network_code_hash(&identity.network_code),
        }
    }
    pub fn punch(
        &self,
        dest_ip: Ipv4Addr,
        punch_info: PunchInfo,
    ) -> anyhow::Result<Option<PunchPolicySet>> {
        let Some(puncher) = self.puncher.clone() else {
            return Ok(None);
        };
        if self.policy.load().no_punch || !self.punch_backoff.is_active(dest_ip) {
            return Ok(None);
        }
        let Some((punch_model, effective_policies)) =
            self.effective_punch_model(dest_ip, &punch_info)
        else {
            log::debug!("skip punch to {dest_ip}: punch model intersection is empty");
            return Ok(None);
        };
        let Some(permit) = self.limiter.try_acquire(dest_ip) else {
            log::debug!("skip punch to {dest_ip}: concurrent punch limit reached");
            return Ok(None);
        };
        if !self.punch_backoff.try_begin_punch(dest_ip) {
            log::debug!("skip punch to {dest_ip}: punched within the last second");
            return Ok(None);
        }
        self.spawn_punch(
            puncher,
            dest_ip,
            punch_info,
            punch_model,
            Some(Duration::from_millis(50)),
            permit,
        )?;
        Ok(Some(effective_policies))
    }
    pub fn punch_uncheck(&self, dest_ip: Ipv4Addr, punch_info: PunchInfo) -> anyhow::Result<()> {
        self.punch_uncheck_delay(dest_ip, punch_info, None)
    }
    fn punch_uncheck_delay(
        &self,
        dest_ip: Ipv4Addr,
        punch_info: PunchInfo,
        time: Option<Duration>,
    ) -> anyhow::Result<()> {
        let Some(puncher) = self.puncher.clone() else {
            return Ok(());
        };
        if self.policy.load().no_punch || !self.punch_backoff.is_active(dest_ip) {
            return Ok(());
        }
        let Some((punch_model, _)) = self.effective_punch_model(dest_ip, &punch_info) else {
            log::debug!("skip punch to {dest_ip}: punch model intersection is empty");
            return Ok(());
        };
        let Some(permit) = self.limiter.try_acquire(dest_ip) else {
            log::debug!("skip punch to {dest_ip}: concurrent punch limit reached");
            return Ok(());
        };
        if !self.punch_backoff.try_begin_punch(dest_ip) {
            log::debug!("skip punch to {dest_ip}: punched within the last second");
            return Ok(());
        }
        self.spawn_punch(puncher, dest_ip, punch_info, punch_model, time, permit)
    }
    fn effective_punch_model(
        &self,
        dest_ip: Ipv4Addr,
        punch_info: &PunchInfo,
    ) -> Option<(PunchModel, PunchPolicySet)> {
        let policy = self.policy.load();
        effective_punch_model(&policy.punch_model, dest_ip, punch_info.punch_model.clone())
    }
    fn spawn_punch(
        &self,
        puncher: Puncher,
        dest_ip: Ipv4Addr,
        punch_info: PunchInfo,
        punch_model: PunchModel,
        time: Option<Duration>,
        permit: PunchPermit,
    ) -> anyhow::Result<()> {
        let Some(src_ip) = self.network.ip() else {
            bail!("not ip");
        };
        let packet_crypto = self.packet_crypto.clone();
        let network_code_hash = self.network_code_hash;
        let backoff = self.punch_backoff.clone();
        let Some(session_id) = backoff.session_id(dest_ip) else {
            return Ok(());
        };
        let mut sessions = backoff.subscribe();
        let policy = self.policy.clone();
        let punch_rules = policy.load().punch_model.clone();
        let mut policy_changes = policy.subscribe_punch();
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                result = async {
                    if let Some(time) = time { tokio::time::sleep(time).await; }
                    punch_now(puncher, src_ip, dest_ip, punch_info, punch_model,
                        packet_crypto, network_code_hash).await
                } => {
                    if let Err(error) = result { log::warn!("punch send error {error:?}"); }
                },
                _ = async {
                    loop {
                        if backoff.session_id(dest_ip) != Some(session_id)
                            || policy.load().no_punch
                            || policy.load().punch_model != punch_rules
                            || !allow_punch(&policy.load().turn, &dest_ip) {
                            break;
                        }
                        tokio::select! {
                            changed = sessions.changed() => if changed.is_err() { break; },
                            changed = policy_changes.changed() => if changed.is_err() { break; },
                        }
                    }
                } => {},
            }
        });
        Ok(())
    }
}
async fn punch_now(
    puncher: Puncher,
    src_ip: Ipv4Addr,
    dest_ip: Ipv4Addr,
    nat_info: PunchInfo,
    punch_model: PunchModel,
    packet_crypto: PacketCrypto,
    network_code_hash: [u8; NETWORK_CODE_HASH_LEN],
) -> anyhow::Result<()> {
    let packet = build_punch_request(src_ip, dest_ip, &packet_crypto, network_code_hash)?;
    let buf = packet.into_buffer().into_bytes().freeze();
    let punch_info = rustp2p_core::punch::PunchInfo::new(punch_model, nat_info.nat_info);
    puncher
        .punch_now(Some(buf.clone()), buf, punch_info)
        .await?;
    Ok(())
}

fn build_punch_request(
    src_ip: Ipv4Addr,
    dest_ip: Ipv4Addr,
    packet_crypto: &PacketCrypto,
    network_code_hash: [u8; NETWORK_CODE_HASH_LEN],
) -> anyhow::Result<NetPacket<TransmissionBytes>> {
    let mut packet = NetPacket::new(TransmissionBytes::zeroed_size(
        HEAD_LENGTH + network_code_hash.len(),
        packet_crypto.encrypt_reserve(),
    ))?;
    packet.set_msg_type(MsgType::PunchReq);
    packet.set_ttl(1);
    packet.set_src_id(src_ip.into());
    packet.set_dest_id(dest_ip.into());
    packet.set_payload(&network_code_hash)?;
    packet_crypto.encrypt_in_place(&mut packet)?;
    Ok(packet)
}

fn effective_punch_model(
    rules: &[PunchRule],
    dest_ip: Ipv4Addr,
    peer_model: PunchPolicySet,
) -> Option<(PunchModel, PunchPolicySet)> {
    let local_model = punch_model_for(rules, &dest_ip);
    let effective_policies = intersect_punch_policies(&local_model, &peer_model);
    has_any_punch_policy(&effective_policies)
        .then(|| (local_model & peer_model, effective_policies))
}

fn intersect_punch_policies(left: &PunchPolicySet, right: &PunchPolicySet) -> PunchPolicySet {
    let mut intersection = PunchPolicySet::empty();
    for policy in PUNCH_POLICIES {
        if left.is_match(policy) && right.is_match(policy) {
            intersection.or(policy);
        }
    }
    intersection
}

fn has_any_punch_policy(policies: &PunchPolicySet) -> bool {
    PUNCH_POLICIES
        .into_iter()
        .any(|policy| policies.is_match(policy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_candidates_require_a_live_stream_and_enabled_policy() {
        use crate::context::config::Config;
        use crate::runtime_config::RuntimePolicy;
        let backoff = PunchBackoff::default();
        let peer = Ipv4Addr::new(10, 26, 0, 2);
        let mut sessions = backoff.subscribe();
        let mut config = Config::default();
        let policy = RuntimePolicyStore::new(RuntimePolicy::from_config(&config));
        assert!(active_peers(&mut sessions, &policy).is_empty());
        let stream = backoff.session(peer);
        assert_eq!(active_peers(&mut sessions, &policy), vec![peer]);
        config.no_punch = true;
        policy.store(RuntimePolicy::from_config(&config));
        assert!(active_peers(&mut sessions, &policy).is_empty());
        config.no_punch = false;
        policy.store(RuntimePolicy::from_config(&config));
        assert_eq!(active_peers(&mut sessions, &policy), vec![peer]);
        drop(stream);
        assert!(active_peers(&mut sessions, &policy).is_empty());
    }

    #[test]
    fn both_ip_directions_are_candidates_but_self_is_not() {
        let src = Ipv4Addr::new(10, 26, 0, 2);

        assert!(is_other_peer(src, Ipv4Addr::new(10, 26, 0, 1)));
        assert!(is_other_peer(src, Ipv4Addr::new(10, 26, 0, 3)));
        assert!(!is_other_peer(src, src));
    }

    #[test]
    fn current_punch_request_contains_only_the_16_byte_network_hash() {
        let crypto = PacketCrypto::new_from_str(None).unwrap();
        let expected = network_code_hash("mesh-a");
        let packet = build_punch_request(
            Ipv4Addr::new(10, 26, 0, 2),
            Ipv4Addr::new(10, 26, 0, 3),
            &crypto,
            expected,
        )
        .unwrap();
        assert_eq!(packet.msg_type().unwrap(), MsgType::PunchReq);
        assert_eq!(packet.payload(), expected);
        assert_eq!(packet.payload().len(), 16);
    }

    #[test]
    fn punch_limiter_is_shared_and_releases_capacity() {
        let limiter = PunchLimiter::default();
        let clone = limiter.clone();
        let mut permits = Vec::new();

        for index in 0..MAX_CONCURRENT_PUNCHES {
            permits.push(
                limiter
                    .try_acquire(Ipv4Addr::new(10, 26, 0, index as u8 + 1))
                    .expect("前四个目标应获得许可"),
            );
        }
        assert!(
            clone.try_acquire(Ipv4Addr::new(10, 26, 0, 5)).is_none(),
            "克隆必须共享同一个全局并发上限"
        );

        permits.pop();

        assert!(
            clone.try_acquire(Ipv4Addr::new(10, 26, 0, 5)).is_some(),
            "任务结束释放许可后应能立即开始下一轮"
        );
    }

    #[test]
    fn punch_rounds_for_one_peer_never_overlap_and_cancel_releases_it() {
        let limiter = PunchLimiter::default();
        let peer = Ipv4Addr::new(10, 26, 0, 2);
        let permit = limiter.try_acquire(peer).unwrap();
        assert!(limiter.clone().try_acquire(peer).is_none());
        drop(permit);
        assert!(limiter.try_acquire(peer).is_some());
    }

    #[test]
    fn punch_model_uses_local_and_peer_intersection() {
        let rules = vec!["001,IPv4Tcp,IPv6Udp".parse::<PunchRule>().unwrap()];
        let mut peer = PunchPolicySet::empty();
        peer.or(PunchPolicy::IPv4Tcp);
        peer.or(PunchPolicy::IPv4Udp);

        let (effective, effective_policies) = effective_punch_model(
            &rules,
            "001"
                .parse::<crate::connection_id::ConnectionId>()
                .unwrap()
                .transport_key(),
            peer,
        )
        .expect("IPv4Tcp is allowed by both peers");
        assert!(effective.is_match(PunchPolicy::IPv4Tcp));
        assert!(!effective.is_match(PunchPolicy::IPv4Udp));
        assert!(!effective.is_match(PunchPolicy::IPv6Udp));
        assert!(effective_policies.is_match(PunchPolicy::IPv4Tcp));
        assert!(!effective_policies.is_match(PunchPolicy::IPv4Udp));
        assert!(!effective_policies.is_match(PunchPolicy::IPv6Udp));

        let mut incompatible = PunchPolicySet::empty();
        incompatible.or(PunchPolicy::IPv6Tcp);
        assert!(
            effective_punch_model(
                &rules,
                "001"
                    .parse::<crate::connection_id::ConnectionId>()
                    .unwrap()
                    .transport_key(),
                incompatible
            )
            .is_none()
        );
    }
}

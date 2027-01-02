//! Disposable application-QUIC topology for desktop probes.
//! LAN probes use an explicit peer or a third core beside the host. Server
//! probes use VNT_TEST_SERVER and a fresh VNT_DIAGNOSTIC_NETWORK_CODE on both
//! machines. Discovery pins the UDP address family for reproducible WAN runs.
//! Explicit P2P runs may pin VNT_DIAGNOSTIC_BIND_IP and/or VNT_DIAGNOSTIC_INTERFACE
//! to keep the same path on multi-homed hosts without changing system routes.
use anyhow::{anyhow, ensure, Context};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use vnt_core::{
    api::VntApi, connection_id::ConnectionId, context::config::Config, log_manager::InstanceLog,
    network_info::RuntimeChangeManager,
};
use vnt_net::{
    datagram::OverlayDatagrams,
    overlay::{self, Peer},
    session::SessionChannel,
};

const VIEWER: &str = "001";
const HOST: &str = "002";
const RELAY: &str = "003";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Route {
    P2p,
    Relay,
    Server,
    Discover { ipv6: bool },
}

enum Hop {
    Listen(u16),
    Connect(SocketAddr, &'static str),
    Server { punch: Option<(&'static str, bool)> },
}

pub struct Topology {
    node: RuntimeChangeManager,
    _discovery: Option<vnt_core::application::PeerSession>,
    relay: Option<RuntimeChangeManager>,
    pub peer: Peer,
    pub incoming: mpsc::Receiver<(SessionChannel, SocketAddr)>,
    pub route: Route,
    peer_protocol: &'static str,
}

async fn start_node(
    id: &str,
    hop: Hop,
    target: Option<&str>,
) -> anyhow::Result<RuntimeChangeManager> {
    let key = std::env::var("VNT_DIAGNOSTIC_LINK_KEY")?;
    ensure!(!key.is_empty(), "missing disposable network key");
    let mut config = Config {
        network_code: "vnt-live-probe".into(),
        device_id: format!("probe-{id}"),
        connection_id: Some(id.parse().map_err(anyhow::Error::msg)?),
        password: Some(key),
        no_punch: true,
        ..Default::default()
    };
    match hop {
        Hop::Listen(port) => config.tunnel_port = Some(port),
        Hop::Connect(address, protocol) => config.peer_address.push(
            format!("{protocol}://{address}")
                .parse()
                .map_err(anyhow::Error::msg)?,
        ),
        Hop::Server { punch } => {
            config.network_code = std::env::var("VNT_DIAGNOSTIC_NETWORK_CODE")?;
            ensure!(
                !config.network_code.trim().is_empty(),
                "missing disposable network code"
            );
            let address = std::env::var("VNT_TEST_SERVER")?;
            ensure!(!address.trim().is_empty(), "missing VNT test server");
            config
                .server_addr
                .push(address.parse().map_err(anyhow::Error::msg)?);
            if let Some((peer, ipv6)) = punch {
                config.no_punch = false;
                let policy = if ipv6 { "IPv6Udp" } else { "IPv4Udp" };
                config.punch_model.push(format!("{peer},{policy}").parse()?);
            }
        }
    }
    if let Some(target) = target {
        config.turn.push(format!("{target},{RELAY}").parse()?);
    }
    if matches!(hop, Hop::Listen(_) | Hop::Connect(..)) && id != RELAY && target.is_none() {
        config.outbound_interface = std::env::var("VNT_DIAGNOSTIC_INTERFACE").ok();
        if let Ok(ip) = std::env::var("VNT_DIAGNOSTIC_BIND_IP") {
            let ip = ip.parse().context("invalid VNT_DIAGNOSTIC_BIND_IP")?;
            let port = config.tunnel_port.take().unwrap_or(0);
            config.tunnel_addr.push(SocketAddr::new(ip, port));
        }
    }
    let manager =
        RuntimeChangeManager::new(config, None, Arc::new(InstanceLog::new("probe"))).await?;
    let network =
        tokio::time::timeout(Duration::from_secs(10), manager.wait_network_ready()).await??;
    ensure!(
        network.ip == key_for(id),
        "VNT assigned a different connection ID"
    );
    Ok(manager)
}

fn key_for(id: &str) -> Ipv4Addr {
    id.parse::<ConnectionId>().unwrap().transport_key()
}

impl Topology {
    pub async fn start(controller_target: Option<&str>, port: u16) -> anyhow::Result<Option<Self>> {
        let route = match std::env::var("VNT_DIAGNOSTIC_ROUTE").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("quic") => return Ok(None),
            Ok("p2p") => Route::P2p,
            Ok("relay") => Route::Relay,
            Ok("server") => Route::Server,
            Ok("discover") => Route::Discover { ipv6: true },
            Ok("discover4") => Route::Discover { ipv6: false },
            _ => anyhow::bail!("select quic, p2p, relay, server, discover or discover4"),
        };
        let discovery = matches!(route, Route::Discover { .. });
        let port = port.checked_add(1).context("need a separate VNT port")?;
        let peer_protocol = match std::env::var("VNT_DIAGNOSTIC_PEER_PROTOCOL").as_deref() {
            Err(std::env::VarError::NotPresent) if discovery => "udp",
            Err(std::env::VarError::NotPresent) | Ok("tcp") => "tcp",
            Ok("udp") => "udp",
            _ => anyhow::bail!("select tcp or udp for the VNT peer link"),
        };
        ensure!(
            !discovery || peer_protocol == "udp",
            "discovery requires UDP"
        );
        let (id, target) = if controller_target.is_some() {
            (VIEWER, HOST)
        } else {
            (HOST, VIEWER)
        };
        let (hop, relay) = match (route, controller_target) {
            (Route::Server, _) => (Hop::Server { punch: None }, None),
            (Route::Discover { ipv6 }, _) => (
                Hop::Server {
                    punch: Some((target, ipv6)),
                },
                None,
            ),
            (_, Some(ip)) => (
                Hop::Connect(SocketAddr::new(ip.parse()?, port), peer_protocol),
                None,
            ),
            (Route::Relay, None) => (
                Hop::Connect(SocketAddr::from((Ipv4Addr::LOCALHOST, port)), peer_protocol),
                Some(start_node(RELAY, Hop::Listen(port), None).await?),
            ),
            (Route::P2p, None) => (Hop::Listen(port), None),
        };
        let node = start_node(id, hop, (route == Route::Relay).then_some(target)).await?;
        let api = node.api().context("missing VNT API")?;
        let endpoint = api
            .application_endpoint()
            .context("missing application endpoint")?;
        let datagrams = Arc::new(OverlayDatagrams::with_routes(api.clone()));
        datagrams.set_local(SocketAddr::from((key_for(id), 29875)));
        let cancel = CancellationToken::new();
        let (tx, incoming) = mpsc::channel(4);
        overlay::listen(endpoint.clone(), datagrams.clone(), cancel.clone(), tx);
        let peer = Peer {
            endpoint,
            ip: key_for(target),
            datagrams,
            cancel,
            dialing: Default::default(),
        };
        // The discovery diagnostic waits for a route before opening any stream.
        let _discovery = discovery.then(|| peer.endpoint.peer_session(peer.ip));
        let topology = Self {
            node,
            _discovery,
            relay,
            peer,
            incoming,
            route,
            peer_protocol,
        };
        // Wait for both sides of a local relay. Advertising the host before
        // its own hop is usable can lose the first application handshake.
        if controller_target.is_some() || route != Route::P2p {
            let wait = if controller_target.is_some() && discovery {
                eprintln!("VNT discovery: waiting for a direct UDP route");
                Duration::from_secs(120)
            } else {
                Duration::from_secs(15)
            };
            tokio::time::timeout(wait, async {
                while !topology.ready(&api, controller_target.is_some()) {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .context("VNT next hop unavailable")?;
            if controller_target.is_some() {
                topology.verify()?;
            }
        }
        Ok(Some(topology))
    }
    fn ready(&self, api: &VntApi, viewer: bool) -> bool {
        match self.route {
            Route::P2p => api.is_direct(&self.peer.ip),
            Route::Discover { .. } if viewer => api.is_direct(&self.peer.ip),
            Route::Relay => api.is_direct(&key_for(RELAY)),
            Route::Server | Route::Discover { .. } => api.server_node_list().iter().any(|s| {
                s.connected
                    && (!viewer || s.client_map.get(&self.peer.ip).is_some_and(|p| p.online))
            }),
        }
    }

    pub fn verify(&self) -> anyhow::Result<String> {
        let api = self.node.api().context("VNT core stopped")?;
        let direct = api.is_direct(&self.peer.ip);
        ensure!(
            direct == matches!(self.route, Route::P2p | Route::Discover { .. }),
            "unexpected direct route: {direct}"
        );
        if self.route == Route::Server {
            ensure!(
                api.find_route(&self.peer.ip).is_none(),
                "unexpected peer route"
            );
            let server = api
                .server_node_list()
                .into_iter()
                .find(|s| s.connected)
                .context("VNT relay server disconnected")?;
            let traffic = api.traffic_info(&self.peer.ip);
            eprintln!(
                "VNT route direct=false target={} server={:?} version={:?} rtt_ms={:?} tx={} rx={}",
                self.peer.ip,
                server.server_addr.protocol_type,
                server.server_version,
                server.rtt,
                traffic.as_ref().map_or(0, |t| t.tx_bytes),
                traffic.as_ref().map_or(0, |t| t.rx_bytes)
            );
            return Ok(format!("{:?}", server.server_addr.protocol_type));
        }
        let via = if self.route == Route::Relay {
            key_for(RELAY)
        } else {
            self.peer.ip
        };
        let route = api
            .find_route(&via)
            .ok_or_else(|| anyhow!("missing route to {via}"))?;
        ensure!(route.is_direct(), "indirect next hop");
        if let Route::Discover { ipv6 } = self.route {
            ensure!(
                route.route_key().peer_addr().ip().to_canonical().is_ipv6() == ipv6,
                "unexpected peer address family: {}",
                route.route_key().peer_addr()
            );
        }
        let protocol = route.route_key().protocol();
        ensure!(
            (self.peer_protocol == "tcp" && protocol.is_tcp())
                || (self.peer_protocol == "udp" && protocol.is_udp()),
            "unexpected VNT peer protocol: {protocol:?}"
        );
        eprintln!(
            "VNT route direct={direct} target={} via={via} next={} protocol={protocol:?}",
            self.peer.ip,
            route.route_key().peer_addr()
        );
        Ok(self.peer_protocol.to_owned())
    }
    pub async fn stop(mut self) {
        self.peer.cancel.cancel();
        self.incoming.close();
        self.node.stop().await;
        if let Some(mut relay) = self.relay {
            relay.stop().await;
        }
    }
}

//! Opt-in two-machine lifecycle probe using a disposable VNT server/network.
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;
use vnt_core::{
    connection_id::ConnectionId,
    context::{config::Config, ApplicationRoute},
    log_manager::InstanceLog,
    network_info::RuntimeChangeManager,
};
use vnt_net::{
    datagram::OverlayDatagrams,
    overlay::{self, Peer},
    session::SessionChannel,
};
use vnt_proto::{control::ControlMessage as Msg, pb};

async fn next_application_message(channel: &mut SessionChannel) -> Msg {
    // Lane availability and keyframe requests may arrive between control messages.
    // Keep one deadline for the expected message, even during a stream of notices.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match channel.recv().await.unwrap().expect("session closed") {
                Msg::TransportState(state) => println!("DISCOVERY_LANE {state:?}"),
                Msg::RequestKeyframe => println!("DISCOVERY_KEYFRAME"),
                message => return message,
            }
        }
    })
    .await
    .expect("timed out waiting for an application message")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires two machines and disposable VNT_TEST_SERVER / VNT_DISCOVERY_NETWORK"]
async fn automatic_discovery_follows_live_streams_and_returns_to_idle() {
    let host = std::env::var("VNT_DISCOVERY_ROLE").unwrap() == "host";
    let (id, other) = if host { ("002", "001") } else { ("001", "002") };
    let peer = other.parse::<ConnectionId>().unwrap().transport_key();
    let mut manager = RuntimeChangeManager::new(
        Config {
            server_addr: vec![std::env::var("VNT_TEST_SERVER").unwrap().parse().unwrap()],
            network_code: std::env::var("VNT_DISCOVERY_NETWORK").unwrap(),
            device_id: format!("session-discovery-{id}"),
            connection_id: Some(id.parse().unwrap()),
            password: Some("disposable-session-discovery-key".into()),
            // Restrict this diagnostic to the IPv4 UDP path used by both machines.
            punch_model: vec![format!("{other},IPv4Udp").parse().unwrap()],
            ..Default::default()
        },
        None,
        Arc::new(InstanceLog::new("session-discovery")),
    )
    .await
    .unwrap();
    manager.wait_network_ready().await.unwrap();
    let api = manager.api().unwrap();
    let endpoint = api.application_endpoint().unwrap();
    assert!(!endpoint.peer_is_active(peer));
    let datagrams = Arc::new(OverlayDatagrams::with_routes(api.clone()));
    let cancel = CancellationToken::new();
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    overlay::listen(endpoint.clone(), datagrams.clone(), cancel.clone(), tx);
    let start: u64 = std::env::var("VNT_DISCOVERY_START_MS")
        .unwrap()
        .parse()
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    println!(
        "DISCOVERY_READY id={id} idle_ms={}",
        start.saturating_sub(now)
    );
    tokio::time::sleep(Duration::from_millis(start.saturating_sub(now))).await;
    assert!(
        !endpoint.peer_is_active(peer),
        "idle listener started peer discovery"
    );
    // Let the listener finish its idle check before the first inbound stream.
    if !host {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let began = tokio::time::Instant::now();
    let mut channel = if host {
        tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .0
    } else {
        let mut channel = overlay::connect(Peer {
            endpoint: endpoint.clone(),
            ip: peer,
            datagrams,
            cancel: cancel.clone(),
            dialing: Default::default(),
        })
        .await
        .unwrap();
        channel
            .send(&Msg::Hello(pb::Hello {
                system: vnt_proto::system::local() as i32,
                proto_ver: vnt_proto::PROTO_VER,
                transport: pb::Transport::Quic as i32,
                ..Default::default()
            }))
            .await
            .unwrap();
        channel
    };
    if host {
        assert!(matches!(
            next_application_message(&mut channel).await,
            Msg::Hello(_)
        ));
        channel
            .send(&Msg::Welcome(pb::Welcome {
                system: vnt_proto::system::local() as i32,
                session_id: 19,
                transport: pb::Transport::Quic as i32,
                ..Default::default()
            }))
            .await
            .unwrap();
    } else {
        assert!(matches!(
            next_application_message(&mut channel).await,
            Msg::Welcome(_)
        ));
    }
    let mut direct_ms = None;
    for sequence in 0..120 {
        if host {
            let msg = next_application_message(&mut channel).await;
            assert!(matches!(msg, Msg::Ping(p) if p.timestamp_ms == sequence));
            channel
                .send(&Msg::Pong(pb::Pong {
                    timestamp_ms: sequence,
                }))
                .await
                .unwrap();
        } else {
            channel
                .send(&Msg::Ping(pb::Ping {
                    timestamp_ms: sequence,
                }))
                .await
                .unwrap();
            assert!(matches!(
                next_application_message(&mut channel).await,
                Msg::Pong(p) if p.timestamp_ms == sequence
            ));
        }
        if let Some(path) = api.application_path(&peer) {
            if path.upload == Some(ApplicationRoute::P2p)
                && path.download == Some(ApplicationRoute::P2p)
            {
                direct_ms.get_or_insert(began.elapsed().as_millis());
            }
        }
        if !host {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    assert!(endpoint.peer_is_active(peer));
    let path = api.application_path(&peer).unwrap();
    println!("DISCOVERY_TRANSFER id={id} direct_ms={direct_ms:?} path={path:?}");
    println!(
        "DISCOVERY_NAT id={id} local={:?} peer={:?} route={:?}",
        api.nat_info(),
        api.peer_nat_info(&peer),
        api.find_route(&peer)
    );
    assert_eq!(path.upload, Some(ApplicationRoute::P2p));
    assert_eq!(path.download, Some(ApplicationRoute::P2p));
    assert!(direct_ms.is_some());
    drop(channel);
    tokio::time::timeout(Duration::from_secs(40), async {
        while endpoint.peer_is_active(peer) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("closed streams left peer discovery active");
    println!("DISCOVERY_IDLE id={id}");
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!endpoint.peer_is_active(peer));
    cancel.cancel();
    manager.stop().await;
    println!("DISCOVERY_STOPPED id={id}");
}

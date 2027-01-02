//! Exercise the actual UDP/FEC path and reliable framed NACK control channel.
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::{mpsc, RwLock};
use vnt_net::datagram::Datagram as UdpSocket;
use vnt_net::{
    repair::VideoRepair,
    tcp::ControlChannel,
    udp::{UdpFrameSender, UdpVideoReceiver},
};
use vnt_proto::{control::ControlMessage as Msg, pb, recovery, udp::FragHeader};

struct Task(tokio::task::JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn frame(id: u64, references: Vec<u64>) -> pb::VideoFrame {
    pb::VideoFrame {
        keyframe: id == 1,
        pts_ms: id as u32 * 16,
        data: vec![id as u8; if id == 1 { 120_000 } else { 9000 }],
        dependencies: Some(pb::VideoDependencies {
            region: false,
            refinement_continues: false,
            base_frame_id: 0,
            cursor_embedded: false,
            timing: None,
            epoch: 1,
            frame_id: id,
            references,
            independent: id == 1,
            unknown: false,
        }),
    }
}

async fn recover_over_relay(fec: bool, whole: bool, routed: bool, idle: bool) {
    let last_id = if idle { 2 } else { 3 };
    let server = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // Preserve the deliberate loss model: the RTX-funding keyframe is larger
    // than Winsock's default receive buffer, especially with FEC envelopes.
    relay.configure_recv_buffer(1024 * 1024).unwrap();
    let relay_addr = relay.local_addr().unwrap();
    let mut receiver = UdpVideoReceiver::bind(relay_addr).await.unwrap();
    receiver.set_session(7);
    // Exercise the upper end of the protocol's bounded recovery window so a
    // busy multi-test runner does not turn scheduler delay into network loss.
    receiver.set_rtt(Some(21));
    receiver.set_fec(fec);
    let client_addr =
        std::net::SocketAddr::from(([127, 0, 0, 1], receiver.local_addr().unwrap().port()));
    let peer = Arc::new(RwLock::new(Some(relay_addr)));
    let (repair, worker) = VideoRepair::start(server.clone(), peer);
    let (events, mut event_rx) = mpsc::channel(128);
    receiver.set_recovery_sender(events);
    let (a, b) = tokio::io::duplex(65536);
    let mut a = ControlChannel::new(a);
    let mut b = ControlChannel::new(b);
    let _control = Task(tokio::spawn(async move {
        while let Some(msg) = event_rx.recv().await {
            a.send_owned(msg).await.unwrap();
        }
    }));
    let idrs = Arc::new(AtomicUsize::new(0));
    let count = idrs.clone();
    let repairs = Arc::new(AtomicUsize::new(0));
    let received_repairs = repairs.clone();
    let repair_handler = repair.clone();
    let _requests = Task(tokio::spawn(async move {
        while let Some(msg) = b.recv().await.unwrap() {
            match msg {
                Msg::VideoNack(n) => {
                    received_repairs.fetch_add(1, Ordering::Relaxed);
                    repair_handler.request(n);
                }
                Msg::TransportFeedback(_) => {}
                Msg::RequestKeyframe | Msg::ScreenPacket(_) => {
                    count.fetch_add(1, Ordering::Relaxed);
                }
                other => panic!("unexpected control: {other:?}"),
            }
        }
    }));
    let mut relay = Task(tokio::spawn(async move {
        let mut buf = vec![0; 65536];
        let mut dropped_marker = false;
        loop {
            let (len, _) = relay.recv_from(&mut buf).await.unwrap();
            let packet = &buf[..len];
            let (_, media) = vnt_proto::transport::Header::decode(packet).unwrap();
            if let Some(marker) = recovery::FrameEnd::decode(media) {
                // Drop the first idle completion, then require the cached repeat.
                if marker.frame_id == 2 && idle && !dropped_marker {
                    dropped_marker = true;
                    continue;
                }
                relay.send_to(packet, client_addr).await.unwrap();
                relay.send_to(packet, client_addr).await.unwrap();
                continue;
            }
            let original = if media[10] & vnt_net::fec::FLAG != 0 {
                // Deliberately lose parity as well: FEC alone cannot recover
                // this burst, but the independent repair envelope still can.
                if media[33] >= media[34] {
                    continue;
                }
                &media[vnt_net::fec::HEADER + 2..]
            } else {
                media
            };
            let (h, _) = FragHeader::decode(original).unwrap();
            let repair = h.flags & recovery::FLAG_REPAIR != 0;
            if h.frame_seq == 0 && !repair && (whole || h.frag_idx == 1) {
                continue;
            }
            relay.send_to(packet, client_addr).await.unwrap();
            // Duplicated repairs must never duplicate decoder delivery.
            if repair {
                relay.send_to(packet, client_addr).await.unwrap();
            }
        }
    }));
    let receive = tokio::spawn(async move {
        for id in 1..=last_id {
            let (stream, generation, f) = receiver.recv_screen_frame().await.unwrap().unwrap();
            assert_eq!((stream, generation), if routed { (2, 3) } else { (0, 0) });
            assert_eq!(f.data, frame(id, vec![]).data);
        }
        assert_eq!(
            receiver
                .recovery_stats(if routed { 2 } else { 0 })
                .lost_frames,
            0
        );
        assert_eq!(
            receiver
                .recovery_stats(if routed { 2 } else { 0 })
                .recovered_frames,
            1,
            "fec={fec} whole={whole} routed={routed}"
        );
        receiver
    });
    let mut sender = UdpFrameSender::default();
    sender.set_repair(Some(repair));
    sender.set_fec(vnt_net::fec::Sender::negotiated(u32::from(fec), true));
    // The first keyframe funds the RTX <=10% cap for a lost inter frame.
    for id in 1..=last_id {
        let f = frame(id, if id == 1 { vec![] } else { vec![id - 1] });
        let sequence = (id as u16).wrapping_sub(2); // MAX -> 0 -> 1
        if routed {
            let Msg::ScreenPacket(packet) = vnt_proto::screen::wrap(2, 3, Msg::VideoFrame(f))
            else {
                unreachable!()
            };
            sender
                .send_screen_frame(&server, relay_addr, 7, sequence, &packet, 100_000)
                .await
                .unwrap();
        } else {
            sender
                .send_video_frame(&server, relay_addr, 7, sequence, &f, 100_000)
                .await
                .unwrap();
        }
    }
    let receiver = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(2), receive) => result.unwrap_or_else(|_| {
            panic!(
                "repair deadline fec={fec} whole={whole} routed={routed} idle={idle}, nack={}, idr={}",
                repairs.load(Ordering::Relaxed),
                idrs.load(Ordering::Relaxed)
            )
        }).unwrap(),
        result = &mut relay.0 => panic!("relay stopped fec={fec} whole={whole} routed={routed} idle={idle}: {result:?}"),
    };
    drop(worker);
    // Completion markers and duplicated repairs can still be in the relay.
    // Keep the destination bound until forwarding stops so Winsock cannot
    // turn a datagram sent after playback into a spurious connection reset.
    relay.0.abort();
    let result = (&mut relay.0).await;
    assert!(matches!(result, Err(error) if error.is_cancelled()));
    drop(receiver);
    assert!(repairs.load(Ordering::Relaxed) >= 1);
    assert_eq!(idrs.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn udp_loss_and_static_tail_recover_with_fec_and_screen_routes() {
    // Run all socket-backed variants in one test task. Running two independent
    // loss tests together floods the loopback relay with large keyframes and
    // makes host scheduling, rather than RTX behavior, decide the result.
    for idle in [false, true] {
        for fec in [false, true] {
            for whole in [false, true] {
                for routed in [false, true] {
                    recover_over_relay(fec, whole, routed, idle).await;
                }
            }
        }
    }
}

#[tokio::test]
async fn permanent_loss_only_requests_idr_when_a_later_frame_uses_the_missing_reference() {
    let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut receiver = UdpVideoReceiver::bind(server.local_addr().unwrap())
        .await
        .unwrap();
    receiver.set_session(7);
    receiver.set_rtt(Some(2));
    let client =
        std::net::SocketAddr::from(([127, 0, 0, 1], receiver.local_addr().unwrap().port()));
    let (tx, mut control) = mpsc::channel(128);
    receiver.set_recovery_sender(tx);
    let (safe_tx, safe_rx) = tokio::sync::oneshot::channel();
    let receive = tokio::spawn(async move {
        assert_eq!(receiver.recv_frame().await.unwrap().unwrap().frame_seq, 1);
        assert_eq!(receiver.recv_frame().await.unwrap().unwrap().frame_seq, 3);
        safe_tx.send(()).unwrap();
        assert_eq!(receiver.recv_frame().await.unwrap().unwrap().frame_seq, 5);
        assert_eq!(receiver.recovery_stats(0).lost_frames, 1);
        assert_eq!(receiver.recovery_stats(0).skipped_frames, 1);
        assert_eq!(receiver.recovery_stats(0).idr_requests, 1);
    });
    let mut sender = UdpFrameSender::default();
    // Frame two is wholly absent. Frame three still uses the intact first frame.
    sender
        .send_video_frame(&server, client, 7, 1, &frame(1, vec![]), 100_000)
        .await
        .unwrap();
    sender
        .send_video_frame(&server, client, 7, 3, &frame(3, vec![1]), 100_000)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), safe_rx)
        .await
        .unwrap()
        .unwrap();
    while let Ok(message) = control.try_recv() {
        assert!(matches!(
            message,
            Msg::VideoNack(_) | Msg::TransportFeedback(_)
        ));
    }
    // This complete frame uses frame two and must never reach the decoder.
    sender
        .send_video_frame(&server, client, 7, 4, &frame(4, vec![2]), 100_000)
        .await
        .unwrap();
    let request = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if matches!(control.recv().await.unwrap(), Msg::RequestKeyframe) {
                break;
            }
        }
    })
    .await;
    assert!(request.is_ok());
    let mut reset = frame(5, vec![]);
    reset.keyframe = true;
    reset.dependencies.as_mut().unwrap().independent = true;
    sender
        .send_video_frame(&server, client, 7, 5, &reset, 100_000)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), receive)
        .await
        .unwrap()
        .unwrap();
}

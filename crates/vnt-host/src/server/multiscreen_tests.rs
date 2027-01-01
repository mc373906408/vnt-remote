use super::*;
use crate::config::{AppConfig, CaptureTarget};
use std::collections::HashSet;

fn feedback_task(
    client: &vnt_net::session::SessionChannel,
    receiver: &mut vnt_net::udp::UdpVideoReceiver,
) -> tokio::task::JoinHandle<()> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    receiver.set_recovery_sender(tx);
    let mut writer = client.fork_writer().unwrap();
    tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if writer.send_owned(message).await.is_err() {
                break;
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires an accessible interactive Windows desktop; captures pixels in memory over loopback"]
async fn native_full_display_and_region_stream_concurrently() {
    let monitors = vnt_capture::list_monitors().unwrap();
    let monitor = monitors.first().expect("physical display");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let saved = AppConfig {
        password: "native-multiscreen-test".into(),
        hardware_encode: false,
        allow_control: false,
        audio: false,
        clipboard: false,
        monitor_index: monitor.index,
        screen_regions: vec![vnt_capture::ScreenRegion {
            id: "native-region".into(),
            name: "native region".into(),
            monitor_name: monitor.name.clone(),
            screen_width: monitor.width,
            screen_height: monitor.height,
            orientation: monitor.orientation,
            x: 0,
            y: 0,
            width: monitor.width.min(400) & !1,
            height: monitor.height.min(300) & !1,
        }],
        selected_targets: vec![
            CaptureTarget::Monitor {
                name: monitor.name.clone(),
            },
            CaptureTarget::Region {
                id: "native-region".into(),
            },
        ],
        ..Default::default()
    };
    crate::store::save_at(&path, &saved).unwrap();
    let host = start_portable(
        Arc::new(crate::NoopEventSink),
        ServerConfig {
            password: saved.password.clone(),
            port: 0,
            monitor_index: monitor.index,
            region: None,
            fps: 15,
            bitrate_kbps: 2000,
            hardware_encode: false,
            audio: false,
            view_only: true,
            synthetic: false,
            clipboard: crate::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {})),
        },
        path,
    )
    .await
    .unwrap();
    let (mut client, welcome, mut receiver) = connect(host.port, &saved.password, 16).await;
    let feedback = feedback_task(&client, &mut receiver);
    assert_eq!(welcome.screens.len(), 2);
    collect(&mut receiver, &[1, 2]).await;
    client
        .send(&ControlMessage::ScreenCommand(pb::ScreenCommand {
            virtual_display: None,
            action: 0,
            stream_id: 2,
            revision: 0,
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ControlMessage::ScreensState(state)) = client.recv().await.unwrap() {
                if state.active_stream_id == 2 {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    collect(&mut receiver, &[1, 2]).await;
    client
        .send(&ControlMessage::ScreenCommand(pb::ScreenCommand {
            virtual_display: None,
            action: 1,
            stream_id: 1,
            revision: 0,
        }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ControlMessage::ScreensState(state)) = client.recv().await.unwrap() {
                if state.screens.len() == 1 {
                    assert_eq!(state.active_stream_id, 2);
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    collect(&mut receiver, &[2]).await;
    host.stop().await;
    feedback.abort();
}

async fn connect(
    port: u16,
    password: &str,
    depth: u32,
) -> (
    vnt_net::session::SessionChannel,
    pb::Welcome,
    vnt_net::udp::UdpVideoReceiver,
) {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let (mut client, media) = vnt_net::quic::connect(address, password.to_owned())
        .await
        .unwrap();
    client
        .send(&ControlMessage::Hello(pb::Hello {
            system: vnt_proto::system::local() as i32,
            desktop_effects: Some(Default::default()),
            color_depth: depth,
            capabilities: vnt_proto::platform_capabilities(),
            video_capabilities: vnt_proto::VIDEO_CAP_ALL_SDR,
            fec_version: vnt_net::fec::VERSION,
            proto_ver: vnt_proto::PROTO_VER,
            transport: vnt_proto::Transport::Quic.to_proto() as i32,
            codecs: vec![pb::Codec::H264 as i32],
            fps: 15,
            bitrate_kbps: 2000,
            audio_enabled: true,
            ..Default::default()
        }))
        .await
        .unwrap();
    vnt_net::auth::respond(&mut client, password).await.unwrap();
    let welcome = match client.recv().await.unwrap().unwrap() {
        ControlMessage::Welcome(w) => w,
        other => panic!("{other:?}"),
    };
    assert_eq!(welcome.color_depth, depth);
    assert_eq!(welcome.fec_version, vnt_net::fec::VERSION);
    let expected_caps = vnt_proto::system::video_capabilities(
        vnt_proto::system::local() as i32,
        vnt_proto::VIDEO_CAP_ALL_SDR,
    );
    assert_eq!(welcome.video_capabilities, expected_caps);
    assert!(welcome
        .screens
        .iter()
        .all(|screen| screen.video_capabilities == expected_caps));
    let mut receiver = vnt_net::udp::UdpVideoReceiver::from_socket(media, address).unwrap();
    receiver.set_session(welcome.session_id);
    receiver.set_fec(true);
    (client, welcome, receiver)
}

async fn collect(receiver: &mut vnt_net::udp::UdpVideoReceiver, expected: &[u32]) {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut seen = HashSet::new();
        while !expected.iter().all(|id| seen.contains(id)) {
            let (id, _, _) = receiver.recv_screen_frame().await.unwrap().unwrap();
            seen.insert(id);
        }
    })
    .await
    .expect("all screens must transmit without selecting them");
}

async fn exercise(depth: u32) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let saved = AppConfig {
        password: "multiscreen-test".into(),
        hardware_encode: false,
        allow_control: false,
        audio: true,
        screen_regions: vec![vnt_capture::ScreenRegion {
            id: "r".into(),
            name: "区域".into(),
            monitor_name: "Synthetic".into(),
            screen_width: 1280,
            screen_height: 720,
            orientation: 0,
            x: 10,
            y: 10,
            width: 320,
            height: 240,
        }],
        selected_targets: vec![
            CaptureTarget::Monitor {
                name: "Synthetic".into(),
            },
            CaptureTarget::Region { id: "r".into() },
        ],
        ..Default::default()
    };
    crate::store::save_at(&path, &saved).unwrap();
    let mut portable = portable::Portable::new(path);
    Arc::get_mut(&mut portable).unwrap().probe = Some(Arc::new(|| true));
    let host = start_inner(
        Arc::new(crate::NoopEventSink),
        ServerConfig {
            password: saved.password.clone(),
            port: 0,
            monitor_index: 0,
            region: None,
            fps: 15,
            bitrate_kbps: 2000,
            hardware_encode: false,
            audio: true,
            view_only: true,
            synthetic: true,
            clipboard: crate::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {})),
        },
        Some(portable.clone()),
    )
    .await
    .unwrap();
    let (mut first, welcome, mut receiver) = connect(host.port, &saved.password, depth).await;
    assert_eq!(welcome.screens.len(), 2);
    assert_eq!(
        (welcome.screens[1].width, welcome.screens[1].height),
        (320, 240)
    );
    let (audio_tx, mut audio_rx) = tokio::sync::mpsc::channel(64);
    receiver.set_audio_sender(audio_tx);
    let feedback = feedback_task(&first, &mut receiver);
    let (second, _, mut other) = connect(host.port, &saved.password, 16).await;
    let other_feedback = feedback_task(&second, &mut other);
    // Both QUIC clients need recovery from the first datagram. Waiting for
    // one before draining the other can discard its initial reference frame.
    tokio::join!(
        collect(&mut receiver, &[1, 2]),
        collect(&mut other, &[1, 2])
    );
    let sample = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                Some(frame)=audio_rx.recv()=>break frame.timestamp_samples,
                result=receiver.recv_screen_frame()=>{result.unwrap();}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        portable.captures.lock().unwrap().len(),
        1,
        "overlapping targets share the raw capture"
    );
    first
        .send(&ControlMessage::ScreenCommand(pb::ScreenCommand {
            virtual_display: None,
            action: 1,
            stream_id: 1,
            revision: 0,
        }))
        .await
        .unwrap();
    let state = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(ControlMessage::ScreensState(state)) = first.recv().await.unwrap() {
                if state.screens.len() == 1 {
                    break state;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(state.active_stream_id, 2);
    assert_eq!(state.screens[0].stream_id, 2);
    collect(&mut other, &[1, 2]).await;
    first
        .send(&ControlMessage::ScreenCommand(pb::ScreenCommand {
            virtual_display: None,
            action: 1,
            stream_id: 2,
            revision: state.revision,
        }))
        .await
        .unwrap();
    first
        .send(&ControlMessage::Ping(pb::Ping { timestamp_ms: 987 }))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match first.recv().await.unwrap().unwrap() {
                ControlMessage::ScreensState(s) => assert_eq!(s.screens.len(), 1),
                ControlMessage::Pong(p) if p.timestamp_ms == 987 => break,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    portable.capture_available.store(false, Ordering::Release);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            tokio::select! {
                Some(frame)=audio_rx.recv()=>if frame.timestamp_samples >= sample+9600 {break},
                result=receiver.recv_screen_frame()=>{result.unwrap();}
            }
        }
    })
    .await
    .expect("closing the control owner's video must preserve audio");
    portable.capture_available.store(true, Ordering::Release);
    {
        // Packets already in flight before the close acknowledgment can arrive;
        // drain them before proving that no new packets for stream one are sent.
        let until = tokio::time::Instant::now() + Duration::from_millis(300);
        while tokio::time::Instant::now() < until {
            let _ =
                tokio::time::timeout(Duration::from_millis(50), receiver.recv_screen_frame()).await;
        }
        for _ in 0..3 {
            let (id, _, _) =
                tokio::time::timeout(Duration::from_secs(3), receiver.recv_screen_frame())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            assert_eq!(id, 2);
        }
    }
    host.stop().await;
    feedback.abort();
    other_feedback.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_throttle_quic_preserves_other_screens_and_sessions_and_restores() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.json");
    let saved = AppConfig {
        password: "background-throttle-test".into(),
        hardware_encode: false,
        allow_control: false,
        audio: false,
        selected_targets: vec![
            CaptureTarget::Monitor {
                name: "Synthetic".into(),
            },
            CaptureTarget::Region {
                id: "background-region".into(),
            },
        ],
        screen_regions: vec![vnt_capture::ScreenRegion {
            id: "background-region".into(),
            name: "region".into(),
            monitor_name: "Synthetic".into(),
            screen_width: 1280,
            screen_height: 720,
            orientation: 0,
            x: 0,
            y: 0,
            width: 320,
            height: 240,
        }],
        ..Default::default()
    };
    crate::store::save_at(&path, &saved).unwrap();
    let mut portable = portable::Portable::new(path);
    Arc::get_mut(&mut portable).unwrap().probe = Some(Arc::new(|| true));
    let host = start_inner(
        Arc::new(crate::NoopEventSink),
        ServerConfig {
            password: saved.password.clone(),
            port: 0,
            monitor_index: 0,
            region: None,
            fps: 15,
            bitrate_kbps: 2000,
            hardware_encode: false,
            audio: false,
            view_only: true,
            synthetic: true,
            clipboard: crate::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {})),
        },
        Some(portable),
    )
    .await
    .unwrap();
    let (first, _, mut receiver) = connect(host.port, &saved.password, 16).await;
    let feedback = feedback_task(&first, &mut receiver);
    let udp_task = tokio::spawn(async move { while receiver.recv_screen_frame().await.is_ok() {} });
    let (second, _, _) = connect(host.port, &saved.password, 16).await;
    let (mut read, mut write) = first.into_split();
    let (mut other_read, mut other_write) = second.into_split();
    let (stats_tx, mut stats_rx) = tokio::sync::mpsc::unbounded_channel();
    let first_task = tokio::spawn(async move {
        while let Ok(Some(msg)) = read.recv().await {
            match msg {
                ControlMessage::ScreenPacket(p) => {
                    if let Some(ControlMessage::StatsReport(s)) = vnt_proto::screen::unwrap(&p) {
                        let _ = stats_tx.send((p.stream_id, p.generation, s));
                    }
                }
                ControlMessage::SessionEnd(e) => panic!("{}", e.reason),
                _ => {}
            }
        }
    });
    let (other_stats_tx, mut other_stats_rx) = tokio::sync::mpsc::unbounded_channel();
    let second_task = tokio::spawn(async move {
        while let Ok(Some(message)) = other_read.recv().await {
            if let ControlMessage::ScreenPacket(p) = message {
                if let Some(ControlMessage::StatsReport(s)) = vnt_proto::screen::unwrap(&p) {
                    let _ = other_stats_tx.send((p.stream_id, s));
                }
            }
        }
    });
    // Wait for current generation after initial configuration.
    let (_, generation, initial) = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = stats_rx.recv().await.unwrap();
            if value.0 == 2 {
                break value;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(initial.applied_fps, 15);
    // Stale generations must not reach the encoder.
    write
        .send(&vnt_proto::screen::wrap(
            2,
            generation.wrapping_add(10),
            ControlMessage::ScreenThrottle(pb::ScreenThrottle { background: true }),
        ))
        .await
        .unwrap();
    let unchanged = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let value = stats_rx.recv().await.unwrap();
            if value.0 == 2 {
                break value;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(unchanged.2.applied_fps, 15);
    write
        .send(&vnt_proto::screen::wrap(
            2,
            unchanged.1,
            ControlMessage::ScreenThrottle(pb::ScreenThrottle { background: true }),
        ))
        .await
        .unwrap();
    let background_generation = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (id, generation, s) = stats_rx.recv().await.unwrap();
            if id == 1 {
                assert_eq!(s.applied_fps, 15);
            }
            if id == 2 && s.applied_fps == 5 {
                assert!(s.applied_bitrate_kbps <= 666);
                if s.fps <= 7 {
                    break generation;
                }
            }
        }
    })
    .await
    .expect("background must reduce actual sent FPS and encoder budget");
    let other = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (id, s) = other_stats_rx.recv().await.unwrap();
            if id == 2 {
                break s;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(other.applied_fps, 15);
    assert_eq!(other.applied_bitrate_kbps, 2000);
    write
        .send(&vnt_proto::screen::wrap(
            2,
            background_generation,
            ControlMessage::ScreenThrottle(pb::ScreenThrottle { background: false }),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (id, _, s) = stats_rx.recv().await.unwrap();
            if id == 2 && s.applied_fps == 15 {
                // Feedback can change the target before the encoder applies it.
                assert!((100..=2000).contains(&s.target_bitrate_kbps));
                assert!((100..=2000).contains(&s.applied_bitrate_kbps));
                break;
            }
        }
    })
    .await
    .expect("visible stream must restore without waiting for network adaptation");
    write
        .send(&ControlMessage::SessionEnd(pb::SessionEnd {
            reason: "done".into(),
        }))
        .await
        .unwrap();
    let _ = other_write
        .send(&ControlMessage::SessionEnd(pb::SessionEnd {
            reason: "done".into(),
        }))
        .await;
    host.stop().await;
    first_task.abort();
    second_task.abort();
    udp_task.abort();
    feedback.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_streams_all_screens_and_audio_16_bit() {
    exercise(16).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_streams_all_screens_and_audio_15_bit() {
    exercise(15).await;
}

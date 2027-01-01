//! QUIC media tests use synthetic capture and never record or play local sound.
#[path = "support/quic_peer.rs"]
mod quic_peer;
use std::{sync::Arc, time::Duration};
use vnt_client::bridge::BridgeMsg;
use vnt_net::udp::UdpVideoReceiver;
use vnt_proto::{control::ControlMessage, pb, Transport};
use vnt_remote_lib::{server, NoopEventSink};

#[derive(Default)]
struct AudioEvents(std::sync::Mutex<Vec<(String, serde_json::Value)>>);
impl vnt_remote_lib::EventSink for AudioEvents {
    fn emit_json(&self, event: &str, payload: String) {
        self.0
            .lock()
            .unwrap()
            .push((event.into(), serde_json::from_str(&payload).unwrap()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capture_device_failure_keeps_the_controller_video_and_control_alive() {
    let (address, listener) = quic_peer::listen("pw").await;
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (accepted, _listener_task) = quic_peer::accept(listener).await;
        let mut channel = accepted.channel;
        let Some(ControlMessage::Hello(hello)) = channel.recv().await.unwrap() else {
            panic!("expected Hello")
        };
        let (nonce, proof) = vnt_net::auth::challenge(&mut channel).await.unwrap();
        assert!(vnt_proto::auth::verify("pw", &nonce, &proof));
        assert!(hello.audio_enabled);
        channel
            .send(&ControlMessage::Welcome(pb::Welcome {
                system: vnt_proto::system::local() as i32,
                color_depth: 24,
                screens: vec![pb::ScreenInfo {
                    stream_id: 1,
                    generation: 1,
                    name: "Screen".into(),
                    width: 64,
                    height: 48,
                    fps: 30,
                    codec: pb::Codec::H264 as i32,
                    available: true,
                    ..Default::default()
                }],
                host_edition: pb::HostEdition::Portable as i32,
                proto_ver: vnt_proto::PROTO_VER,
                session_id: 42,
                transport: pb::Transport::Quic as i32,
                fec_version: vnt_net::fec::VERSION,
                bind_token: vec![7; 16],
                codec: pb::Codec::H264 as i32,
                width: 64,
                height: 48,
                fps: 30,
                audio_enabled: true,
                view_only: true,
                ..Default::default()
            }))
            .await
            .unwrap();
        // Exercise the native controller inbox with 10ms Opus silence, then
        // simulate a failed capture device without closing the desktop stream.
        channel
            .send(&ControlMessage::AudioState(pb::AudioState {
                generation: 1,
                available: true,
                reason: String::new(),
            }))
            .await
            .unwrap();
        let fec = vnt_net::fec::Sender::negotiated(vnt_net::fec::VERSION, true);
        for sequence in 0..6 {
            let frame = pb::AudioFrame {
                generation: 1,
                sequence,
                timestamp_samples: sequence as u64 * 480,
                data: vec![0xf0, 0xff, 0xfe],
            };
            vnt_net::udp::send_audio(&accepted.media, accepted.peer, 42, &frame, fec.as_ref())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        channel
            .send(&ControlMessage::AudioState(pb::AudioState {
                generation: 1,
                available: false,
                reason: "模拟采集设备不可用".into(),
            }))
            .await
            .unwrap();
        let (mut reader, mut writer) = channel.into_split();
        let mut interval = tokio::time::interval(Duration::from_millis(33));
        let mut seq = 0u16;
        let mut video = vnt_net::udp::UdpFrameSender::default();
        video.set_fec(fec);
        let mut ping_seen = false;
        loop {
            tokio::select! {
                // The audio notification and heartbeat run on different tasks.
                // Keep serving the stream until we have answered a real Ping.
                _ = &mut stop_rx, if ping_seen => break,
                _=interval.tick()=>{
                    seq += 1;
                    let message = ControlMessage::VideoFrame(pb::VideoFrame {
                        dependencies: Some(pb::VideoDependencies {
                            epoch: 1, frame_id: seq.into(), independent: true, ..Default::default()
                        }),
                        keyframe: true, pts_ms: u32::from(seq) * 33, data: vec![0, 0, 0, 1, 0x65],
                    });
                    let ControlMessage::ScreenPacket(packet) = vnt_proto::screen::wrap(1, 1, message) else {
                        unreachable!()
                    };
                    video.send_screen_frame(&accepted.media, accepted.peer, 42, seq, &packet, 8000).await.unwrap();
                }
                message = reader.recv() => {
                    if let ControlMessage::Ping(ping) = message.unwrap().expect("controller disconnected") {
                        writer.send(&ControlMessage::Pong(pb::Pong { timestamp_ms: ping.timestamp_ms })).await.unwrap();
                        ping_seen = true;
                    }
                }
            }
        }
        writer
            .send(&ControlMessage::SessionEnd(pb::SessionEnd {
                reason: "audio test finished".into(),
            }))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while reader.recv().await.unwrap().is_some() {}
        })
        .await
        .expect("controller tasks did not stop on SessionEnd");
    });
    let events = Arc::new(AudioEvents::default());
    let (client, info) = vnt_remote_lib::client::connect_split(
        events.clone(),
        vnt_remote_lib::client::ConnectParams {
            virtual_display: None,
            keymap: Default::default(),
            view_only: false,
            chroma_sampling: "420".into(),
            hdr: false,
            hevc_hdr: false,
            hevc_hdr444: false,
            hevc444: false,
            mouse_mode: "absolute".into(),
            clipboard_enabled: true,
            server_config_id: None,
            server_node_id: None,
            server_network_code: None,
            encoder_mode: Default::default(),
            hardware_codecs: Vec::new(),
            color_depth: 24,
            show_wallpaper: true,
            drag_full_windows: false,
            resolution_mode: "none".into(),
            target_width: 0,
            target_height: 0,
            audio_device_id: None,
            host: address.ip().to_string(),
            port: address.port(),
            password: "pw".into(),
            codecs: vec!["h264".into()],
            fps: 30,
            bitrate_kbps: 8000,
            audio_enabled: true,
        },
        vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {})),
    )
    .await
    .unwrap();
    assert!(info.audio_enabled && info.view_only);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    tokio::time::timeout_at(deadline, async {
        loop {
            let observed = {
                let events = events.0.lock().unwrap();
                assert!(!events.iter().any(|(event, _)| event == "client://closed"));
                events.iter().any(|(event, payload)| {
                    event == "client://audio" && payload["reason"] == "模拟采集设备不可用"
                })
            };
            if observed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("capture failure was not reported independently of desktop status");
    // Subscribe after the failure so an earlier frame cannot satisfy the check.
    let mut media = client.bridge.sender.subscribe();
    tokio::time::timeout_at(deadline, async {
        while !matches!(
            media.recv().await.unwrap(),
            BridgeMsg::Video { stream_id: 1, .. }
        ) {}
    })
    .await
    .expect("audio failure blocked video");
    stop_tx.send(()).unwrap();
    tokio::time::timeout_at(deadline, server)
        .await
        .expect("audio failure blocked reliable control messages")
        .unwrap();
    client.disconnect();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audio_switch_matrix_over_quic_in_view_only_mode() {
    for server_audio in [false, true] {
        let server = server::start(
            Arc::new(NoopEventSink),
            server::ServerConfig {
                password: "audio-test".into(),
                port: 0,
                monitor_index: 0,
                region: None,
                fps: 30,
                bitrate_kbps: 8000,
                hardware_encode: false,
                audio: server_audio,
                view_only: true,
                synthetic: true,
                clipboard: vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(
                    |_, _| {},
                )),
            },
        )
        .await
        .unwrap();
        for requested in [false, true] {
            let expected = server_audio && requested;
            let address = format!("127.0.0.1:{}", server.port).parse().unwrap();
            let (mut control, media) = vnt_net::quic::connect(address, "audio-test".into())
                .await
                .unwrap();
            control
                .send(&ControlMessage::Hello(pb::Hello {
                    virtual_display: None,
                    view_only: false,
                    chroma_sampling: 1,
                    hdr: false,
                    hevc_hdr: false,
                    hevc_hdr444: false,
                    hevc444: false,
                    mouse_mode: 0,
                    system: vnt_proto::system::local() as i32,
                    encoder_mode: Default::default(),
                    hardware_codecs: Vec::new(),
                    color_depth: 24,
                    desktop_effects: Some(Default::default()),
                    capabilities: vnt_proto::platform_capabilities(),
                    fec_version: vnt_net::fec::VERSION,
                    resolution_mode: 0,
                    target_width: 0,
                    target_height: 0,
                    proto_ver: vnt_proto::PROTO_VER,
                    transport: Transport::Quic.to_proto() as i32,
                    codecs: vec![pb::Codec::H264 as i32],
                    client: None,
                    fps: 30,
                    bitrate_kbps: 8000,
                    audio_enabled: requested,
                    video_capabilities: vnt_proto::VIDEO_CAP_ALL_SDR,
                }))
                .await
                .unwrap();
            vnt_net::auth::respond(&mut control, "audio-test")
                .await
                .unwrap();
            let Some(ControlMessage::Welcome(welcome)) = control.recv().await.unwrap() else {
                panic!("expected Welcome")
            };
            assert!(welcome.view_only);
            assert_eq!(welcome.audio_enabled, expected);
            let (audio_tx, mut audio_rx) = tokio::sync::mpsc::channel(16);
            assert_eq!(welcome.transport, pb::Transport::Quic as i32);
            assert_eq!(welcome.fec_version, vnt_net::fec::VERSION);
            let mut udp = UdpVideoReceiver::from_socket(media, address).unwrap();
            udp.set_session(welcome.session_id);
            udp.set_fec(true);
            udp.set_audio_sender(audio_tx);
            control
                .send(&ControlMessage::Ping(pb::Ping { timestamp_ms: 42 }))
                .await
                .unwrap();
            let mut audio_count = 0;
            let (mut state_ready, mut video_seen, mut pong_seen) = (false, false, false);
            // Per-screen workers initialize capture/encoding after the
            // handshake; allow the same startup budget with audio off.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
            loop {
                tokio::select! {
                    _=tokio::time::sleep_until(deadline)=>break,
                    message=control.recv()=>match message.unwrap().expect("desktop connection ended") {
                        ControlMessage::AudioFrame(_) | ControlMessage::VideoFrame(_) => panic!("media on control stream"),
                        ControlMessage::AudioState(state) => {
                            assert!(expected);
                            state_ready |= state.available;
                        }
                        ControlMessage::Pong(p)=>{assert_eq!(p.timestamp_ms,42);pong_seen=true;}
                        _=>{}
                    },
                    video=udp.recv_frame()=>{
                        video_seen|=video.unwrap().is_some();
                    }
                    Some(frame)=audio_rx.recv()=>{
                        assert!(expected);
                        assert!(vnt_proto::audio::valid_frame(&frame));audio_count+=1;
                    }
                }
                if expected && audio_count >= 5 && state_ready && video_seen && pong_seen {
                    break;
                }
            }
            assert!(
                video_seen && pong_seen,
                "audio must not block desktop video or control: QUIC, server_audio={server_audio}, requested={requested}, video={video_seen}, pong={pong_seen}"
            );
            if expected {
                assert!(state_ready && audio_count >= 5, "no Opus stream over QUIC");
            } else {
                assert_eq!(audio_count, 0);
                assert!(!state_ready);
            }
            control
                .send(&ControlMessage::SessionEnd(pb::SessionEnd {
                    reason: "audio case complete".into(),
                }))
                .await
                .unwrap();
            drop(control);
            drop(udp);
            tokio::time::timeout(Duration::from_secs(2), async {
                while !server.active_sessions().is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
        server.stop().await;
    }
}

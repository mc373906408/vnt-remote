use vnt_net::tcp::ControlChannel;
use vnt_proto::{control::ControlMessage, pb};

// Windows keeps the real named-pipe boundary. Other platforms exercise the same
// framed AgentHost session and recovery assertions over a bounded duplex stream.
#[tokio::test]
async fn persistent_media_pipe_recovers_epochs_without_rehandshake() {
    use pb::agent_message::Payload;
    use std::{sync::Arc, time::Duration};
    let d = vnt_capture::DesktopCapture::new(0, Some("Default".into()));
    let cfg = crate::server::ServerConfig {
        password: "persistent-test".into(),
        port: 0,
        monitor_index: 0,
        region: None,
        fps: 30,
        bitrate_kbps: 2000,
        hardware_encode: false,
        audio: false,
        view_only: true,
        clipboard: crate::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {})),
        synthetic: true,
    };
    let host = crate::server::AgentHost::with_desktop(cfg, d.clone());
    #[cfg(windows)]
    let (a, b) = {
        let name = format!(
            r"\\.\pipe\VntRemote.Test.Persistent.{}",
            crate::windows::native::random().unwrap()
        );
        let a =
            crate::windows::native::pipe(&name, "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;BU)", true)
                .unwrap();
        let b = crate::windows::native::connect(&name).await.unwrap();
        a.connect().await.unwrap();
        assert_eq!(
            crate::windows::native::server_pid(&b).unwrap(),
            std::process::id()
        );
        (a, b)
    };
    #[cfg(not(windows))]
    let (a, b) = tokio::io::duplex(64 * 1024);
    let task = tokio::spawn(async move { host.serve(a).await });
    let mut pipe = ControlChannel::new(b);
    pipe.send(&ControlMessage::Hello(pb::Hello {
        system: vnt_proto::system::local() as i32,
        desktop_effects: Some(Default::default()),
        color_depth: 16,
        capabilities: vnt_proto::platform_capabilities(),
        proto_ver: vnt_proto::PROTO_VER,
        codecs: vec![pb::Codec::H264 as i32],
        fps: 30,
        bitrate_kbps: 2000,
        transport: vnt_proto::Transport::Tcp.to_proto() as i32,
        ..Default::default()
    }))
    .await
    .unwrap();
    vnt_net::auth::respond(&mut pipe, "persistent-test")
        .await
        .unwrap();
    assert!(matches!(
        pipe.recv().await.unwrap(),
        Some(ControlMessage::Welcome(w)) if w.color_depth == 16
    ));
    let mut last_pts = 0;
    for name in ["Default", "Winlogon", "Default", "Winlogon", "Default"] {
        d.set_desktop(Some(name.into()));
        let expected = d.snapshot().generation;
        tokio::time::timeout(Duration::from_secs(8), async {
            let mut announced = 0;
            let mut configured = None;
            loop {
                let message = pipe
                    .recv()
                    .await
                    .unwrap()
                    .expect("pipe must survive switch");
                assert!(!matches!(
                    message,
                    ControlMessage::Welcome(_) | ControlMessage::SessionEnd(_)
                ));
                if let ControlMessage::Agent(message) = message {
                    if message.generation < expected || message.generation < announced {
                        continue;
                    }
                    match message.payload.unwrap() {
                        Payload::Desktop(_) => {
                            // A queued status describes its publication epoch,
                            // even if lazy capture startup has since advanced it.
                            if message.generation != announced {
                                announced = message.generation;
                                configured = None;
                            }
                        }
                        Payload::Config(_) => {
                            assert_eq!(message.generation, announced);
                            configured = Some(message.generation);
                        }
                        Payload::Video(frame) => {
                            assert_eq!(message.generation, announced);
                            assert_eq!(configured, Some(message.generation));
                            assert_eq!(message.generation, d.snapshot().generation);
                            assert!(frame.keyframe);
                            assert!(frame.pts_ms >= last_pts);
                            last_pts = frame.pts_ms;
                            break;
                        }
                        _ => {}
                    }
                }
            }
        })
        .await
        .unwrap();
        d.set_desktop(None);
        pipe.send(&ControlMessage::Ping(pb::Ping { timestamp_ms: 123 }))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2),async{while !matches!(pipe.recv().await.unwrap(),Some(ControlMessage::Pong(p)) if p.timestamp_ms==123){}}).await.unwrap();
    }
    drop(pipe);
    tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

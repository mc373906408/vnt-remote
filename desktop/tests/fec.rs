//! Full synthetic capture -> encoder -> lossy QUIC path -> FEC -> controller.
#[path = "support/lossy_link.rs"]
mod lossy_link;
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use vnt_remote_lib::{client, server, EventSink, NoopEventSink};

#[derive(Default)]
struct Events(Mutex<Vec<serde_json::Value>>);
impl EventSink for Events {
    fn emit_json(&self, event: &str, payload: String) {
        if event == "client://fec" || event == "client://stats" {
            let mut value: serde_json::Value = serde_json::from_str(&payload).unwrap();
            value["event"] = event.into();
            self.0.lock().unwrap().push(value);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn negotiated_fec_repairs_quic_video_and_preserves_raw_loss() {
    let clipboard = vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
    let server = server::start(
        Arc::new(NoopEventSink),
        server::ServerConfig {
            audio: false,
            password: "fec-test".into(),
            port: 0,
            monitor_index: 0,
            region: None,
            fps: 30,
            bitrate_kbps: 4000,
            hardware_encode: true,
            clipboard: clipboard.clone(),
            synthetic: true,
            view_only: false,
        },
    )
    .await
    .unwrap();
    let backend: SocketAddr = format!("127.0.0.1:{}", server.port).parse().unwrap();
    let link = lossy_link::LossyLink::start(backend, |index, len, _| {
        len >= 900 && index.is_multiple_of(23)
    })
    .await;
    let events = Arc::new(Events::default());
    let (connection, info) = client::connect_split(
        events.clone(),
        client::ConnectParams {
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
            audio_enabled: false,
            host: "127.0.0.1".into(),
            port: link.address.port(),
            password: "fec-test".into(),
            codecs: vec!["h264".into()],
            fps: 30,
            bitrate_kbps: 4000,
        },
        clipboard.clone(),
    )
    .await
    .unwrap();
    assert_eq!(info.transport, vnt_proto::Transport::Quic);
    assert!(info.fec_enabled);
    link.set_loss(true);
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let good = events.0.lock().unwrap().iter().any(|s| {
                s["event"] == "client://fec"
                    && s["recovered"].as_u64().is_some_and(|n| n > 0)
                    && s["rawLossPermille"].as_u64().is_some_and(|n| n > 0)
            });
            if good {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no FEC repair observed: {:?}", events.0.lock().unwrap()));
    assert!(link.dropped() > 0);
    connection.disconnect();
    server.stop().await;
}

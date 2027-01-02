#![cfg(windows)]

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::UdpSocket, time::Instant};
use vnt_remote_lib::{
    bridge::{BridgeMsg, MediaSink},
    client, server, EventSink, NoopEventSink,
};

#[derive(Default)]
struct Stats(Mutex<Vec<(u128, u32, bool, usize)>>);
impl EventSink for Stats {
    fn emit_json(&self, event: &str, text: String) {
        if matches!(event, "client://stats" | "client://traffic") {
            println!("{} {}", event, text);
        }
    }
}
impl MediaSink for Stats {
    fn send(&self, message: BridgeMsg) {
        if let BridgeMsg::Video {
            pts_ms,
            keyframe,
            data,
            ..
        } = message
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            self.0
                .lock()
                .unwrap()
                .push((now, pts_ms, keyframe, data.len()));
        }
    }
}
async fn queue(
    socket: Arc<UdpSocket>,
) -> tokio::sync::mpsc::Sender<(Instant, SocketAddr, Vec<u8>)> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Instant, SocketAddr, Vec<u8>)>(65536);
    tokio::spawn(async move {
        while let Some((due, to, data)) = rx.recv().await {
            if due > Instant::now() {
                tokio::time::sleep_until(due).await;
            }
            socket.send_to(&data, to).await.unwrap();
        }
    });
    tx
}
#[tokio::test(flavor = "multi_thread", worker_threads = 5)]
#[ignore = "requires a Windows HEVC encoder; run explicitly for startup diagnostics"]
async fn initial_session_probe() {
    let kbps = std::env::var("PROBE_KBPS")
        .unwrap_or_else(|_| "30000".into())
        .parse()
        .unwrap();
    let seconds = std::env::var("PROBE_SECS")
        .unwrap_or_else(|_| "42".into())
        .parse::<u64>()
        .unwrap();
    let clipboard = vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
    let server = server::start(
        Arc::new(NoopEventSink),
        server::ServerConfig {
            audio: false,
            password: "measurement".into(),
            port: 0,
            monitor_index: 0,
            region: None,
            fps: 60,
            bitrate_kbps: kbps,
            hardware_encode: true,
            clipboard: clipboard.clone(),
            synthetic: true,
            view_only: true,
        },
    )
    .await
    .unwrap();
    let backend = SocketAddr::from(([127, 0, 0, 1], server.port));
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    socket2::SockRef::from(&*socket)
        .set_recv_buffer_size(16 * 1024 * 1024)
        .unwrap();
    let port = socket.local_addr().unwrap().port();
    let up = queue(socket.clone()).await;
    let down = queue(socket.clone()).await;
    let t = Instant::now();
    let relay = tokio::spawn(async move {
        let mut peer = None;
        let mut bytes = vec![0u8; 65536];
        loop {
            let (n, from) = socket.recv_from(&mut bytes).await.unwrap();
            let now = Instant::now();
            let ms = t.elapsed().as_millis();
            let phase = ms % 3900;
            if from == backend {
                let Some(to) = peer else {
                    continue;
                };
                let jitter = if (1150..=2450).contains(&phase) {
                    82
                } else {
                    0
                };
                down.send((
                    now + Duration::from_millis(31 + jitter),
                    to,
                    bytes[..n].to_vec(),
                ))
                .await
                .unwrap();
            } else {
                peer = Some(from);
                up.send((
                    now + Duration::from_millis(31),
                    backend,
                    bytes[..n].to_vec(),
                ))
                .await
                .unwrap();
            }
        }
    });
    let stats = Arc::new(Stats::default());
    let (client, info) = client::connect_with_media(
        stats.clone(),
        client::ConnectParams {
            virtual_display: None,
            keymap: Default::default(),
            view_only: true,
            chroma_sampling: "420".into(),
            hdr: false,
            hevc_hdr: false,
            hevc_hdr444: false,
            hevc444: false,
            mouse_mode: "absolute".into(),
            clipboard_enabled: false,
            server_config_id: None,
            server_node_id: None,
            server_network_code: None,
            encoder_mode: Default::default(),
            hardware_codecs: vec!["hevc".into()],
            color_depth: 24,
            show_wallpaper: true,
            drag_full_windows: false,
            resolution_mode: "none".into(),
            target_width: 0,
            target_height: 0,
            audio_device_id: None,
            audio_enabled: false,
            host: "127.0.0.1".into(),
            port,
            password: "measurement".into(),
            codecs: vec!["hevc".into()],
            fps: 60,
            bitrate_kbps: kbps,
        },
        clipboard,
        None,
        Some(stats.clone()),
    )
    .await
    .unwrap();
    println!(
        "START {:?} {:?} {}x{} at {}",
        info.codec, info.encoder_name, info.width, info.height, info.fps
    );
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    println!(
        "FRAMES {}",
        serde_json::to_string(&*stats.0.lock().unwrap()).unwrap()
    );
    client.disconnect();
    server.stop().await;
    relay.abort();
}

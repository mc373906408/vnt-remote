//! Verify adaptation and recovery on a live QUIC connection under packet loss.
#[path = "support/lossy_link.rs"]
mod lossy_link;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use vnt_remote_lib::{client, server, EventSink, NoopEventSink};

#[derive(Default)]
struct Stats(Mutex<Vec<serde_json::Value>>);

impl EventSink for Stats {
    fn emit_json(&self, event: &str, payload: String) {
        if event == "client://stats" {
            self.0
                .lock()
                .unwrap()
                .push(serde_json::from_str(&payload).unwrap());
        }
    }
}

async fn wait_stats(
    stats: &Stats,
    predicate: impl Fn(&serde_json::Value) -> bool,
    timeout: Duration,
) -> serde_json::Value {
    tokio::time::timeout(timeout, async {
        loop {
            let sample = stats.0.lock().unwrap().last().cloned();
            if let Some(sample) = sample.filter(|sample| predicate(sample)) {
                return sample;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "quality did not converge: {:?}",
            stats.0.lock().unwrap().last()
        )
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quic_loss_reduces_bitrate_and_fps_and_recovers_without_reconnecting() {
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_ansi(false)
        .try_init();
    let clipboard = vnt_remote_lib::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
    let server = server::start(
        Arc::new(NoopEventSink),
        server::ServerConfig {
            audio: false,
            password: "adaptive-test".into(),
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
    // Interrupt the whole downlink beyond the repair deadline. Isolated
    // erasures can be fully repaired once the adaptive FEC ratio rises.
    let link =
        lossy_link::LossyLink::start(backend, |_, _, elapsed| elapsed.as_millis() % 400 < 140)
            .await;
    let stats = Arc::new(Stats::default());
    let (client, info) = client::connect_split(
        stats.clone(),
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
            password: "adaptive-test".into(),
            codecs: vec!["h264".into()],
            fps: 30,
            bitrate_kbps: 4000,
        },
        clipboard,
    )
    .await
    .unwrap();
    assert_eq!(info.fps, 30);
    let full_rate = vnt_net::transport::reserved_video_kbps(4000);
    wait_stats(
        &stats,
        |s| {
            s["serverFps"].as_u64().is_some_and(|fps| fps > 0)
                && s["appliedFps"] == 30
                && s["appliedBitrateKbps"] == full_rate
        },
        Duration::from_secs(10),
    )
    .await;

    link.set_loss(true);
    let reduced = wait_stats(
        &stats,
        |s| s["appliedFps"].as_u64().is_some_and(|fps| fps < 30),
        Duration::from_secs(12),
    )
    .await;
    let during_loss = reduced["appliedBitrateKbps"].as_u64().unwrap();
    assert!(during_loss < u64::from(full_rate));
    assert!(
        !stats.0.lock().unwrap().iter().any(|s| s["appliedFps"] == 30
            && s["appliedBitrateKbps"]
                .as_u64()
                .is_some_and(|rate| rate < u64::from(full_rate)))
    );

    assert!(link.dropped() > 0);
    link.set_loss(false);
    // Healthy feedback lets more full-quality pictures fit in the budget.
    let recovered = wait_stats(
        &stats,
        |s| {
            s["lossPermille"] == 0
                && s["appliedBitrateKbps"]
                    .as_u64()
                    .is_some_and(|kbps| kbps > during_loss)
        },
        Duration::from_secs(25),
    )
    .await;
    let recovery_bitrate = recovered["appliedBitrateKbps"].as_u64().unwrap();
    assert!(
        recovery_bitrate <= 4000,
        "recovery must respect the requested bitrate limit"
    );
    wait_stats(
        &stats,
        |s| s["appliedFps"] == 30 && s["appliedBitrateKbps"] == full_rate,
        Duration::from_secs(180),
    )
    .await;
    assert_eq!(server.active_sessions().len(), 1);
    client.disconnect();
    server.stop().await;
}

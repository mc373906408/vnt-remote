//! Synthetic LAN fixture. Pass --audio for the Opus test tone and
//! --clipboard-echo to republish uploaded text without the system clipboard. All capture,
//! input and clipboard operations stay inside the fixture.
//! VNT_TEST_RESOLUTION selects 1920x1080, 2560x1440 or 3840x2160 (default 1280x720).
use std::{sync::Arc, time::Duration};
#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .init();
    let echo = std::env::args_os()
        .skip(1)
        .any(|arg| arg == "--clipboard-echo");
    let (echo_tx, mut echo_rx) = tokio::sync::mpsc::channel(16);
    let clipboard = vnt_host::clipboard::ClipboardService::with_text_paster(
        Arc::new(move |content, _| {
            if echo {
                let _ = echo_tx.try_send(content);
            }
        }),
        Arc::new(|text, valid| {
            if !valid() {
                return Err("synthetic cancelled".into());
            }
            if text == "reject-paste" {
                Err("synthetic paste failure".into())
            } else {
                Ok(())
            }
        }),
    );
    if echo {
        let clipboard = clipboard.clone();
        tokio::spawn(async move {
            while let Some(content) = echo_rx.recv().await {
                clipboard.on_local_change(content);
            }
        });
    }
    let server = vnt_host::server::start(
        Arc::new(vnt_host::NoopEventSink),
        vnt_host::server::ServerConfig {
            port: 39875,
            password: "android-test".into(),
            monitor_index: 0,
            region: None,
            fps: 60,
            bitrate_kbps: 8000,
            hardware_encode: true,
            audio: std::env::args_os().skip(1).any(|arg| arg == "--audio"),
            view_only: false,
            clipboard,
            synthetic: true,
        },
    )
    .await
    .expect("synthetic server");
    println!(
        "Synthetic Android fixture listening on port {}; password android-test",
        server.port
    );
    tokio::time::sleep(Duration::from_secs(600)).await;
    server.stop().await;
}

//! Opt-in diagnostics for the installed Windows service. No input, clipboard or audio.
#![cfg(any(windows, target_os = "macos"))]

use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio_tungstenite::tungstenite::Message;
use vnt_remote_lib::{client, NoopEventSink};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires VNT_SERVICE_DIAGNOSTICS=1 and local service configuration access"]
async fn compare_installed_service_transports() {
    assert_eq!(std::env::var("VNT_SERVICE_DIAGNOSTICS").as_deref(), Ok("1"));
    let (port, password) = match std::env::var("VNT_DIAGNOSTIC_PORT") {
        Ok(port) => (
            port.parse::<u16>().unwrap(),
            std::env::var("VNT_DIAGNOSTIC_PASSWORD").unwrap(),
        ),
        Err(_) => {
            #[cfg(windows)]
            {
                let config = vnt_host::windows::store::load().unwrap();
                (config.port, config.password)
            }
            #[cfg(not(windows))]
            panic!("set VNT_DIAGNOSTIC_PORT and VNT_DIAGNOSTIC_PASSWORD for a disposable Windows broker");
        }
    };
    let host = std::env::var("VNT_DIAGNOSTIC_HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let seconds = std::env::var("VNT_DIAGNOSTIC_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(35)
        .clamp(5, 120);
    for transport in ["tcp", "hybrid"] {
        let params = serde_json::from_value(serde_json::json!({
            "host":host, "port":port, "password":password,
            "transport":transport, "codecs":["hevc"], "hardwareCodecs":["hevc"],
            "fps":60, "bitrateKbps":30000, "clipboardEnabled":false,
            "audioEnabled":false, "audioDeviceId":null, "colorDepth":24,
            "showWallpaper":true, "dragFullWindows":true, "fecEnabled":false,
            "resolutionMode":"none", "targetWidth":0, "targetHeight":0,
            "chromaSampling":"420", "hdr":false
        }))
        .unwrap();
        let clipboard = vnt_host::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
        let (peer, info) =
            client::connect_prepared(Arc::new(NoopEventSink), params, clipboard, None)
                .await
                .unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{}/?t={}",
            info.ws_port, info.token
        ))
        .await
        .unwrap();
        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_secs(seconds);
        let mut frames = 0;
        let mut keys = 0;
        let mut last_frame = started;
        let mut max_gap = Duration::ZERO;
        let warmup = started + Duration::from_secs(3);
        let mut steady_frames = 0;
        let mut generations = std::collections::HashSet::new();
        let mut pauses = 0;
        loop {
            let message = tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                message = ws.next() => message.expect("bridge ended").expect("bridge failed"),
            };
            match message {
                Message::Binary(bytes) => {
                    frames += 1;
                    keys += u64::from(bytes[8] != 0);
                    let now = tokio::time::Instant::now();
                    if now >= warmup {
                        steady_frames += 1;
                    }
                    max_gap = max_gap.max(now - last_frame);
                    last_frame = now;
                }
                Message::Text(text) => {
                    let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if tokio::time::Instant::now() >= warmup {
                        if value["type"] == "streamInfo" {
                            if let Some(generation) = value["generation"].as_u64() {
                                generations.insert(generation);
                            }
                        }
                        if value["type"] == "desktopState" && value["ready"] == false {
                            pauses += 1;
                        }
                    }
                    if matches!(
                        value["type"].as_str(),
                        Some(
                            "screensState"
                                | "streamInfo"
                                | "desktopState"
                                | "screenStats"
                                | "videoReset"
                        )
                    ) {
                        if let Some(object) = value.as_object_mut() {
                            object.remove("decoderConfig");
                            object.remove("streams");
                        }
                        eprintln!(
                            "STREAM {transport} {:.3}s {value}",
                            started.elapsed().as_secs_f64()
                        );
                    }
                }
                Message::Close(_) => panic!("video bridge closed"),
                _ => {}
            }
        }
        max_gap = max_gap.max(tokio::time::Instant::now() - last_frame);
        peer.disconnect();
        drop(ws);
        eprintln!(
            "RESULT {transport}: frames={frames} keys={keys} fps={:.2} max_gap_ms={} steady_fps={:.2} later_configs={} pauses={pauses}",
            frames as f64 / seconds as f64,
            max_gap.as_millis(),
            steady_frames as f64 / (seconds - 3) as f64,
            generations.len()
        );
        assert!(frames > 0);
        if std::env::var("VNT_DIAGNOSTIC_STABLE").as_deref() == Ok("1") {
            assert!(
                generations.is_empty(),
                "unexpected stream reconfiguration after warmup"
            );
            assert_eq!(pauses, 0, "unexpected capture pause after warmup");
        }
    }
}

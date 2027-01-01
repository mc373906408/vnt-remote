//! Opt-in diagnostics. Only the disposable pointer test sends mouse movements.
#![cfg(any(windows, target_os = "macos"))]

#[cfg(windows)]
#[path = "support/live_format.rs"]
mod live_format;
#[cfg(windows)]
#[path = "../../crates/vnt-net/tests/support/live_overlay.rs"]
mod live_overlay;

use futures_util::StreamExt;
use std::{sync::Arc, time::Duration};
use tokio_tungstenite::tungstenite::Message;
use vnt_remote_lib::{client, NoopEventSink};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires VNT_SERVICE_DIAGNOSTICS=1 and local service configuration access"]
async fn installed_service_quic_stream() {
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
    {
        let transport = "QUIC";
        let params = serde_json::from_value(serde_json::json!({
            "host":host, "port":port, "password":password,
            "codecs":["hevc"], "hardwareCodecs":["hevc"],
            "fps":60, "bitrateKbps":30000, "clipboardEnabled":false,
            "audioEnabled":false, "audioDeviceId":null, "colorDepth":24,
            "showWallpaper":true, "dragFullWindows":true,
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

/// Run the native receive worker and painter against a flip-model swap chain.
/// Count distinct successful Presents. Pipeline telemetry ends at draw submission.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a disposable windows_stream_probe and a D3D11 adapter"]
async fn native_quic_region_delivery() {
    use vnt_client::bridge::{BridgeMsg, MediaSink};
    use vnt_remote_lib::video::VideoSession;
    use vnt_render::gpu::{Gpu, Viewport, WindowPainter, WindowTarget};
    use windows::{
        core::{w, Interface},
        Win32::{
            Foundation::{HWND, S_OK},
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_HARDWARE,
                Direct3D11::*,
                Dxgi::{Common::*, *},
            },
            UI::WindowsAndMessaging::*,
        },
    };
    struct Window(HWND);
    impl Drop for Window {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    struct Meter {
        video: Arc<VideoSession>,
        requested_format: i32,
        format: std::sync::Mutex<live_format::LiveFormat>,
        startup: Option<std::sync::Mutex<Vec<BridgeMsg>>>,
        routes: std::sync::Mutex<[u64; 6]>,
        payload_bytes: std::sync::atomic::AtomicU64,
        rtt: std::sync::Mutex<Vec<u64>>,
        moves: std::sync::atomic::AtomicU64,
        dual: std::sync::atomic::AtomicU64,
    }
    impl MediaSink for Meter {
        fn send(&self, message: BridgeMsg) {
            self.format
                .lock()
                .unwrap()
                .observe(&message, self.requested_format);
            if let BridgeMsg::Video { data, trace, .. } = &message {
                if let Some(startup) = &self.startup {
                    let mut frames = startup.lock().unwrap();
                    // A page change followed by scrolling exceeds the first 32
                    // pictures. Keep a bounded, decodable prefix through settle.
                    if frames.len() < 256
                        && self
                            .payload_bytes
                            .load(std::sync::atomic::Ordering::Relaxed)
                            + data.len() as u64
                            <= 32 * 1024 * 1024
                        && trace.region_base.is_none()
                    {
                        frames.push(message.clone());
                    }
                }
                self.payload_bytes
                    .fetch_add(data.len() as u64, std::sync::atomic::Ordering::Relaxed);
                let route = if trace.region_base.is_some() {
                    if data.starts_with(b"UHR3") {
                        self.dual.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    if data.get(12..14).is_some_and(|m| m != [0, 0]) {
                        self.moves
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    usize::from(*data.get(16).expect("truncated region header"))
                } else {
                    0
                };
                self.routes.lock().unwrap()[route] += 1;
            }
            self.video.send(message);
        }
    }
    impl vnt_proto::EventSink for Meter {
        fn emit_json(&self, event: &str, text: String) {
            if event == "client://stats" {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let Some(ms) = value["rttMs"].as_u64() {
                        self.rtt.lock().unwrap().push(ms);
                    }
                }
            }
        }
    }
    assert_eq!(std::env::var("VNT_SERVICE_DIAGNOSTICS").as_deref(), Ok("1"));
    // Include the client's per-stream NACK, repair and IDR counters alongside
    // the frame trace. Missing pictures leave no successful Present record.
    struct DiagnosticWriter {
        slow: bool,
    }
    impl std::io::Write for DiagnosticWriter {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            if self.slow && String::from_utf8_lossy(data).contains("QUIC 全局重组诊断") {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            std::io::stderr().write_all(data)?;
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::io::stderr().flush()
        }
    }
    let slow = std::env::var("VNT_DIAGNOSTIC_SLOW_LOG").as_deref() == Ok("1");
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(move || DiagnosticWriter { slow })
        .try_init();
    let host = std::env::var("VNT_DIAGNOSTIC_HOST").unwrap();
    let port = std::env::var("VNT_DIAGNOSTIC_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let password = std::env::var("VNT_DIAGNOSTIC_PASSWORD").unwrap();
    let requested_codec = std::env::var("VNT_DIAGNOSTIC_CODEC").unwrap_or_else(|_| "auto".into());
    let codecs = match requested_codec.as_str() {
        "auto" => vec!["av1", "hevc", "h264"],
        codec => vec![codec],
    };
    let requested_fps =
        std::env::var("VNT_DIAGNOSTIC_FPS").map_or(60, |value| value.parse::<u32>().unwrap());
    assert!((1..=144).contains(&requested_fps));
    let requested_bitrate =
        std::env::var("VNT_DIAGNOSTIC_KBPS").map_or(30_000, |value| value.parse::<u32>().unwrap());
    assert!(vnt_proto::validation::valid_target_bitrate(
        requested_bitrate
    ));
    let display_position = |name| std::env::var(name).map_or(24, |v| v.parse::<i32>().unwrap());
    let chroma = std::env::var("VNT_DIAGNOSTIC_CHROMA").unwrap_or_else(|_| "420".to_owned());
    assert!(matches!(chroma.as_str(), "420" | "444"));
    let hdr = std::env::var("VNT_DIAGNOSTIC_HDR").as_deref() == Ok("1");
    let requested_format = i32::from(chroma == "444") + 2 * i32::from(hdr);
    let seconds = std::env::var("VNT_DIAGNOSTIC_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(15)
        .clamp(5, 120);
    let mut params = serde_json::from_value(serde_json::json!({
        "host":host,"port":port,"password":password,"codecs":codecs,"hardwareCodecs":codecs,
        "fps":requested_fps,"bitrateKbps":requested_bitrate,"clipboardEnabled":false,"audioEnabled":false,
        "colorDepth":24,"showWallpaper":true,"dragFullWindows":true,"mouseMode":"absolute",
        "resolutionMode":"none","targetWidth":0,"targetHeight":0,"chromaSampling":chroma,"hdr":hdr
    }))
    .unwrap();
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .unwrap();
    }
    let device = device.unwrap();
    let gpu = unsafe { Gpu::from_d3d11(device.as_raw()) }.unwrap();
    vnt_remote_lib::video::negotiate_on(&mut params, gpu.clone())
        .await
        .unwrap();
    let decode_formats = serde_json::json!({
        "hevc444": params.hevc444, "hevcHdr": params.hevc_hdr, "hevcHdr444": params.hevc_hdr444
    });
    let mut painter = WindowPainter::new(gpu.clone()).unwrap();
    let resets = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let errors = resets.clone();
    let video = VideoSession::new_on(
        gpu.clone(),
        params.hardware_codecs.clone(),
        Arc::new(move |event| {
            if matches!(
                event["type"].as_str(),
                Some("regionCanvasReset" | "rendererError" | "videoFormatDowngrade")
            ) {
                errors.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                eprintln!("{event}");
            }
        }),
    )
    .unwrap();
    let mut changes = video.renderer.observe_window_frames();
    let pointer = std::env::var("VNT_DIAGNOSTIC_POINTER").as_deref() == Ok("1");
    let meter = Arc::new(Meter {
        video: video.clone(),
        requested_format,
        format: Default::default(),
        startup: (pointer || std::env::var("VNT_DIAGNOSTIC_STARTUP").as_deref() == Ok("1"))
            .then(Default::default),
        routes: Default::default(),
        payload_bytes: Default::default(),
        rtt: Default::default(),
        moves: Default::default(),
        dual: Default::default(),
    });
    let clipboard = vnt_host::clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}));
    let overlay = live_overlay::Topology::start(Some(&host), port)
        .await
        .unwrap();
    let acceptance = std::env::var("VNT_DIAGNOSTIC_ACCEPT").unwrap_or_default();
    let wan = acceptance == "wan1080p";
    if wan {
        assert!(seconds >= 63, "WAN requires 60 seconds after warmup");
        assert!(
            matches!(
                overlay.as_ref().map(|link| link.route),
                Some(live_overlay::Route::Discover { .. } | live_overlay::Route::Server)
            ),
            "WAN requires UDP discovery or a VNT server relay"
        );
    }
    let prepared = if let Some(link) = &overlay {
        let connection = vnt_net::overlay::prepare(link.peer.clone()).await.unwrap();
        params.host = connection.peer.ip().to_string();
        Some(connection)
    } else {
        None
    };
    let connect_us = vnt_proto::transport::now_us();
    let (peer, info) = client::connect_with_media(
        meter.clone(),
        params,
        clipboard,
        prepared,
        Some(meter.clone()),
    )
    .await
    .unwrap();
    video.set_control(peer.control_tx.clone());
    let codec = &info.codec;
    let regions = info.screens[0]["videoCapabilities"].as_u64().unwrap() as u32
        & vnt_proto::VIDEO_CAP_REGIONS
        != 0;
    eprintln!(
        "SESSION requested={requested_codec} codec={codec} host={} regions={regions} fps={} requested_fps={requested_fps} transport={:?} encoder={} budget_kbps={}",
        info.remote_system, info.fps, info.transport, info.encoder_name, info.bitrate_kbps
    );
    let stream = info.screens[0]["streamId"].as_u64().unwrap() as u32;
    let (width, height) = (info.width, info.height);
    let window = unsafe {
        Window(
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("VNT QUIC live validation"),
                WS_OVERLAPPEDWINDOW,
                display_position("VNT_DIAGNOSTIC_X"),
                display_position("VNT_DIAGNOSTIC_Y"),
                1280,
                720,
                None,
                None,
                None,
                None,
            )
            .unwrap(),
        )
    };
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width,
        Height: height,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        // Match GPUI's opaque HWND flip chain, including its back-buffer count.
        BufferCount: 3,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
        ..Default::default()
    };
    let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory1().unwrap() };
    let chain = unsafe {
        factory
            .CreateSwapChainForHwnd(&device, window.0, &desc, None, None)
            .unwrap()
    };
    let texture: ID3D11Texture2D = unsafe { chain.GetBuffer(0).unwrap() };
    let mut target = None;
    unsafe {
        device
            .CreateRenderTargetView(&texture, None, Some(&mut target))
            .unwrap();
        let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
    }
    let target = target.unwrap();
    let viewport = Viewport {
        x: 0,
        y: 0,
        width,
        height,
        window_width: width,
        window_height: height,
        visible: true,
    };
    let start = tokio::time::Instant::now();
    let mut previous = None;
    let mut submitted = 0;
    let mut first_scaled_size = None;
    let mut scaled_frames = 0;
    let mut captures = std::collections::HashSet::new();
    let mut capture_to_present = Vec::new();
    let mut payload_start = None;
    let mut payload_end = 0;
    let mut intervals = Vec::new();
    let mut largest_gap = Duration::ZERO;
    let mut first_present_us = None;
    let record_display =
        pointer || std::env::var("VNT_DIAGNOSTIC_DISPLAY_STATS").as_deref() == Ok("1");
    let mut display_samples = Vec::new();
    let mut moves = Vec::new();
    let mut next_move = start + Duration::from_millis(300);
    if pointer {
        assert!(
            !info.view_only && !regions,
            "requires the interactive pointer probe"
        );
        assert_eq!((width, height), (1920, 1080));
        assert!(std::env::var_os("VNT_DIAGNOSTIC_OUTPUT_DIR").is_some());
    }
    let warmup = start + Duration::from_secs(3);
    let end = start + Duration::from_secs(seconds);
    let mut unique_frames_by_second = vec![0u32; (end - warmup).as_secs() as usize];
    let mut last_present = warmup;
    let mut route_samples = 0u64;
    let mut last_route_second = None;
    let mut route_error = None;
    while let Ok(Ok(())) = tokio::time::timeout_at(end, changes.changed()).await {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(window.0), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let Some(frame) = video.renderer.window_frame(stream) else {
            continue;
        };
        let stamp: [u64; 4] = frame.stamp[..4].try_into().unwrap();
        if frame.is_held() || previous == Some(stamp) {
            continue;
        }
        previous = Some(stamp);
        unsafe {
            frame
                .paint(
                    &mut painter,
                    WindowTarget {
                        render_target: target.as_raw(),
                    },
                    viewport,
                )
                .unwrap();
        }
        assert_eq!(
            unsafe { chain.Present(0, DXGI_PRESENT(0)) },
            S_OK,
            "Present failed or occluded"
        );
        let now = tokio::time::Instant::now();
        let returned_us = vnt_proto::transport::now_us();
        first_present_us.get_or_insert(returned_us);
        // A Present can finish after the deadline. Keep it in the trace for
        // flip correlation, but only bin submissions in [warmup, end).
        let steady_second = (warmup..end)
            .contains(&now)
            .then(|| (now - warmup).as_secs());
        if record_display {
            // Statistics refer to an earlier flip. Preserve both IDs and both
            // refresh counts so offline analysis can reject ambiguous samples.
            let present_id = unsafe { chain.GetLastPresentCount() }.ok();
            let mut flip = DXGI_FRAME_STATISTICS::default();
            let stats = unsafe { chain.GetFrameStatistics(&mut flip) }
                .ok()
                .map(|_| {
                    serde_json::json!({
                        "id": flip.PresentCount, "refresh": flip.PresentRefreshCount,
                        "syncRefresh": flip.SyncRefreshCount,
                        "syncUs": vnt_proto::transport::qpc_us(flip.SyncQPCTime)
                    })
                });
            display_samples.push(serde_json::json!({
                "id": present_id, "captureUs": frame.capture_start_us(), "stamp": stamp,
                "returnUs": returned_us, "flip": stats, "steadySecond": steady_second
            }));
        }
        if now >= end {
            break;
        }
        // Check one delivered frame per second. Missing a whole second of
        // delivery must not be hidden by a successful route check at shutdown.
        if wan && now >= warmup {
            let second = (now - warmup).as_secs();
            if last_route_second != Some(second) {
                last_route_second = Some(second);
                let link = overlay.as_ref().unwrap();
                let media = vnt_net::datagram::Datagram::overlay(link.peer.datagrams.clone());
                if let Err(error) = link.verify() {
                    route_error.get_or_insert_with(|| error.to_string());
                } else if media.is_lan((link.peer.ip, port).into()) {
                    route_error.get_or_insert_with(|| "LAN peer during WAN measurement".to_owned());
                } else {
                    route_samples += 1;
                }
            }
        }
        if frame.size() != (width, height) {
            first_scaled_size.get_or_insert(frame.size());
            scaled_frames += 1;
        }
        if pointer && moves.len() < 12 && now >= next_move {
            // Each move has a distinct column in the compressed prefix, even
            // if the compositor skipped a flip.
            let column = (moves.len() * 5) % 12;
            let x = (400 + column * 64) as f32 / (width - 1) as f32;
            let sent_us = vnt_proto::transport::now_us();
            client::send_screen_input_events(
                &peer.control_tx,
                vec![client::InputArg::MouseMove { x, y: 0.4 }],
                &peer.screens,
                None,
            )
            .await
            .unwrap();
            moves.push(serde_json::json!({"sentUs":sent_us, "x":x, "y":0.4}));
            next_move = now + Duration::from_millis(200);
        }
        if let Some(second) = steady_second {
            // Measure encoded payload between successful Presents. Exclude
            // startup traffic and the partial interval before the first one.
            payload_end = meter
                .payload_bytes
                .load(std::sync::atomic::Ordering::Relaxed);
            payload_start.get_or_insert((now, payload_end));
            if frame
                .capture_start_us()
                .is_some_and(|t| t != 0 && captures.insert(t))
            {
                unique_frames_by_second[second as usize] += 1;
                if let Some(age) = frame.capture_age_us(returned_us) {
                    capture_to_present.push(age);
                }
            }
            intervals.push(now.duration_since(last_present));
            largest_gap = largest_gap.max(now - last_present);
            last_present = now;
            submitted += 1;
        }
    }
    // Use the exact half-open measurement window. The timeout can wake late.
    assert!(tokio::time::Instant::now() >= end, "stream ended early");
    let tail_gap = end.saturating_duration_since(last_present);
    largest_gap = largest_gap.max(tail_gap);
    let long_gap = Duration::from_millis(50);
    let long_gaps =
        intervals.iter().filter(|gap| **gap > long_gap).count() + usize::from(tail_gap > long_gap);
    let duration = (end - warmup).as_secs_f64();
    if let Some((first, bytes)) = payload_start {
        let elapsed = last_present.duration_since(first).as_secs_f64();
        if elapsed > 0.0 {
            let received = payload_end - bytes;
            eprintln!(
                "PAYLOAD bytes={received} seconds={elapsed:.3} mbps={:.3}",
                received as f64 * 8.0 / elapsed / 1e6
            );
        }
    }
    let fps = submitted as f64 / duration;
    let capture_fps = captures.len() as f64 / duration;
    capture_to_present.sort_unstable();
    let latency_ms = |percent: usize| {
        let rank = (capture_to_present.len() * percent).div_ceil(100);
        capture_to_present
            .get(rank.saturating_sub(1))
            .map_or(f64::NAN, |micros| *micros as f64 / 1000.0)
    };
    eprintln!(
        "CAPTURE_TO_PRESENT samples={} p50_ms={:.3} p95_ms={:.3} p99_ms={:.3}",
        capture_to_present.len(),
        latency_ms(50),
        latency_ms(95),
        latency_ms(99)
    );
    intervals.sort_unstable();
    let gap_ms = |percent: usize| {
        intervals
            .get(intervals.len() * percent / 100)
            .map_or(0.0, |gap| gap.as_secs_f64() * 1000.0)
    };
    eprintln!("CAPTURES requested={requested_fps} seconds={duration:.3} distinct={} fps={capture_fps:.3} gap_p95_ms={:.2} gap_p99_ms={:.2}",
        captures.len(), gap_ms(95), gap_ms(99));
    gpu.wait().unwrap();
    let stats = video.renderer.window_stats(stream).unwrap();
    eprintln!(
        "DECODER name={} frames={} superseded={} queued={} reason={}",
        stats.decoder_name, stats.frames, stats.dropped_decoded, stats.queue_size, stats.reason
    );
    let rtt = meter.rtt.lock().unwrap().iter().copied().max();
    // Validate the same snapshot we report. A failed assertion must not
    // poison the format lock while the receiver is still shutting down.
    let format = meter.format.lock().unwrap().clone();
    // Keep the measurements even when the route changed during the run.
    let verified_protocol = overlay
        .as_ref()
        .map(live_overlay::Topology::verify)
        .transpose();
    if let Some(directory) = std::env::var_os("VNT_DIAGNOSTIC_OUTPUT_DIR") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        if record_display {
            std::fs::write(
                directory.join("display.json"),
                serde_json::to_vec(&display_samples).unwrap(),
            )
            .unwrap();
        }
        if pointer {
            std::fs::write(
                directory.join("moves.json"),
                serde_json::to_vec(&moves).unwrap(),
            )
            .unwrap();
        }
        // Retain shared compressed bytes during startup. Decode them offline so
        // a readback cannot delay the first Present or select a later picture.
        if let Some(startup) = &meter.startup {
            use std::io::Write;
            assert!(!regions, "startup samples require a full-frame stream");
            let mut file = std::fs::File::create(directory.join("startup.bin")).unwrap();
            let mut samples = Vec::new();
            for message in startup.lock().unwrap().iter() {
                if let BridgeMsg::Video {
                    stream_id,
                    generation,
                    pts_ms,
                    keyframe,
                    trace,
                    data,
                } = message
                {
                    if *stream_id != stream {
                        continue;
                    }
                    file.write_all(data).unwrap();
                    samples.push(serde_json::json!({
                        "generation":generation, "pts":pts_ms, "key":keyframe, "bytes":data.len(),
                        "epoch":trace.epoch, "frameId":trace.frame_id,
                        "captureUs":trace.host.as_ref().map(|timing| timing.capture_start_us),
                        "firstReceivedUs":trace.first_received_us, "assembledUs":trace.assembled_us
                    }));
                }
            }
            std::fs::write(
                directory.join("startup.json"),
                serde_json::to_vec_pretty(&samples).unwrap(),
            )
            .unwrap();
        }
        let mut result = serde_json::json!({
            "host": host, "codec": codec, "width": width, "height": height,
            "acceptanceProfile": acceptance,
            "scaledFrames": scaled_frames, "firstScaledSize": first_scaled_size,
            "requestedFormat": requested_format, "videoFormat": info.video_format,
            "runtimeFormat": format,
            "formatReason": info.video_format_reason, "decodeFormats": decode_formats,
            "swapChainBuffers": desc.BufferCount,
            "slowDiagnosticLog": slow,
            "requestedFps": requested_fps, "requestedBitrateKbps": requested_bitrate,
            "negotiatedBitrateKbps": info.bitrate_kbps, "encoder": info.encoder_name,
            "hardwareEncode": info.hardware, "decoder": stats.decoder_name,
            "hardwareDecode": stats.hardware_decode, "seconds": duration,
            "uniqueFrames": captures.len(), "uniqueFps": capture_fps,
            "uniqueFramesBySecond": unique_frames_by_second,
            "presentedFrames": submitted, "presentedFps": fps, "maxRttMs": rtt,
            "connectUs": connect_us, "firstPresentUs": first_present_us,
            "largestGapMs": largest_gap.as_secs_f64() * 1000.0, "gapsOver50Ms": long_gaps,
            "sessionDecodedFrames": stats.frames, "sessionSubmittedFrames": stats.displayed,
            "sessionSupersededFrames": stats.dropped_decoded,
            "captureToPresentSamples": capture_to_present.len(),
            "captureToPresentP50Ms": latency_ms(50),
            "captureToPresentP95Ms": latency_ms(95),
            "captureToPresentP99Ms": latency_ms(99),
            "pipeline": stats.pipeline,
            "rendererErrors": resets.load(std::sync::atomic::Ordering::Relaxed)
        });
        if wan {
            result["verifiedRouteSeconds"] = route_samples.into();
            result["routeError"] = serde_json::json!(route_error);
        }
        result["route"] = match overlay.as_ref().map(|link| link.route) {
            None => "quic",
            Some(live_overlay::Route::Relay) => "relay",
            Some(live_overlay::Route::P2p) => "p2p",
            Some(live_overlay::Route::Server) => "server",
            Some(live_overlay::Route::Discover { ipv6: true }) => "discover",
            Some(live_overlay::Route::Discover { ipv6: false }) => "discover4",
        }
        .into();
        if let (Some(link), Ok(Some(protocol))) = (&overlay, &verified_protocol) {
            let field = if link.route == live_overlay::Route::Server {
                "vntServerProtocol"
            } else {
                "vntPeerProtocol"
            };
            result[field] = protocol.as_str().into();
        }
        result["transport"] = format!("{:?}", info.transport).into();
        result["requestedCodec"] = requested_codec.into();
        std::fs::write(
            directory.join("result.json"),
            serde_json::to_vec_pretty(&result).unwrap(),
        )
        .unwrap();
        // A missing first picture still needs a result with zero submissions.
        if submitted > 0 {
            let preview = video
                .renderer
                .preview_rgba8(stream, 1920, 1080)
                .unwrap()
                .expect("missing decoded frame for screenshot");
            let file = std::fs::File::create(directory.join("frame.png")).unwrap();
            let mut encoder = png::Encoder::new(file, preview.width, preview.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&preview.rgba8).unwrap();
        }
    }
    eprintln!("PRESENT count={submitted} max_gap_ms={:.1} max_rtt_ms={rtt:?} frames_with_moves={} dual={}",
        largest_gap.as_secs_f64()*1000.0,meter.moves.load(std::sync::atomic::Ordering::Relaxed),meter.dual.load(std::sync::atomic::Ordering::Relaxed));
    eprintln!("RESULT {codec} {width}x{height} hw_encode={} hw_decode={} steady_fps={:.2} routes={:?} metrics={}",
        info.hardware,stats.hardware_decode,fps,*meter.routes.lock().unwrap(),serde_json::to_string(&stats.pipeline).unwrap());
    peer.disconnect();
    if let Some(link) = overlay {
        link.stop().await;
        verified_protocol.unwrap();
        assert_eq!(info.transport, vnt_proto::Transport::Vnt);
    } else {
        assert_eq!(info.transport, vnt_proto::Transport::Quic);
    }
    assert!(submitted > 0);
    if pointer {
        assert_eq!(moves.len(), 12, "incomplete pointer sequence");
    }
    // Preserve the evidence for a failed run, including mid-stream downscales.
    assert_eq!(first_scaled_size, None, "unexpected output scaling");
    assert_eq!(resets.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(
        info.video_format, requested_format,
        "requested pixel format unavailable: {}",
        info.video_format_reason
    );
    assert!(
        format.verified(requested_format),
        "runtime format: {format:?}"
    );
    // These totals share the decoder generation, including warmup. The
    // steady-state Present count above has a different measurement window.
    assert!(stats.displayed + stats.dropped_decoded <= stats.frames);
    assert_eq!(
        stats
            .pipeline
            .drops
            .get("supersededDecoded")
            .copied()
            .unwrap_or(0),
        stats.dropped_decoded
    );
    if !matches!(acceptance.as_str(), "" | "0") {
        let latency = &stats.pipeline.stages["captureToSubmit"];
        let resolution = match acceptance.as_str() {
            "1" | "4k" => (3840, 2160),
            "1080p" | "wan1080p" => (1920, 1080),
            _ => panic!("unknown acceptance profile {acceptance}"),
        };
        assert_eq!((width, height), resolution);
        assert!(info.hardware && stats.hardware_decode);
        if wan {
            assert!(rtt.is_some(), "missing WAN RTT");
            assert_eq!(route_error, None);
            assert_eq!(route_samples, seconds - 3, "incomplete WAN route coverage");
        } else {
            assert!(
                rtt.is_some_and(|ms| ms <= 5),
                "missing RTT or RTT above 5 ms"
            );
        }
        let routes = *meter.routes.lock().unwrap();
        if regions {
            assert!(routes[2..].iter().sum::<u64>() > 0, "no region traffic");
        } else {
            assert!(routes[0] > 0, "no full frames");
            assert_eq!(routes[1..].iter().sum::<u64>(), 0, "unnegotiated regions");
        }
        // 4K throughput is measured on the available GPU, without an fps floor.
        if matches!(acceptance.as_str(), "1080p" | "wan1080p") {
            assert!(
                capture_fps >= 59.0,
                "1080p target missed: {capture_fps:.3} unique fps"
            );
        }
        assert!(
            latency.samples >= 100
                && capture_to_present.len() >= 100
                && latency_ms(95) <= 50.0
                && latency_ms(99) <= 80.0
                && latency.p95_ms <= 50.0
                && latency.p99_ms <= 80.0,
            "{acceptance} target missed: {capture_fps:.3} unique fps, capture-to-submit {latency:?}"
        );
    }
}

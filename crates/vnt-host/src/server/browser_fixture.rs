//! Browser acceptance fixtures. Control is enabled only by the explicit X11 test.
//! Set VNT_TEST_PORT to the local signal port.
//! VNT_TEST_SESSION_SECONDS extends or shortens the synthetic fixture's 300 s lifetime.
use super::{portable::Portable, start_inner, ServerConfig};
use crate::{
    clipboard::ClipboardService,
    config::{AppConfig, CaptureTarget},
};
use std::{sync::Arc, time::Duration};

#[cfg(windows)]
#[path = "../../../vnt-capture/tests/support/motion.rs"]
mod motion;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires the local signal service and a WebRTC browser"]
async fn synthetic_browser_session() -> anyhow::Result<()> {
    browser_session(super::synthetic_monitor(0), true, false).await
}

/// Use the same desktop stimulus as windows_stream_probe. A named display is
/// required so a missing test monitor cannot silently select another desktop.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires an interactive Windows display and explicit diagnostic opt-in"]
async fn windows_browser_session() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("VNT_SERVICE_DIAGNOSTICS").as_deref() == Ok("1"),
        "explicit diagnostic opt-in required"
    );
    let name = std::env::var("VNT_DIAGNOSTIC_DISPLAY")?;
    let monitor = vnt_capture::list_available_monitors()?
        .into_iter()
        .find(|m| m.name.eq_ignore_ascii_case(&name))
        .ok_or_else(|| anyhow::anyhow!("requested interactive display unavailable"))?;
    let _timer = motion::Timer::new();
    let _motion = motion::Stimulus::on_monitor(monitor.hmonitor)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    browser_session(monitor, false, false).await
}

/// Run only against a dedicated X11 server owned by the acceptance runner.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a dedicated X11 display, signal service and explicit diagnostic opt-in"]
async fn x11_browser_session() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("VNT_SERVICE_DIAGNOSTICS").as_deref() == Ok("1"),
        "explicit diagnostic opt-in required"
    );
    let display = std::env::var("VNT_DIAGNOSTIC_DISPLAY")?;
    anyhow::ensure!(
        display.starts_with(':')
            && std::env::var("DISPLAY").as_deref() == Ok(display.as_str())
            && std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("x11"),
        "the dedicated X11 display must match the explicit diagnostic display"
    );
    let mut monitors = vnt_capture::list_available_monitors()?;
    anyhow::ensure!(
        monitors.len() == 1,
        "the isolated X11 fixture requires one monitor"
    );
    browser_session(monitors.remove(0), false, true).await
}

async fn browser_session(
    monitor: vnt_capture::MonitorInfo,
    synthetic: bool,
    allow_control: bool,
) -> anyhow::Result<()> {
    let frame_timing = std::env::var_os("VNT_TEST_FRAME_TIMING").is_some();
    if frame_timing {
        env_logger::Builder::new()
            .filter_module("vnt_webrtc::timing", log::LevelFilter::Trace)
            .try_init()?;
    }
    let _ = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .try_init();
    let port = std::env::var("VNT_TEST_PORT")?.parse::<u16>()?;
    let session_seconds = if synthetic {
        std::env::var("VNT_TEST_SESSION_SECONDS").map_or(Ok(300), |value| value.parse::<u32>())?
    } else {
        300
    };
    anyhow::ensure!(session_seconds > 0, "invalid synthetic session duration");
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("config.json");
    let hardware_encode = std::env::var_os("VNT_TEST_HARDWARE").is_some();
    let fps = std::env::var("VNT_TEST_FPS").map_or(Ok(60), |value| value.parse::<u32>())?;
    anyhow::ensure!((1..=144).contains(&fps), "invalid test frame rate");
    let password = std::env::var("VNT_TEST_PASSWORD")?;
    anyhow::ensure!(
        port != 0 && !password.is_empty(),
        "missing signal port or password"
    );
    let native_clipboard = std::env::var("VNT_TEST_NATIVE_CLIPBOARD").as_deref() == Ok("1");
    anyhow::ensure!(
        !native_clipboard || (allow_control && !synthetic),
        "native clipboard testing requires the dedicated controllable X11 fixture"
    );
    let mut saved = AppConfig {
        password,
        monitor_index: monitor.index,
        allow_control,
        clipboard: native_clipboard,
        hardware_encode,
        audio: true,
        selected_targets: vec![
            CaptureTarget::Monitor {
                name: monitor.name.clone(),
            },
            CaptureTarget::Region {
                id: "region".into(),
            },
        ],
        screen_regions: vec![vnt_capture::ScreenRegion {
            id: "region".into(),
            name: "测试区域".into(),
            monitor_name: monitor.name,
            screen_width: monitor.width,
            screen_height: monitor.height,
            orientation: monitor.orientation,
            x: 10,
            y: 10,
            width: 320,
            height: 240,
        }],
        ..Default::default()
    };
    if !synthetic || std::env::var_os("VNT_TEST_SINGLE_SCREEN").is_some() {
        saved.selected_targets.truncate(1);
        saved.screen_regions.clear();
    }
    saved.web.enabled = true;
    saved.web.url = format!("http://127.0.0.1:{port}");
    saved.web.rotate()?;
    crate::store::save_at(&path, &saved)?;
    let mut desktop = Portable::new(path);
    if synthetic {
        Arc::get_mut(&mut desktop).unwrap().probe = Some(Arc::new(|| true));
    }
    let clipboard = if native_clipboard {
        ClipboardService::try_shared().map_err(anyhow::Error::msg)?
    } else {
        ClipboardService::with_writer(Arc::new(|_, _| {}))
    };
    clipboard.set_enabled(native_clipboard);
    let host = start_inner(
        Arc::new(crate::NoopEventSink),
        ServerConfig {
            password: saved.password,
            port: 0,
            monitor_index: monitor.index,
            region: None,
            fps,
            bitrate_kbps: 15000,
            hardware_encode,
            audio: true,
            view_only: !allow_control,
            synthetic,
            clipboard,
        },
        Some(desktop),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    println!("browser device {}", saved.web.code());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(session_seconds.into());
    if frame_timing {
        record_media_clock_until(deadline).await;
    } else {
        tokio::time::sleep_until(deadline).await;
    }
    host.stop().await;
    Ok(())
}

// On Linux the media clock is process-relative. Bracket each reading so the
// receiver can bound sampling error when joining capture and presentation logs.
async fn record_media_clock_until(deadline: tokio::time::Instant) {
    use std::time::SystemTime;

    while tokio::time::Instant::now() < deadline {
        let before = SystemTime::now();
        let media_us = vnt_proto::transport::now_us();
        let after = SystemTime::now();
        if let (Ok(start), Ok(end)) = (
            before.duration_since(SystemTime::UNIX_EPOCH),
            after.duration_since(SystemTime::UNIX_EPOCH),
        ) {
            log::trace!(target: "vnt_webrtc::timing",
                "clock_before_us={} media_us={media_us} clock_after_us={}",
                start.as_micros(), end.as_micros());
        }
        let next = tokio::time::Instant::now() + Duration::from_secs(1);
        tokio::time::sleep_until(next.min(deadline)).await;
    }
}

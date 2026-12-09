//! Disposable real-desktop host for Windows media-path diagnostics.
//! Run in the interactive desktop with VNT_SERVICE_DIAGNOSTICS=1,
//! VNT_DIAGNOSTIC_PORT and VNT_DIAGNOSTIC_PASSWORD. It exits after 240 seconds,
//! without installing a service, saving settings or enabling remote input.
#[cfg(windows)]
#[path = "../../vnt-capture/tests/support/motion.rs"]
mod motion;
#[cfg(windows)]
#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() -> anyhow::Result<()> {
    use std::sync::Arc;
    use vnt_host::{clipboard::ClipboardService, server, NoopEventSink};
    anyhow::ensure!(
        std::env::var("VNT_SERVICE_DIAGNOSTICS").as_deref() == Ok("1"),
        "explicit diagnostic opt-in required"
    );
    let animate = std::env::var("VNT_DIAGNOSTIC_MOTION").as_deref() == Ok("1");
    let _timer = animate.then(motion::Timer::new);
    let _motion = if animate {
        Some(motion::Stimulus::new().map_err(|e| anyhow::anyhow!("{e}"))?)
    } else {
        None
    };
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .try_init();
    let port = std::env::var("VNT_DIAGNOSTIC_PORT")?.parse()?;
    let password = std::env::var("VNT_DIAGNOSTIC_PASSWORD")?;
    anyhow::ensure!(
        port != 0 && !password.is_empty(),
        "a disposable port and password are required"
    );
    let monitors = vnt_capture::list_monitors()?;
    let monitor = monitors
        .iter()
        .find(|m| m.primary)
        .or(monitors.first())
        .ok_or_else(|| anyhow::anyhow!("no interactive display"))?;
    let clipboard = ClipboardService::with_writer(Arc::new(|_, _| {}));
    clipboard.set_enabled(false);
    let desktop = vnt_capture::DesktopCapture::named(
        monitor.index,
        Some(monitor.name.clone()),
        Some(vnt_host::windows::native::desktop_name()?),
    );
    let host = server::start_with_capture(
        Arc::new(NoopEventSink),
        server::ServerConfig {
            password,
            port,
            monitor_index: monitor.index,
            region: None,
            fps: 60,
            bitrate_kbps: 30000,
            hardware_encode: true,
            audio: false,
            view_only: true,
            synthetic: false,
            clipboard,
        },
        vnt_capture::SharedCapture::switching(desktop),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    eprintln!("DIAGNOSTIC host ready on {}", host.port);
    tokio::time::sleep(std::time::Duration::from_secs(240)).await;
    host.stop().await;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows media diagnostics only");
}

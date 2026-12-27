//! Disposable real-desktop host for Windows media-path diagnostics.
//! Run in the interactive desktop with VNT_SERVICE_DIAGNOSTICS=1,
//! VNT_DIAGNOSTIC_PORT and VNT_DIAGNOSTIC_PASSWORD. It exits after 240 seconds,
//! without installing a service or saving settings. View-only unless the
//! animated pointer scene and VNT_DIAGNOSTIC_POINTER=1 are both selected.
#[cfg(windows)]
#[path = "../../vnt-net/tests/support/live_overlay.rs"]
mod live_overlay;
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
    let pointer = animate
        && std::env::var("VNT_DIAGNOSTIC_SCENE").as_deref() == Ok("pointer")
        && std::env::var("VNT_DIAGNOSTIC_POINTER").as_deref() == Ok("1");
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .try_init();
    let port = std::env::var("VNT_DIAGNOSTIC_PORT")?.parse()?;
    let fps = std::env::var("VNT_DIAGNOSTIC_FPS").map_or(Ok(60), |value| value.parse::<u32>())?;
    anyhow::ensure!((1..=144).contains(&fps), "invalid capture rate");
    let password = std::env::var("VNT_DIAGNOSTIC_PASSWORD")?;
    anyhow::ensure!(
        port != 0 && !password.is_empty(),
        "a disposable port and password are required"
    );
    let monitors = vnt_capture::list_monitors()?;
    let monitor = match std::env::var("VNT_DIAGNOSTIC_DISPLAY") {
        Ok(name) => monitors.iter().find(|m| m.name.eq_ignore_ascii_case(&name)),
        Err(_) => monitors.iter().find(|m| m.primary).or(monitors.first()),
    }
    .ok_or_else(|| anyhow::anyhow!("requested interactive display unavailable: {monitors:?}"))?;
    eprintln!("DIAGNOSTIC capture {monitor:?}");
    let _timer = animate.then(motion::Timer::new);
    let _motion = if animate {
        Some(motion::Stimulus::on_monitor(monitor.hmonitor).map_err(|e| anyhow::anyhow!("{e}"))?)
    } else {
        None
    };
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
            fps,
            bitrate_kbps: 30000,
            hardware_encode: true,
            audio: false,
            view_only: !pointer,
            synthetic: false,
            clipboard,
        },
        vnt_capture::SharedCapture::switching(desktop),
    )
    .await
    .map_err(anyhow::Error::msg)?;
    let overlay = live_overlay::Topology::start(None, port).await?;
    eprintln!("DIAGNOSTIC host ready on {}", host.port);
    let lifetime = std::time::Duration::from_secs(240);
    if let Some(mut overlay) = overlay {
        let media = Arc::new(vnt_net::datagram::Datagram::overlay(
            overlay.peer.datagrams.clone(),
        ));
        let _ = tokio::time::timeout(lifetime, async {
            while let Some((channel, peer)) = overlay.incoming.recv().await {
                if peer.ip() == overlay.peer.ip && overlay.verify().is_ok() {
                    host.accept_overlay(channel, peer, media.clone());
                }
            }
        })
        .await;
        overlay.stop().await;
    } else {
        tokio::time::sleep(lifetime).await;
    }
    host.stop().await;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows media diagnostics only");
}

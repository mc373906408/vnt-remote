//! Runs in the authenticated system agent on the user's interactive desktop.
mod display_off;
mod displays;
mod dpi;
mod vdisplay;
use super::{
    management::{read_json, write_json},
    native,
};
use anyhow::{ensure, Context, Result};
pub(super) use displays::fallback_only;
use tokio_util::sync::CancellationToken;
use vnt_proto::pb::VirtualDisplay;

pub(super) const RESTORE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

fn log(text: impl AsRef<str>) {
    tracing::info!("{}", text.as_ref());
}
pub fn install() {
    let result = vdisplay::install(&vdisplay::dir(), None);
    vdisplay::remember_install(&result);
    if let Err(e) = result {
        tracing::warn!("虚拟屏驱动安装失败：{e:#}");
    }
}
pub fn uninstall() {
    vdisplay::uninstall(None)
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum Request {
    Recover,
    Create(VirtualDisplay),
}

enum Lease {
    Extended(vdisplay::Hold),
    Exclusive(display_off::Dark),
}

impl Lease {
    fn close(self) -> Result<()> {
        // Resume can move the console to Winlogon while the lease is held.
        // SetDisplayConfig needs the desktop that is active at release time.
        let desktop = native::Desktop::input().and_then(native::Desktop::bind_scoped);
        if let Err(error) = &desktop {
            log(format!("重新绑定输入桌面失败，尝试在原桌面恢复：{error:#}"));
        }
        match self {
            Self::Extended(hold) => hold.release_now(),
            Self::Exclusive(dark) => dark.close(),
        }
    }
}

fn start(mut spec: VirtualDisplay) -> Result<(Lease, displays::Display, VirtualDisplay)> {
    let request = vdisplay::Spec {
        width: spec.width,
        height: spec.height,
        hz: spec.hz,
    };
    let (lease, display) = if spec.mode == "exclusive" {
        let (dark, display) = display_off::Dark::start(request)?;
        (Lease::Exclusive(dark), display)
    } else {
        let hold = vdisplay::acquire(request)?;
        let display = displays::all()
            .into_iter()
            .find(|m| m.target == hold.target)
            .context("虚拟屏未找到")?;
        (Lease::Extended(hold), display)
    };
    let mode = vdisplay::current_mode(&display.device).context("无法读取虚拟屏模式")?;
    spec.width = mode.width;
    spec.height = mode.height;
    spec.hz = mode.hz;
    spec.hi_dpi = dpi::configure(&display, spec.hi_dpi)?;
    Ok((lease, display, spec))
}

pub fn needs_recovery() -> Result<bool> {
    vdisplay::needs_recovery()
}

// The pipe may go away during setup. Keep the whole lease, including Drop
// and retries, on one desktop-bound worker until Windows has finished.
fn run(
    request: Request,
    ready: tokio::sync::oneshot::Sender<(String, VirtualDisplay)>,
    stop: std::sync::mpsc::Receiver<()>,
) -> Result<()> {
    static AGENT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = AGENT
        .lock()
        .map_err(|_| anyhow::anyhow!("虚拟屏代理异常退出"))?;
    let _desktop = native::Desktop::input()?.bind_scoped()?;
    vdisplay::cleanup()?;
    let Request::Create(spec) = request else {
        return Ok(());
    };
    let (lease, display, actual) = start(spec)?;
    if ready.send((display.device, actual)).is_err() {
        return lease.close();
    }
    let mut misses = 0;
    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
        stop.recv_timeout(std::time::Duration::from_secs(1))
    {
        let outputs = displays::all();
        let present = outputs
            .iter()
            .any(|m| m.target == display.target && m.adapter_id == display.adapter_id);
        if present && (!matches!(lease, Lease::Exclusive(_)) || outputs.len() == 1) {
            misses = 0;
        } else {
            misses += 1;
            if misses >= 2 {
                // Completion invalidates the lease. The reply reports restoration only.
                log("显示拓扑已变化，正在关闭虚拟屏会话");
                return lease.close();
            }
        }
    }
    lease.close()
}

pub async fn agent(name: String, parent: u32, cancel: CancellationToken) -> Result<()> {
    let mut pipe = native::connect(&name).await?;
    ensure!(native::server_pid(&pipe)? == parent, "虚拟屏管道身份不匹配");
    let request: Request = read_json(&mut pipe).await?;
    let creating = matches!(request, Request::Create(_));
    let (ready, started) = tokio::sync::oneshot::channel();
    let (stop, stopped) = std::sync::mpsc::channel();
    let mut worker = tokio::task::spawn_blocking(move || run(request, ready, stopped));
    if creating {
        let response: Result<_, String> = match started.await {
            Ok(info) => Ok(info),
            Err(_) => {
                let error = worker.await?.err().context("虚拟屏代理没有返回显示信息")?;
                let failure: Result<(String, VirtualDisplay), String> = Err(format!("{error:#}"));
                return write_json(&mut pipe, &failure).await;
            }
        };
        write_json(&mut pipe, &response).await?;
    }
    let finished = tokio::select! {
        result = &mut worker => Some(result?),
        _ = read_json::<_, bool>(&mut pipe), if creating => None,
        _ = cancel.cancelled() => None,
    };
    let result = if let Some(result) = finished {
        result
    } else {
        drop(stop);
        worker.await?
    };
    write_json(&mut pipe, &result.map_err(|error| format!("{error:#}"))).await
}

pub fn allow_empty(
    result: Result<Vec<vnt_capture::MonitorInfo>, vnt_capture::CaptureError>,
    desktop: &str,
    allow_unavailable: bool,
) -> Result<Vec<vnt_capture::MonitorInfo>, vnt_capture::CaptureError> {
    match result {
        Err(vnt_capture::CaptureError::NoMonitor) => Ok(vec![]),
        Err(vnt_capture::CaptureError::MonitorUnavailable(_))
            if allow_unavailable && desktop.eq_ignore_ascii_case("default") =>
        {
            Ok(vec![])
        }
        other => other,
    }
}

#[cfg(test)]
mod admission_tests {
    use super::allow_empty;
    use vnt_capture::CaptureError;

    #[test]
    fn unavailable_capture_is_empty_only_for_authorized_default_desktop() {
        for (desktop, allowed, empty) in [
            ("Default", true, true),
            ("default", true, true),
            ("Default", false, false),
            ("Winlogon", true, false),
            ("", true, false),
        ] {
            let result = allow_empty(
                Err(CaptureError::MonitorUnavailable(
                    "no capture backend".into(),
                )),
                desktop,
                allowed,
            );
            if empty {
                assert!(result.unwrap().is_empty());
            } else {
                assert!(matches!(result, Err(CaptureError::MonitorUnavailable(_))));
            }
        }
        assert!(allow_empty(Err(CaptureError::NoMonitor), "Default", false)
            .unwrap()
            .is_empty());
        assert!(matches!(
            allow_empty(
                Err(CaptureError::Create("enumeration failed".into())),
                "Default",
                true
            ),
            Err(CaptureError::Create(_))
        ));
    }
}

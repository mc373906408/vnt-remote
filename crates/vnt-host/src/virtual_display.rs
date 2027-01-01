//! A display belongs to the outer authenticated connection, never to a capture worker.
#[cfg(windows)]
use crate::windows::broker::VirtualLease as Platform;
use crate::{
    config::{AppConfig, CaptureTarget},
    screens::{self, Target},
};
use anyhow::{ensure, Context, Result};
use futures_util::future::BoxFuture;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{sync::OwnedSemaphorePermit, time::Instant};
use vnt_capture::MonitorInfo;
#[cfg(target_os = "linux")]
use vnt_linux::virtual_monitor::VirtualMonitor as Platform;
#[cfg(target_os = "macos")]
use vnt_macos::VirtualMonitor as Platform;
use vnt_proto::pb::{Hello, VirtualDisplay};

struct Lease {
    platform: Platform,
    #[cfg(target_os = "macos")]
    exclusive_watch: Option<tokio::sync::watch::Receiver<()>>,
    name: String,
    requested: VirtualDisplay,
    spec: VirtualDisplay,
    _permit: OwnedSemaphorePermit,
}

// A closed channel invalidates the exclusive lease even during reconnect.
// WindowServer calls stay off the control loop and never borrow the lease.
#[cfg(target_os = "macos")]
fn watch_exclusive(id: u32) -> tokio::sync::watch::Receiver<()> {
    let (alive, ended) = tokio::sync::watch::channel(());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = alive.closed() => break,
                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
            }
            let valid = tokio::task::spawn_blocking(move || Platform::exclusive_valid(id)).await;
            if !matches!(valid, Ok(true)) {
                break;
            }
        }
    });
    ended
}
impl Lease {
    fn ended(&self) -> bool {
        #[cfg(windows)]
        return self.platform.ended();
        #[cfg(target_os = "macos")]
        return self
            .exclusive_watch
            .as_ref()
            .is_some_and(|watch| watch.has_changed().is_err());
        #[cfg(target_os = "linux")]
        false
    }

    fn resumable(&self, created: Instant) -> bool {
        created.elapsed() < RECONNECT_WINDOW && !self.ended()
    }

    async fn close(self) -> Result<()> {
        #[cfg(windows)]
        self.platform.close().await?;
        #[cfg(target_os = "linux")]
        self.platform.close().await?;
        #[cfg(target_os = "macos")]
        tokio::task::spawn_blocking(move || drop(self.platform)).await?;
        Ok(())
    }
}
static OWNER: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
static RECONNECT: Mutex<Option<(Instant, Lease)>> = Mutex::new(None);
const RECONNECT_WINDOW: Duration = Duration::from_secs(15);

// After the Windows host stops accepting connections there is no session to
// resume. Take the lease before the broker closes its desktop agent pool.
#[cfg(windows)]
pub(crate) async fn close_pending_reconnect() -> Result<()> {
    let pending = RECONNECT.lock().unwrap().take();
    if let Some((_, lease)) = pending {
        lease.close().await?;
    }
    Ok(())
}

pub struct Session {
    original: AppConfig,
    pub capabilities: u32,
    #[cfg(windows)]
    installed: bool,
    current: Option<Lease>,
    established: bool,
    control_lost_at: Arc<Mutex<Option<Instant>>>,
    #[cfg(test)]
    pub(crate) test_change_wait: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}
pub(crate) type Change = BoxFuture<'static, (Session, Option<Result<(Vec<Target>, String)>>)>;

impl Session {
    pub async fn prepare(
        config: &AppConfig,
        hello: &Hello,
        monitors: &[MonitorInfo],
        installed: bool,
        headless: bool,
    ) -> Result<(Self, Vec<Target>), String> {
        let allowed = config.allow_control
            && !hello.view_only
            && config.virtual_display
            && (installed || !cfg!(windows));
        let mut caps = 0;
        if allowed {
            caps |= vnt_proto::CAP_VIRTUAL;
            if config.exclusive_display {
                caps |= vnt_proto::CAP_EXCLUSIVE;
            }
        }
        let mut session = Self {
            original: config.clone(),
            capabilities: caps & hello.capabilities,
            #[cfg(windows)]
            installed,
            current: None,
            established: false,
            control_lost_at: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            test_change_wait: None,
        };
        let preferred = hello
            .virtual_display
            .clone()
            .unwrap_or_else(|| VirtualDisplay {
                mode: "auto".into(),
                ..Default::default()
            });
        let orphan = RECONNECT
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|(_, lease)| monitors.len() == 1 && lease.name == monitors[0].name);
        let can_create = session.capabilities & vnt_proto::CAP_VIRTUAL != 0;
        #[cfg(target_os = "macos")]
        let headless = match monitors {
            [monitor] if can_create && preferred.mode == "auto" && !headless && !orphan => {
                let id = monitor.index;
                tokio::task::spawn_blocking(move || Platform::fallback_only(id))
                    .await
                    .map_err(|e| e.to_string())?
            }
            _ => headless,
        };
        let targets = if can_create
            && ((preferred.mode == "auto" && (headless || monitors.is_empty() || orphan))
                || matches!(preferred.mode.as_str(), "extend" | "exclusive"))
        {
            session
                .change(preferred)
                .await
                .map_err(|e| format!("{e:#}"))?
                .0
        } else {
            if orphan {
                return Err("虚拟屏等待会话恢复".into());
            }
            screens::targets(config, monitors)?
        };
        Ok((session, targets))
    }
    async fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        #[cfg(windows)]
        if self.installed {
            // DisplayConfig can publish a target before capture recovers from sleep.
            // Reprobe only a live lease, without repeating the topology change.
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let monitors = crate::windows::broker::monitors(&self.original).await?;
                let Some(lease) = &self.current else {
                    return Ok(monitors);
                };
                ensure!(!lease.ended(), "虚拟屏代理已退出或显示拓扑已变化");
                if monitors.iter().any(|m| m.name == lease.name) || Instant::now() >= deadline {
                    return Ok(monitors);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Ok(tokio::task::spawn_blocking(vnt_capture::list_available_monitors).await??)
    }
    pub fn active(&self) -> Option<VirtualDisplay> {
        self.current.as_ref().map(|v| v.spec.clone())
    }
    #[cfg(any(windows, target_os = "macos"))]
    pub fn ended(&self) -> bool {
        self.current.as_ref().is_some_and(Lease::ended)
    }
    pub fn connected(&mut self) {
        self.established = true;
    }
    pub(crate) fn transport_state(&self, state: &vnt_proto::pb::TransportState) {
        if state.kind != vnt_proto::pb::ChannelKind::ChannelControl as i32 {
            return;
        }
        let mut lost_at = self.control_lost_at.lock().unwrap();
        if state.available && !state.synchronizing {
            if lost_at.take().is_some() {
                tracing::info!(code = "DISPLAY_CONTROL_RECOVERED", "显示会话控制通道已恢复");
            }
        } else if lost_at.is_none() {
            *lost_at = Some(Instant::now());
            tracing::info!(
                code = "DISPLAY_CONTROL_LOST",
                "显示会话控制通道失联，开始重连窗口"
            );
        }
    }
    pub(crate) fn reconnect_deadline(&self) -> Option<Instant> {
        self.control_lost_at
            .lock()
            .unwrap()
            .map(|at| at + RECONNECT_WINDOW)
    }
    async fn create(&self, mut spec: VirtualDisplay) -> Result<Lease> {
        let requested = spec.clone();
        let permit = OWNER
            .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
            .clone()
            .try_acquire_owned()
            .context("虚拟屏由其他会话使用")?;
        #[cfg(windows)]
        let (platform, name, actual) =
            crate::windows::broker::virtual_screen(&self.original, spec.clone()).await?;
        #[cfg(windows)]
        {
            spec = actual;
        }
        #[cfg(target_os = "macos")]
        let (platform, name) = {
            let request = spec.clone();
            let mut display = tokio::task::spawn_blocking(move || {
                Platform::new(
                    request.width,
                    request.height,
                    request.hz,
                    request.hi_dpi,
                    request.mode == "exclusive",
                )
            })
            .await??;
            spec.hz = display.hz;
            let id = display.id;
            let name = self
                .monitors()
                .await?
                .into_iter()
                .find(|m| m.index == id)
                .context("系统尚未发布虚拟屏")?
                .name;
            if spec.mode == "exclusive" {
                display = tokio::task::spawn_blocking(move || {
                    display.exclusive()?;
                    Ok::<_, std::io::Error>(display)
                })
                .await??;
            }
            (display, name)
        };
        #[cfg(target_os = "linux")]
        let (platform, name) = {
            let display = Platform::new(
                spec.width,
                spec.height,
                spec.hz,
                spec.mode == "exclusive",
                spec.hi_dpi,
            )
            .await?;
            spec.width = display.width;
            spec.height = display.height;
            spec.hz = display.hz;
            let name = display.name.clone();
            (display, name)
        };
        Ok(Lease {
            #[cfg(target_os = "macos")]
            exclusive_watch: (spec.mode == "exclusive").then(|| watch_exclusive(platform.id)),
            platform,
            name,
            requested,
            spec,
            _permit: permit,
        })
    }
    fn validate_change(&self, spec: VirtualDisplay) -> Result<VirtualDisplay> {
        let spec = spec.normalized().map_err(anyhow::Error::msg)?;
        ensure!(
            self.capabilities & vnt_proto::CAP_VIRTUAL != 0,
            "未授权创建虚拟屏"
        );
        ensure!(
            spec.mode != "exclusive" || self.capabilities & vnt_proto::CAP_EXCLUSIVE != 0,
            "未授权独占虚拟屏"
        );
        if spec.mode == "off" {
            ensure!(
                !self.original.selected_targets.is_empty()
                    && self
                        .current
                        .as_ref()
                        .is_none_or(|lease| lease.requested.mode != "auto"),
                "无头会话请通过断开连接关闭虚拟屏"
            );
        }
        Ok(spec)
    }

    // The owned future remains in the router while heartbeats and disconnects
    // are handled. Dropping the router still drops the established lease owner.
    pub(crate) fn begin_change(
        &mut self,
        spec: VirtualDisplay,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Change> {
        let spec = self.validate_change(spec)?;
        let replacement = Self {
            original: self.original.clone(),
            capabilities: self.capabilities,
            #[cfg(windows)]
            installed: self.installed,
            current: None,
            established: false,
            control_lost_at: self.control_lost_at.clone(),
            #[cfg(test)]
            test_change_wait: None,
        };
        let mut session = std::mem::replace(self, replacement);
        Ok(Box::pin(async move {
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                result = session.change_validated(spec) => Some(result),
            };
            if result.is_none() {
                session.close().await;
            }
            (session, result)
        }))
    }

    // A restored display can have a new OS identifier. Return the live targets
    // even when the requested mode failed so the router can replace the workers.
    pub async fn change(&mut self, spec: VirtualDisplay) -> Result<(Vec<Target>, String)> {
        let spec = self.validate_change(spec)?;
        self.change_validated(spec).await
    }

    async fn change_validated(&mut self, spec: VirtualDisplay) -> Result<(Vec<Target>, String)> {
        #[cfg(test)]
        if let Some((started, release)) = self.test_change_wait.take() {
            let _ = started.send(());
            let _ = release.await;
            anyhow::bail!("测试显示器尚未发布");
        }
        let previous = self.current.as_ref().map(|lease| lease.requested.clone());
        if let Some(lease) = self.current.take() {
            lease.close().await?;
        }
        let idle = RECONNECT
            .lock()
            .unwrap()
            .take_if(|(created, lease)| lease.requested == spec || !lease.resumable(*created));
        if let Some((created, lease)) = idle {
            if lease.resumable(created) {
                self.current = Some(lease)
            } else {
                lease.close().await?;
            }
        }
        let error = match self.apply(spec).await {
            Ok(targets) => return Ok((targets, String::new())),
            Err(error) => error,
        };
        if let Some(lease) = self.current.take() {
            lease.close().await?;
        }
        let Some(old) = previous else {
            return Err(error);
        };
        match self.apply(old).await {
            Ok(restored) => Ok((restored, format!("{error:#}，已恢复原虚拟屏"))),
            Err(restore_error) => {
                self.close().await;
                Err(restore_error.context(format!("{error:#}，还原上一次虚拟屏失败")))
            }
        }
    }
    async fn apply(&mut self, spec: VirtualDisplay) -> Result<Vec<Target>> {
        if spec.mode != "off" && self.current.is_none() {
            self.current = Some(self.create(spec).await?);
        }
        let monitors = self.monitors().await?;
        let mut config = self.original.clone();
        if let Some(lease) = &self.current {
            #[cfg(target_os = "macos")]
            if lease.spec.mode == "exclusive" {
                let id = lease.platform.id;
                let valid =
                    tokio::task::spawn_blocking(move || Platform::exclusive_valid(id)).await?;
                ensure!(valid && !self.ended(), "独占显示拓扑已变化");
            }
            ensure!(
                monitors.iter().any(|m| m.name == lease.name),
                "虚拟屏无法采集"
            );
            let virtual_target = CaptureTarget::Monitor {
                name: lease.name.clone(),
            };
            if lease.spec.mode != "extend" {
                config.selected_targets.clear();
            }
            config.selected_targets.retain(|t| t != &virtual_target);
            config.selected_targets.insert(0, virtual_target);
        }
        let mut targets = screens::targets(&config, &monitors).map_err(anyhow::Error::msg)?;
        if let Some(lease) = &self.current {
            let target = &mut targets[0];
            target.info.name = "虚拟屏".to_owned();
            target.info.virtual_display = Some(lease.spec.clone());
        }
        Ok(targets)
    }
    pub async fn close(&mut self) {
        if let Some(lease) = self.current.take() {
            if let Err(e) = lease.close().await {
                tracing::error!("虚拟屏恢复失败：{e:#}");
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The router may lose its writer, time out or be dropped by WebRTC
        // before the reader sees EOF. Only established sessions get a grace
        // period. A deliberate close has already taken the lease.
        if !self.established {
            return;
        }
        let Some(lease) = self.current.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        // A router error during transport recovery must not start another
        // complete grace period after the control lane has already been lost.
        let now = self
            .control_lost_at
            .lock()
            .unwrap()
            .unwrap_or_else(Instant::now);
        #[cfg(target_os = "macos")]
        let watch = lease.exclusive_watch.clone();
        *RECONNECT.lock().unwrap() = Some((now, lease));
        runtime.spawn(async move {
            let deadline = tokio::time::sleep_until(now + RECONNECT_WINDOW);
            #[cfg(target_os = "macos")]
            if let Some(mut watch) = watch {
                tokio::select! {
                    _ = watch.changed() => {},
                    _ = deadline => {},
                }
            } else {
                deadline.await;
            }
            #[cfg(not(target_os = "macos"))]
            deadline.await;
            let lease = {
                let mut slot = RECONNECT.lock().unwrap();
                slot.take_if(|(created, _)| *created == now)
            };
            if let Some((_, lease)) = lease {
                if let Err(e) = lease.close().await {
                    tracing::error!("释放待重连虚拟屏失败：{e:#}");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn headless_hint_preserves_fallback_without_topology_permission() {
        let monitor = vnt_capture::synthetic_monitor(0, 640, 480);
        for (control, enabled, view_only, capabilities, mode) in [
            (false, true, false, vnt_proto::CAP_VIRTUAL, "auto"),
            (true, false, false, vnt_proto::CAP_VIRTUAL, "auto"),
            (true, true, true, vnt_proto::CAP_VIRTUAL, "auto"),
            (true, true, false, 0, "auto"),
            (true, true, false, vnt_proto::CAP_VIRTUAL, "off"),
        ] {
            let mut config = AppConfig::initial(std::slice::from_ref(&monitor));
            config.allow_control = control;
            config.virtual_display = enabled;
            let hello = Hello {
                capabilities,
                view_only,
                virtual_display: Some(VirtualDisplay {
                    mode: mode.into(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let (display, targets) =
                Session::prepare(&config, &hello, std::slice::from_ref(&monitor), true, true)
                    .await
                    .unwrap();
            assert!(display.active().is_none());
            assert_eq!(targets.len(), 1);
            assert_eq!((targets[0].info.width, targets[0].info.height), (640, 480));
        }
    }
}

//! Native desktop shell. The event loop owns CPUI, the runtime owns sessions.
#[cfg(all(feature = "installed", not(windows)))]
compile_error!("installed edition is supported only on Windows");
mod agent_api;
mod agent_skill;
pub mod bridge;
pub mod client;
pub mod clipboard;
pub mod commands;
pub mod config;
pub mod connections;
#[cfg(windows)]
mod desktop;
mod gpui_viewer;
mod instance;
#[cfg(windows)]
mod keyboard;
#[cfg(target_os = "macos")]
#[path = "keyboard_macos.rs"]
mod keyboard;
#[cfg(target_os = "linux")]
#[path = "keyboard_linux.rs"]
mod keyboard;
mod logging;
mod platform;
mod preferences;
#[cfg(windows)]
mod region_picker;
#[cfg(target_os = "macos")]
#[path = "region_picker_macos.rs"]
mod region_picker;
pub mod server;
mod ui;
mod updates;
pub mod video;
mod visibility;

use std::sync::Arc;
use tokio::sync::Mutex as AsyncMutex;

pub type ServerStatus = vnt_host::status::Status;

pub struct AppState {
    pub link: Arc<vnt_host::link::ServerLinks>,
    pub store: config::ConfigStore,
    pub host: AsyncMutex<Option<server::ServerHandle>>,
    pub host_clipboard: Arc<clipboard::ClipboardService>,
    pub config: std::sync::Mutex<config::AppConfig>,
    pub config_update: AsyncMutex<()>,
    pub next_window: std::sync::atomic::AtomicU64,
    pub resolution_notices: std::sync::Mutex<std::collections::HashMap<String, String>>,
    pub client: std::sync::Mutex<std::collections::HashMap<String, connections::Connections>>,
    /// 本进程主控连接的剪贴板服务；被控剪贴板由用户会话代理持有。
    pub clipboard: Arc<clipboard::ClipboardService>,
}

use ui::UiEvent;
pub use vnt_host::EventSink;
const APP_ID: &str = "com.vnt.remote";

#[derive(Clone)]
pub struct AppHandle {
    state: Arc<AppState>,
    events: Arc<Events>,
    #[cfg(windows)]
    desktop: Option<Arc<desktop::Desktop>>,
}

struct Events {
    sender: std::sync::mpsc::Sender<UiEvent>,
    waker: std::sync::OnceLock<cpui::Waker>,
}
impl Events {
    fn post(&self, event: UiEvent) {
        if self.sender.send(event).is_ok() {
            if let Some(waker) = self.waker.get() {
                waker.wake();
            }
        }
    }
}
impl AppHandle {
    fn post(&self, event: UiEvent) {
        self.events.post(event);
    }
    #[cfg(windows)]
    fn service(&self) -> Result<&desktop::Desktop, String> {
        self.desktop
            .as_deref()
            .ok_or_else(|| "未连接本机服务".into())
    }
    fn quit(&self) {
        #[cfg(windows)]
        if self.desktop.is_some() {
            return desktop::quit(self);
        }
        self.post(UiEvent::Exit);
    }
}
struct HostEvents(Arc<Events>);
impl EventSink for HostEvents {
    fn emit_json(&self, event: &str, _payload: String) {
        if event.contains("session") || event.contains("clipboard") {
            self.0.post(UiEvent::Refresh);
        }
    }
}

pub(crate) struct WindowEventSink {
    label: String,
    generation: u64,
    epoch: Arc<std::sync::atomic::AtomicU64>,
}
impl WindowEventSink {
    fn emit(&self, event: &str, value: &serde_json::Value) {
        if self.epoch.load(std::sync::atomic::Ordering::Acquire) == self.generation {
            gpui_viewer::event(&self.label, event, value);
        }
    }
}
impl EventSink for WindowEventSink {
    fn emit_json(&self, event: &str, payload_json: String) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload_json) {
            self.emit(event, &value);
        }
    }
}

/// 空实现（测试）。
pub struct NoopEventSink;

impl EventSink for NoopEventSink {
    fn emit_json(&self, _event: &str, _payload_json: String) {}
}

impl AppState {
    pub fn close_control_window(&self, label: &str) {
        self.resolution_notices.lock().unwrap().remove(label);
        // Drop outside the registry lock: disconnect cancels network workers.
        let connection = self.client.lock().unwrap().remove(label);
        drop(connection);
    }

    pub async fn shutdown_all(&self) {
        self.link.stop().await;
        if let Some(host) = self.host.lock().await.take() {
            host.stop().await;
        }
        self.host_clipboard.set_enabled(false);
        let clients: Vec<_> = self
            .client
            .lock()
            .unwrap()
            .drain()
            .map(|(_, c)| c)
            .collect();
        drop(clients);
        self.resolution_notices.lock().unwrap().clear();
    }
}

fn start_network(state: Arc<AppState>, profiles: Vec<vnt_host::link::LinkConfig>) {
    tokio::spawn(async move {
        if let Err(error) = state.link.configure(profiles).await {
            tracing::warn!("恢复服务端连接失败：{error}");
        }
        while let Some((mut channel, peer, media)) = state.link.next_incoming().await {
            if let Some(host) = state.host.lock().await.as_ref() {
                host.accept_overlay(channel, peer, media);
                continue;
            }
            let _ = channel
                .send(&vnt_proto::control::ControlMessage::Denied(
                    vnt_proto::pb::Denied {
                        reason: "目标设备未开启被控".into(),
                    },
                ))
                .await;
        }
    });
}

pub fn run() {
    if let Err(error) = launch() {
        #[cfg(windows)]
        desktop::show_error(&format!("启动失败：{error:#}"));
        #[cfg(not(windows))]
        eprintln!("启动失败：{error:#}");
    }
}

fn launch() -> anyhow::Result<()> {
    let Some(instance) = instance::Instance::acquire(config::INSTALLED)? else {
        return Ok(());
    };
    #[cfg(windows)]
    let client = if config::INSTALLED {
        let Some(client) = desktop::prepare()? else {
            return Ok(());
        };
        Some(client)
    } else {
        None
    };
    let data = dirs::data_dir()
        .ok_or_else(|| anyhow::anyhow!("用户数据目录不可用"))?
        .join(APP_ID);
    logging::init(&data)?;
    let runtime = tokio::runtime::Runtime::new()?;
    let _entered = runtime.enter();
    let store = config::ConfigStore::new(&data);
    #[cfg(windows)]
    let loaded = if let Some(client) = &client {
        runtime
            .block_on(client.read_config())
            .map_err(|e| format!("{e:#}"))
    } else {
        store.load()
    };
    #[cfg(not(windows))]
    let loaded = store.load();
    let (cfg, error) = match loaded {
        Ok(cfg) => (cfg, None),
        Err(e) => (
            config::AppConfig::default(),
            Some(format!("读取被控配置失败，{e}")),
        ),
    };
    let profiles = cfg.servers.clone();
    let links = if config::INSTALLED {
        vnt_host::link::ServerLinks::default()
    } else {
        vnt_host::link::ServerLinks::new(&data.join("portable/device_id"))?
    };
    let state = Arc::new(AppState {
        link: Arc::new(links),
        store,
        host: AsyncMutex::new(None),
        host_clipboard: if config::INSTALLED {
            clipboard::ClipboardService::with_writer(Arc::new(|_, _| {}))
        } else {
            clipboard::ClipboardService::shared()
        },
        config: std::sync::Mutex::new(cfg),
        config_update: AsyncMutex::new(()),
        next_window: std::sync::atomic::AtomicU64::new(1),
        resolution_notices: Default::default(),
        client: Default::default(),
        clipboard: clipboard::ClipboardService::shared(),
    });
    let (sender, receiver) = std::sync::mpsc::channel();
    let app = AppHandle {
        state: state.clone(),
        events: Arc::new(Events {
            sender,
            waker: Default::default(),
        }),
        #[cfg(windows)]
        desktop: client.clone().map(desktop::Desktop::new).map(Arc::new),
    };
    let agent = match agent_api::AgentServer::start(app.clone(), &data) {
        Ok(server) => Some(server),
        Err(error) => {
            tracing::warn!(%error, "无法启动本机 Agent 控制面");
            None
        }
    };
    if !config::INSTALLED {
        start_network(state.clone(), profiles);
    }
    instance.listen(app.clone());
    visibility::start(app.clone());
    #[cfg(windows)]
    if let Some((client, service)) = client.zip(app.desktop.clone()) {
        desktop::listen(app.clone(), client, service);
    }
    let result = ui::run(app, receiver, &data, error);
    runtime.block_on(async {
        if let Some(agent) = agent {
            agent.stop().await;
        }
        state.shutdown_all().await;
    });
    result
}

//! Desktop adapter: session-scoped native media, window ownership, and low-rate UI events.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Condvar, Mutex, OnceLock},
    thread::JoinHandle,
};
use tauri::{Emitter, Manager};
use vnt_client::bridge::{BridgeMsg, MediaSink};

fn gpu() -> Result<Arc<vnt_render::gpu::Gpu>, String> {
    static GPU: OnceLock<Mutex<Option<Arc<vnt_render::gpu::Gpu>>>> = OnceLock::new();
    let mut slot = GPU.get_or_init(Default::default).lock().unwrap();
    if let Some(gpu) = slot.as_ref().filter(|gpu| !gpu.is_lost()) {
        return Ok(gpu.clone());
    }
    let gpu = vnt_render::gpu::Gpu::new().map_err(|e| e.to_string())?;
    *slot = Some(gpu.clone());
    Ok(gpu)
}
type CapabilityCache = (Arc<vnt_render::gpu::Gpu>, Vec<serde_json::Value>);
fn capabilities() -> Result<Vec<serde_json::Value>, String> {
    static CACHE: OnceLock<Mutex<Option<CapabilityCache>>> = OnceLock::new();
    let device = gpu()?;
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some((previous, result)) = cache
        .as_ref()
        .filter(|(previous, _)| Arc::ptr_eq(previous, &device))
    {
        let _ = previous;
        return Ok(result.clone());
    }
    let result = vnt_render::probe(&device);
    *cache = Some((device, result.clone()));
    Ok(result)
}
pub async fn negotiate(params: &mut crate::client::ConnectParams) -> Result<(), String> {
    negotiate_on(params, None).await
}

pub async fn negotiate_on(
    params: &mut crate::client::ConnectParams,
    device: Option<Arc<vnt_render::gpu::Gpu>>,
) -> Result<(), String> {
    let caps = tauri::async_runtime::spawn_blocking(move || match device {
        Some(device) => Ok(vnt_render::probe(&device)),
        None => capabilities(),
    })
    .await
    .map_err(|e| e.to_string())??;
    params.codecs.retain(|codec| {
        caps.iter().any(|c| {
            c["codec"] == codec.as_str() && (c["hardware"] == true || c["software"] == true)
        })
    });
    params.hardware_codecs.retain(|codec| {
        caps.iter()
            .any(|c| c["codec"] == codec.as_str() && c["hardware"] == true)
    });
    params.hevc444 = params.hardware_codecs.iter().any(|c| c == "hevc")
        && caps
            .iter()
            .any(|c| c["codec"] == "hevc" && c["hevc444"] == true);
    params.hevc_hdr444 = params.hardware_codecs.iter().any(|c| c == "hevc")
        && caps
            .iter()
            .any(|c| c["codec"] == "hevc" && c["hevcHdr444"] == true);
    params.hevc_hdr = params.hardware_codecs.iter().any(|c| c == "hevc")
        && caps
            .iter()
            .any(|c| c["codec"] == "hevc" && c["hevcHdr"] == true);
    if params.codecs.is_empty() {
        return Err("本机没有可用的视频解码器".into());
    }
    Ok(())
}

#[derive(Default)]
struct Inbox {
    messages: VecDeque<(std::time::Instant, BridgeMsg)>,
    waiting: HashSet<(u32, u32)>,
    closed: bool,
}
pub struct VideoSession {
    pub renderer: Arc<vnt_render::Session>,
    control: Arc<Mutex<Option<tokio::sync::mpsc::Sender<vnt_proto::control::ControlMessage>>>>,
    inbox: Arc<(Mutex<Inbox>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}
impl MediaSink for VideoSession {
    fn send(&self, message: BridgeMsg) {
        // Network callbacks only enqueue. Codec opens, teardown and UI delivery run
        // on separate workers. Keep each reference chain bounded even during teardown.
        let mut inbox = self.inbox.0.lock().unwrap();
        let received = std::time::Instant::now();
        if inbox.closed {
            return;
        }
        if let BridgeMsg::Video {
            stream_id,
            generation,
            keyframe,
            ..
        } = &message
        {
            let route = (*stream_id, *generation);
            let queued = inbox
                .messages
                .iter()
                .filter(|(_, m)| matches!(m,BridgeMsg::Video{stream_id:id,..} if id==stream_id))
                .count();
            let stale = inbox
                .messages
                .iter()
                .find(|(_, m)| matches!(m,BridgeMsg::Video{stream_id:id,..} if id==stream_id))
                .is_some_and(|(arrival, _)| {
                    received.duration_since(*arrival) > std::time::Duration::from_millis(100)
                });
            if queued >= 8 || stale {
                inbox.messages.retain(
                    |(_, m)| !matches!(m,BridgeMsg::Video{stream_id:id,..} if id==stream_id),
                );
                inbox.waiting.insert(route);
                inbox.messages.push_back((received,BridgeMsg::Text(serde_json::json!({"type":"videoReset","streamId":stream_id,"generation":generation}).to_string())));
                if let Some(tx) = self.control.lock().unwrap().as_ref() {
                    let _ = tx.try_send(vnt_proto::screen::wrap(
                        *stream_id,
                        *generation,
                        vnt_proto::control::ControlMessage::RequestKeyframe,
                    ));
                }
            }
            if inbox.waiting.contains(&route) && !keyframe {
                return;
            }
            if *keyframe {
                inbox.waiting.remove(&route);
            }
        }
        if inbox.messages.len() >= 512 {
            inbox.closed = true;
        } else {
            inbox.messages.push_back((received, message));
        }
        self.inbox.1.notify_one();
    }
}
impl Drop for VideoSession {
    fn drop(&mut self) {
        self.inbox.0.lock().unwrap().closed = true;
        self.inbox.1.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl VideoSession {
    pub fn new(
        hardware: Vec<String>,
        event: vnt_render::session::Event,
    ) -> Result<Arc<Self>, String> {
        Self::new_on(gpu()?, hardware, event)
    }

    pub fn new_on(
        device: Arc<vnt_render::gpu::Gpu>,
        hardware: Vec<String>,
        event: vnt_render::session::Event,
    ) -> Result<Arc<Self>, String> {
        let control: Arc<
            Mutex<Option<tokio::sync::mpsc::Sender<vnt_proto::control::ControlMessage>>>,
        > = Default::default();
        let sender = control.clone();
        let request = Arc::new(move |stream, generation| {
            if let Some(tx) = sender.lock().unwrap().as_ref() {
                let _ = tx.try_send(vnt_proto::screen::wrap(
                    stream,
                    generation,
                    vnt_proto::control::ControlMessage::RequestKeyframe,
                ));
            }
        });
        let format_sender = control.clone();
        let notify = event.clone();
        let renderer_event = Arc::new(move |value: serde_json::Value| {
            if value["type"] == "videoFormatDowngrade" {
                if let (Some(stream), Some(generation), Some(epoch)) = (
                    value["streamId"].as_u64(),
                    value["generation"].as_u64(),
                    value["epoch"].as_u64(),
                ) {
                    if let Some(tx) = format_sender.lock().unwrap().as_ref() {
                        let tx = tx.clone();
                        // Reliable control backpressure must not lose the sole downgrade request.
                        tauri::async_runtime::spawn(async move {
                            let _ = tx
                                .send(vnt_proto::screen::wrap(
                                    stream as u32,
                                    generation as u32,
                                    vnt_proto::control::ControlMessage::VideoFormatDowngrade(
                                        vnt_proto::pb::VideoFormatDowngrade { epoch },
                                    ),
                                ))
                                .await;
                        });
                    }
                }
            }
            notify(value);
        });
        let renderer = vnt_render::Session::new(device, hardware, renderer_event, request);
        let inbox = Arc::new((Mutex::new(Inbox::default()), Condvar::new()));
        let (queue, render) = (inbox.clone(), renderer.clone());
        let worker = std::thread::Builder::new()
            .name("video-receive".into())
            .spawn(move || loop {
                let (received,message) = {
                    let mut state = queue.0.lock().unwrap();
                    while state.messages.is_empty() && !state.closed {
                        state = queue.1.wait(state).unwrap();
                    }
                    if state.closed {
                        if state.messages.len()>=512 {event(serde_json::json!({"type":"rendererError","reason":"原生视频控制队列溢出"}));}
                        break;
                    }
                    state.messages.pop_front().unwrap()
                };
                match message {
                    BridgeMsg::Text(text) => {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                            if value["type"]=="streamInfo" {
                                if let (Some(id),Some(generation))=(value["streamId"].as_u64(),value["generation"].as_u64()) {
                                    queue.0.lock().unwrap().waiting.retain(|(stream,epoch)|*stream!=id as u32 || *epoch>=generation as u32);
                                }
                            } else if value["type"]=="screensState" {
                                if let Some(screens)=value["screens"].as_array() {
                                    queue.0.lock().unwrap().waiting.retain(|(id,_)|screens.iter().any(|screen|screen["streamId"]==*id));
                                }
                            }
                            render.text(value);
                        }
                    }
                    BridgeMsg::Video {
                        stream_id,
                        generation,
                        keyframe,
                        pts_ms,
                        data,
                        trace,
                    } => render.packet_timed(stream_id, generation, keyframe, pts_ms, data,received,trace),
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(Self {
            renderer,
            control,
            inbox,
            worker: Some(worker),
        }))
    }
    pub fn set_control(&self, tx: tokio::sync::mpsc::Sender<vnt_proto::control::ControlMessage>) {
        *self.control.lock().unwrap() = Some(tx);
    }
}

#[cfg(target_os = "macos")]
fn resolve(
    window: &tauri::WebviewWindow,
    state: &crate::AppState,
    session_id: u32,
) -> Result<Arc<VideoSession>, String> {
    if window
        .state::<Views>()
        .2
        .lock()
        .unwrap()
        .contains(window.label())
    {
        return Err("窗口正在关闭".into());
    }
    let owner = crate::remote_windows::owner(state, window.label(), session_id)?;
    let clients = state.client.lock().unwrap();
    let connection = clients.get(&owner).ok_or("会话已关闭")?;
    if connection
        .handle
        .as_ref()
        .is_none_or(|h| h.session_id() != session_id)
    {
        return Err("会话已变化".into());
    }
    connection.video.clone().ok_or("原生视频尚未初始化".into())
}

#[tauri::command]
pub async fn video_capabilities() -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(capabilities)
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct Views(
    Mutex<HashMap<String, NativeView>>,
    Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    Mutex<HashSet<String>>,
);
#[cfg(target_os = "macos")]
struct NativeView {
    renderer: Arc<vnt_render::Session>,
    handle: Option<usize>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    // Native operations are serialized by Session; tokens reject stale attach completions.
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn video_attach(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::AppState>,
    session_id: u32,
) -> Result<Vec<serde_json::Value>, String> {
    let label = window.label().to_owned();
    let views = window.state::<Views>();
    let lane = {
        let mut lanes = views.1.lock().unwrap();
        lanes.retain(|_, lane| lane.strong_count() != 0);
        let lane = lanes
            .get(&label)
            .and_then(|lane| lane.upgrade())
            .unwrap_or_default();
        lanes.insert(label.clone(), Arc::downgrade(&lane));
        lane
    };
    let _attachment = lane.lock().await;
    let video = resolve(&window, &state, session_id)?;
    close(window.app_handle(), &label);
    let renderer = video.renderer.clone();
    let name = label.clone();
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let closing = views.2.lock().unwrap();
        if closing.contains(&label) {
            return Err("窗口正在关闭".into());
        }
        views.0.lock().unwrap().insert(
            label.clone(),
            NativeView {
                renderer: video.renderer.clone(),
                handle: None,
                cancelled: cancelled.clone(),
            },
        );
    }
    // Reserve the token before awaiting the UI thread. Closing or replacing this
    // attachment invalidates it even if the native view has not been created yet.
    let surface_handle = match create_view(&window, cancelled.clone()).await {
        Ok(handle) => handle,
        Err(error) => {
            close_token(window.app_handle(), &label, Some(&cancelled));
            return Err(error);
        }
    };
    let attach_token = cancelled.clone();
    let attached = tauri::async_runtime::spawn_blocking(move || {
        renderer.attach(
            name,
            vnt_render::NativeWindow {
                handle: surface_handle,
            },
            attach_token,
        )
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result.map_err(|e| e.to_string()));
    if let Err(error) = attached {
        close_token(window.app_handle(), &label, Some(&cancelled));
        return Err(error);
    }
    if cancelled.load(std::sync::atomic::Ordering::Acquire)
        || !resolve(&window, &state, session_id).is_ok_and(|current| Arc::ptr_eq(&current, &video))
    {
        close_token(window.app_handle(), &label, Some(&cancelled));
        return Err("会话已关闭".into());
    }
    let owner = crate::remote_windows::owner(&state, window.label(), session_id)?;
    let routes = {
        let clients = state.client.lock().unwrap();
        clients
            .get(&owner)
            .and_then(|c| c.handle.as_ref())
            .ok_or("会话已关闭")?
            .bridge
            .views
            .clone()
    };
    let routes = routes.lock().unwrap();
    Ok(video
        .renderer
        .snapshot()
        .into_iter()
        .filter_map(|value| route_message(value, &routes, &label))
        .collect())
}
#[cfg(target_os = "macos")]
#[tauri::command]
pub fn video_viewport(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::AppState>,
    session_id: u32,
    target: crate::client::ScreenInputTarget,
    viewport: vnt_render::Viewport,
) -> Result<(), String> {
    let owner = crate::remote_windows::owner(&state, window.label(), session_id)?;
    if !crate::remote_windows::owns(&state, window.label(), &owner, session_id, target.stream_id) {
        return Err("屏幕不属于此窗口".into());
    }
    let video = resolve(&window, &state, session_id)?;
    {
        let clients = state.client.lock().unwrap();
        let handle = clients
            .get(&owner)
            .and_then(|c| c.handle.as_ref())
            .ok_or("会话已关闭")?;
        let screens = handle.screens.lock().unwrap();
        if screens.revision != target.revision
            || !screens
                .screens
                .iter()
                .any(|s| s.stream_id == target.stream_id && s.generation == target.generation)
        {
            // Viewports are asynchronous snapshots. A stream reset can reach
            // Rust before the WebView sees its revision; the next snapshot
            // will resubmit. Keep ownership checks strict, but ignore stale
            // layout work without surfacing a failure or changing the view.
            return Ok(());
        }
    }
    video
        .renderer
        .viewport(window.label(), target.stream_id, viewport);
    Ok(())
}
#[cfg(target_os = "macos")]
#[tauri::command]
pub fn video_detach(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, crate::AppState>,
    session_id: u32,
) -> Result<(), String> {
    let video = resolve(&window, &state, session_id)?;
    let _ = video;
    close(window.app_handle(), window.label());
    Ok(())
}
#[cfg(target_os = "macos")]
pub fn close(app: &tauri::AppHandle, label: &str) {
    close_token(app, label, None);
}
#[cfg(target_os = "macos")]
pub fn visibility(app: &tauri::AppHandle, hidden: &HashMap<String, bool>) {
    let views: Vec<_> = app
        .state::<Views>()
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|(label, view)| (label.clone(), view.renderer.clone()))
        .collect();
    for (label, renderer) in views {
        renderer.suspend(&label, hidden.get(&label).copied().unwrap_or(true));
    }
}
#[cfg(target_os = "macos")]
fn close_token(
    app: &tauri::AppHandle,
    label: &str,
    token: Option<&Arc<std::sync::atomic::AtomicBool>>,
) {
    if let Some(old) = take_view(app, label, token) {
        old.renderer.detach(label);
        if let Some(handle) = old.handle {
            destroy_view(app, handle);
        }
    }
}
#[cfg(target_os = "macos")]
fn take_view(
    app: &tauri::AppHandle,
    label: &str,
    token: Option<&Arc<std::sync::atomic::AtomicBool>>,
) -> Option<NativeView> {
    let views = app.state::<Views>();
    let old = {
        let mut entries = views.0.lock().unwrap();
        if token.is_some_and(|token| {
            entries
                .get(label)
                .is_none_or(|view| !Arc::ptr_eq(token, &view.cancelled))
        }) {
            return None;
        }
        entries.remove(label)
    };
    if let Some(old) = &old {
        old.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
    old
}

/// Keep AppKit servicing drawable/WindowServer events while presentation stops.
/// The retained native view and its window outlive the present thread's join.
#[cfg(target_os = "macos")]
pub fn request_close(window: &tauri::Window) {
    let app = window.app_handle();
    let label = window.label().to_owned();
    if !app.state::<Views>().2.lock().unwrap().insert(label.clone()) {
        return;
    }
    let old = take_view(app, &label, None);
    let app = app.clone();
    let window = window.clone();
    let _ = window.hide();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(view) = &old {
            view.renderer.detach(&label);
        }
        crate::remote_windows::close_window(&app, &label);
        // Release the session (including decoder joins) on this worker too.
        let handle = old.and_then(|view| view.handle);
        let _ = app.run_on_main_thread(move || {
            if let Some(handle) = handle {
                unsafe { vnt_video_view_destroy(handle as *mut _) };
            }
            // Destroy queues a separate event instead of recursively requesting
            // close while the current WebKit/AppKit callback is still running.
            if let Err(error) = window.destroy() {
                tracing::warn!(%error, "无法销毁已停止的远程窗口");
            }
        });
    });
}

#[cfg(target_os = "macos")]
pub fn destroyed(app: &tauri::AppHandle, label: &str) {
    app.state::<Views>().2.lock().unwrap().remove(label);
    let old = take_view(app, label, None);
    let app = app.clone();
    let label = label.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(view) = old {
            view.renderer.detach(&label);
            if let Some(handle) = view.handle {
                destroy_view(&app, handle);
            }
        }
        crate::remote_windows::close_window(&app, &label);
    });
}
#[cfg(target_os = "macos")]
async fn create_view(
    window: &tauri::WebviewWindow,
    token: Arc<std::sync::atomic::AtomicBool>,
) -> Result<usize, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let ui_window = window.clone();
    window
        .run_on_main_thread(move || {
            let result = (|| {
                if ui_window
                    .app_handle()
                    .get_webview_window(ui_window.label())
                    .is_none()
                {
                    return Err("窗口已关闭".to_string());
                }
                let views = ui_window.state::<Views>();
                let mut entries = views.0.lock().unwrap();
                let view = entries
                    .get_mut(ui_window.label())
                    .filter(|view| Arc::ptr_eq(&view.cancelled, &token))
                    .ok_or("画面绑定已取消")?;
                if token.load(std::sync::atomic::Ordering::Acquire) {
                    return Err("画面绑定已取消".to_string());
                }
                let (handle, surface) = create_view_on_main_thread(&ui_window)?;
                view.handle = Some(handle);
                Ok(surface)
            })();
            let _ = tx.send(result);
        })
        .map_err(|e| e.to_string())?;
    rx.await.map_err(|e| e.to_string())?
}
#[cfg(target_os = "macos")]
fn create_view_on_main_thread(window: &tauri::WebviewWindow) -> Result<(usize, usize), String> {
    let view = window.ns_view().map_err(|e| e.to_string())? as usize;
    let handle = unsafe { vnt_video_view_create(view as *mut _) };
    if handle.is_null() {
        return Err("创建 Metal 视图失败".into());
    }
    let surface = unsafe { vnt_video_view_layer(handle) };
    Ok((handle as usize, surface as usize))
}
#[cfg(target_os = "macos")]
fn destroy_view(app: &tauri::AppHandle, handle: usize) {
    let _ = app.run_on_main_thread(move || unsafe { vnt_video_view_destroy(handle as *mut _) });
}
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn vnt_video_view_create(parent: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn vnt_video_view_destroy(view: *mut std::ffi::c_void);
    fn vnt_video_view_layer(view: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

pub fn event(
    app: tauri::AppHandle,
    owner: String,
    generation: u64,
    epoch: Arc<std::sync::atomic::AtomicU64>,
) -> vnt_render::session::Event {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
    tauri::async_runtime::spawn(async move {
        while let Some(value) = rx.recv().await {
            if epoch.load(std::sync::atomic::Ordering::Acquire) != generation {
                continue;
            }
            let state = app.state::<crate::AppState>();
            let (session_id, routes) = {
                let clients = state.client.lock().unwrap();
                let Some(connection) = clients.get(&owner).filter(|c| c.is_current(generation))
                else {
                    continue;
                };
                let Some(handle) = connection.handle.as_ref() else {
                    continue;
                };
                (handle.session_id(), handle.bridge.views.clone())
            };
            let children: Vec<_> = state
                .child_windows
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, c)| c.owner == owner && c.generation == generation)
                .map(|(l, _)| l.clone())
                .collect();
            let routes = routes.lock().unwrap();
            for label in std::iter::once(owner.clone()).chain(children) {
                if value["viewLabel"].as_str().is_some_and(|v| v != label) {
                    continue;
                }
                let Some(message) = route_message(value.clone(), &routes, &label) else {
                    continue;
                };
                let _ = app.emit_to(
                    &label,
                    "video://message",
                    serde_json::json!({"sessionId":session_id,"message":message}),
                );
            }
        }
    });
    // Never acquire AppState locks on a decoder/presenter thread: cancellation
    // may be joining that thread while holding the connection registry.
    Arc::new(move |value| {
        let _ = tx.send(value);
    })
}

fn route_message(
    mut message: serde_json::Value,
    routes: &HashMap<u32, vnt_client::bridge::ScreenView>,
    label: &str,
) -> Option<serde_json::Value> {
    let stream = routes
        .iter()
        .find(|(_, route)| route.label == label)
        .map(|(id, _)| *id);
    let owns = |id: u32| stream.map_or(!routes.contains_key(&id), |s| s == id);
    if message["streamId"]
        .as_u64()
        .is_some_and(|id| !owns(id as u32))
    {
        return None;
    }
    if message["type"] == "screensState" {
        message["detachedScreens"] = serde_json::json!(routes.keys().collect::<Vec<_>>());
        if let Some(id) = stream {
            message["windowStreamId"] = id.into();
            if let Some(screens) = message["screens"].as_array_mut() {
                screens.retain(|s| s["streamId"] == id);
            }
        }
        if let Some(streams) = message["streams"].as_object_mut() {
            streams.retain(|id, _| id.parse::<u32>().is_ok_and(owns));
        }
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_and_events_share_detached_screen_ownership() {
        let routes = HashMap::from([(
            2,
            vnt_client::bridge::ScreenView {
                label: "child".into(),
                token: "reserved".into(),
            },
        )]);
        let value = serde_json::json!({"type":"screensState","screens":[{"streamId":1},{"streamId":2}],"streams":{"1":{},"2":{}}});
        let owner = route_message(value.clone(), &routes, "owner").unwrap();
        assert_eq!(owner["detachedScreens"], serde_json::json!([2]));
        assert!(owner["streams"].get("2").is_none());
        let child = route_message(value, &routes, "child").unwrap();
        assert_eq!(child["screens"].as_array().unwrap().len(), 1);
        assert!(child["streams"].get("1").is_none());
        assert!(route_message(
            serde_json::json!({"type":"streamInfo","streamId":2}),
            &routes,
            "owner"
        )
        .is_none());
    }
}

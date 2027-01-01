//! ABI v1. Calls on each opaque handle are serialized by its owner (see vnt_remote.h).
//! Rust exceptions are caught at the boundary. C strings are copied on entry.
mod frames;
use frames::Output;
use serde_json::json;
use std::{
    cell::RefCell,
    collections::VecDeque,
    ffi::{c_char, c_void, CStr, CString},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::{runtime::Runtime, sync::oneshot};
use vnt_engine::{
    client::{InputArg, ScreenInputTarget},
    clipboard::ClipboardService,
    link::{LinkTarget, ServerLinks},
    server, EventSink, Session,
};
use vnt_proto::{control::ControlMessage, pb};
use vnt_render::{gpu::Display, Viewport};

const OK: i32 = 0;
const AGAIN: i32 = 1;
const BUSY: i32 = 2;
const SMALL: i32 = 3;
type Status = Result<i32, String>;
thread_local! {static ERROR:RefCell<CString>=RefCell::new(CString::default());}
fn ffi(call: impl FnOnce() -> Status) -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call))
        .unwrap_or_else(|_| Err("SDK internal error".into()))
    {
        Ok(code) => code,
        Err(msg) => {
            ERROR.with(|s| {
                *s.borrow_mut() = CString::new(msg.replace('\0', " ")).unwrap_or_default()
            });
            -1
        }
    }
}
#[no_mangle]
pub extern "C" fn vnt_last_error() -> *const c_char {
    ERROR.with(|s| s.borrow().as_ptr())
}
#[no_mangle]
pub extern "C" fn vnt_abi_version() -> u32 {
    1
}
#[no_mangle]
pub extern "C" fn vnt_get_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}
unsafe fn string<'a>(raw: *const c_char) -> Result<&'a str, String> {
    if raw.is_null() {
        return Err("null string".into());
    }
    CStr::from_ptr(raw).to_str().map_err(|e| e.to_string())
}
unsafe fn parse<T: serde::de::DeserializeOwned>(raw: *const c_char) -> Result<T, String> {
    serde_json::from_str(string(raw)?)
        .map_err(|e| format!("invalid JSON argument at {}:{}", e.line(), e.column()))
}
unsafe fn copy_json(
    value: &str,
    buf: *mut c_char,
    size: usize,
    need: Option<&mut usize>,
) -> Status {
    let bytes = value.as_bytes();
    if let Some(need) = need {
        *need = bytes.len() + 1;
    }
    if buf.is_null() || size <= bytes.len() {
        return Ok(SMALL);
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), buf.cast(), bytes.len());
    *buf.add(bytes.len()) = 0;
    Ok(OK)
}
#[derive(Default)]
struct Events {
    queue: Mutex<VecDeque<String>>,
}
impl EventSink for Events {
    fn emit_json(&self, event: &str, data: String) {
        let mut queue = self.queue.lock().unwrap();
        if queue.len() == 128 {
            queue.pop_front();
        }
        queue.push_back(format!("{{\"event\":{},\"data\":{data}}}", json!(event)));
    }
}
pub struct Engine {
    runtime: Runtime,
    alive: Arc<()>,
    links: Arc<ServerLinks>,
    events: Arc<Events>,
    host: Arc<tokio::sync::Mutex<Option<server::ServerHandle>>>,
}
#[no_mangle]
pub extern "C" fn vnt_engine_create(dest: Option<&mut *mut Engine>) -> i32 {
    ffi(|| {
        let dest = dest.ok_or("missing engine result")?;
        *dest = ptr::null_mut();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let links = Arc::new(ServerLinks::default());
        let host = Arc::new(tokio::sync::Mutex::new(None::<server::ServerHandle>));
        let (incoming, listener) = (links.clone(), host.clone());
        runtime.spawn(async move {
            while let Some((channel, peer, media)) = incoming.next_incoming().await {
                if let Some(server) = listener.lock().await.as_ref() {
                    server.accept_overlay(channel, peer, media);
                }
            }
        });
        *dest = Box::into_raw(Box::new(Engine {
            runtime,
            links,
            host,
            alive: Arc::new(()),
            events: Default::default(),
        }));
        Ok(OK)
    })
}
/// # Safety
/// The handle must be live, exclusively owned and unused after success.
#[no_mangle]
pub unsafe extern "C" fn vnt_engine_destroy(raw: *mut Engine) -> i32 {
    ffi(|| {
        let engine = raw.as_ref().ok_or("invalid engine")?;
        if Arc::strong_count(&engine.alive) > 1 {
            return Ok(BUSY);
        }
        engine.runtime.block_on(async {
            if let Some(host) = engine.host.lock().await.take() {
                host.stop().await;
            }
            engine.links.stop().await;
        });
        drop(Box::from_raw(raw));
        Ok(OK)
    })
}
fn clipboard(enable: bool) -> Result<Arc<ClipboardService>, String> {
    if enable {
        ClipboardService::try_shared()
    } else {
        let service = ClipboardService::with_writer(Arc::new(|_, _| {}));
        service.set_enabled(false);
        Ok(service)
    }
}
#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct HostOptions {
    password: String,
    port: u16,
    monitor_index: Option<u32>,
    allow_control: bool,
    clipboard: bool,
    audio: bool,
    hardware_encode: bool,
}
impl Default for HostOptions {
    fn default() -> Self {
        Self {
            password: String::new(),
            port: 29875,
            monitor_index: None,
            allow_control: false,
            clipboard: false,
            audio: false,
            hardware_encode: true,
        }
    }
}
/// # Safety
/// Options must point to a readable UTF-8 JSON string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn vnt_host_start(engine: Option<&Engine>, options: *const c_char) -> i32 {
    ffi(|| {
        let engine = engine.ok_or("invalid engine")?;
        let opts: HostOptions = parse(options)?;
        if cfg!(target_os = "macos") && !opts.hardware_encode {
            return Err("macOS requires VideoToolbox hardware encoding".into());
        }
        if opts.port == 0 || opts.password.len() > 1024 {
            return Err("invalid port or password length".into());
        }
        engine.runtime.block_on(async {
            let mut host = engine.host.lock().await;
            if host.as_ref().is_some_and(|h| h.is_running()) {
                return Ok(BUSY);
            }
            if let Some(ended) = host.take() {
                ended.stop().await;
            }
            let clip = clipboard(opts.allow_control && opts.clipboard)?;
            #[cfg(target_os = "linux")]
            let monitor_index = opts.monitor_index.unwrap_or_default();
            #[cfg(not(target_os = "linux"))]
            let monitor_index = {
                let monitors = vnt_capture::list_available_monitors().map_err(|e| e.to_string())?;
                // macOS reports CGDirectDisplayID values, not zero-based indices.
                // Only an omitted choice may select the primary display.
                monitors
                    .iter()
                    .find(|monitor| match opts.monitor_index {
                        Some(index) => monitor.index == index,
                        None if cfg!(target_os = "macos") => monitor.primary,
                        None => monitor.index == 0,
                    })
                    .ok_or("unknown monitor")?
                    .index
            };
            let cfg = server::ServerConfig {
                password: opts.password,
                port: opts.port,
                monitor_index,
                region: None,
                fps: 60,
                bitrate_kbps: 30000,
                hardware_encode: opts.hardware_encode,
                audio: opts.audio,
                view_only: !opts.allow_control,
                clipboard: clip,
                synthetic: false,
            };
            let service = server::start(engine.events.clone(), cfg).await?;
            *host = Some(service);
            Ok(OK)
        })
    })
}
#[no_mangle]
pub extern "C" fn vnt_host_stop(engine: Option<&Engine>) -> i32 {
    ffi(|| {
        let engine = engine.ok_or("invalid engine")?;
        engine.runtime.block_on(async {
            if let Some(host) = engine.host.lock().await.take() {
                host.stop().await;
            }
        });
        Ok(OK)
    })
}
/// # Safety
/// Profiles must point to a readable NUL-terminated JSON array of link configurations.
#[no_mangle]
pub unsafe extern "C" fn vnt_link_configure(
    engine: Option<&Engine>,
    profiles: *const c_char,
) -> i32 {
    ffi(|| {
        let engine = engine.ok_or("invalid engine")?;
        engine
            .runtime
            .block_on(engine.links.configure(parse(profiles)?))?;
        Ok(OK)
    })
}

pub struct Remote {
    _engine: Arc<()>,
    runtime: tokio::runtime::Handle,
    pending: Option<oneshot::Receiver<Result<Session, String>>>,
    cancelled: tokio_util::sync::CancellationToken,
    session: Option<Session>,
    clipboard: Arc<ClipboardService>,
    events: Arc<Events>,
    output: Output,
    display: Option<Display>,
    viewport: Viewport,
    #[cfg(target_os = "macos")]
    last_metal_frame: Option<(u64, [u64; 5])>,
    last_error: Option<String>,
    switched: AtomicBool,
}
impl Remote {
    fn ready(&mut self) -> Status {
        if let Some(rx) = &mut self.pending {
            let result = match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return Ok(AGAIN),
                Err(_) => Err("connection worker stopped".into()),
                Ok(result) => result,
            };
            self.pending = None;
            match result {
                Ok(session) => self.session = Some(session),
                Err(msg) => self.last_error = Some(msg),
            }
        }
        if let Some(error) = &self.last_error {
            return Err(error.clone());
        }
        if self.session.as_ref().is_none_or(|s| s.handle.is_closed()) {
            return Err("session closed".into());
        }
        Ok(OK)
    }
    fn active(&self) -> Result<&Session, String> {
        self.session
            .as_ref()
            .filter(|s| !s.handle.is_closed())
            .ok_or_else(|| "session not connected".into())
    }
    fn current(&self) -> Result<Option<ScreenInputTarget>, String> {
        let session = self.active()?;
        let state = session.handle.screens.lock().unwrap();
        // The control session can be live while the capture worker starts or
        // recovers. Never send input to an unavailable screen or show stale pixels.
        Ok(state
            .screens
            .iter()
            .find(|s| s.stream_id == state.active_stream_id && s.available)
            .map(|screen| ScreenInputTarget {
                stream_id: screen.stream_id,
                generation: screen.generation,
                revision: state.revision,
            }))
    }
}
/// # Safety
/// Options must be a readable NUL-terminated UTF-8 object. Serialize calls per session.
#[no_mangle]
pub unsafe extern "C" fn vnt_client_connect(
    engine: Option<&Engine>,
    options: *const c_char,
    dest: Option<&mut *mut Remote>,
) -> i32 {
    ffi(|| {
        let dest = dest.ok_or("missing session result")?;
        *dest = ptr::null_mut();
        let engine = engine.ok_or("invalid engine")?;
        let params = vnt_engine::connection_params(parse(options)?)?;
        let clipboard = clipboard(params.clipboard_enabled)?;
        let events = Arc::new(Events::default());
        let (tx, rx) = oneshot::channel();
        let cancelled = tokio_util::sync::CancellationToken::new();
        let (token, links, clip, sink) = (
            cancelled.clone(),
            engine.links.clone(),
            clipboard.clone(),
            events.clone(),
        );
        engine.runtime.spawn(async move {
            let prepare = async {
                let prepared = if let Some(node) = params.server_node_id.clone() {
                    let target = LinkTarget {
                        config_id: params.server_config_id.clone().ok_or("missing profile")?,
                        network_code: params.server_network_code.clone(),
                        node,
                    };
                    Some(vnt_engine::prepare_overlay(&links, &target).await?)
                } else {
                    None
                };
                let gpu = tokio::task::spawn_blocking(vnt_render::gpu::Gpu::new)
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>((gpu, prepared))
            };
            let prepared = tokio::select! {
                biased;
                _ = token.cancelled() => return,
                result = prepare => result,
            };
            let result = match prepared {
                Ok((gpu, prepared)) => {
                    vnt_engine::connect_with_cancel(params, gpu, sink, clip, prepared, token)
                        .await
                        .inspect(|session| {
                            session.video.renderer.set_remote_cursor_visible(true);
                        })
                }
                Err(error) => Err(error),
            };
            if let Err(Ok(session)) = tx.send(result) {
                session.handle.disconnect_and_wait().await;
            }
        });
        *dest = Box::into_raw(Box::new(Remote {
            _engine: engine.alive.clone(),
            runtime: engine.runtime.handle().clone(),
            pending: Some(rx),
            cancelled,
            session: None,
            clipboard,
            events,
            output: Default::default(),
            display: None,
            viewport: Default::default(),
            #[cfg(target_os = "macos")]
            last_metal_frame: None,
            last_error: None,
            switched: false.into(),
        }));
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_client_ready(remote: Option<&mut Remote>) -> i32 {
    ffi(|| remote.ok_or("invalid session")?.ready())
}
/// # Safety
/// Use on the display owner thread. A successful call consumes the handle.
#[no_mangle]
pub unsafe extern "C" fn vnt_client_disconnect(raw: *mut Remote) -> i32 {
    ffi(|| {
        let remote = raw.as_mut().ok_or("invalid session")?;
        if remote.output.busy() {
            return Ok(BUSY);
        }
        let rt = remote.runtime.clone();
        let _guard = rt.enter();
        remote.cancelled.cancel();
        let session = match remote.session.take() {
            Some(session) => Some(session),
            None => match remote.pending.take() {
                Some(pending) => rt.block_on(pending).ok().and_then(Result::ok),
                None => None,
            },
        };
        if let Some(s) = session {
            let _ = s.handle.reset_screen_input();
            rt.block_on(s.handle.disconnect_and_wait());
        }
        drop(Box::from_raw(raw));
        Ok(OK)
    })
}
/// # Safety
/// Input must point to a readable JSON array. InputArg carries physical scan codes or normalized coordinates.
#[no_mangle]
pub unsafe extern "C" fn vnt_input(remote: Option<&Remote>, input: *const c_char) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let s = remote.active()?;
        if s.info.view_only
            || !s.handle.control_available()
            || !s.handle.screen_input_enabled.load(Ordering::Acquire)
        {
            return Err("control unavailable".into());
        }
        let target = remote.current()?.ok_or("no active display")?;
        let events: Vec<InputArg> = parse(input)?;
        remote
            .runtime
            .block_on(vnt_engine::client::send_screen_input_events(
                &s.handle.control_tx,
                events,
                &s.handle.screens,
                Some(target),
            ))?;
        Ok(OK)
    })
}
/// # Safety
/// The options must be a readable UTF-8 JSON string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn vnt_virtual_display_set(
    remote: Option<&Remote>,
    options: *const c_char,
) -> i32 {
    ffi(|| {
        let session = remote.ok_or("invalid session")?.active()?;
        session.handle.set_virtual_display(parse(options)?)?;
        Ok(OK)
    })
}

/// # Safety
/// The options must be a readable UTF-8 JSON string for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn vnt_keymap_set(remote: Option<&Remote>, options: *const c_char) -> i32 {
    ffi(|| {
        let session = remote.ok_or("invalid session")?.active()?;
        session.handle.set_keymap(parse(options)?)?;
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_screen_select(remote: Option<&mut Remote>, stream_id: u32) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let s = remote.active()?;
        let screens = s.handle.screens.lock().unwrap();
        if !screens
            .screens
            .iter()
            .any(|v| v.stream_id == stream_id && v.available)
        {
            return Err("unknown screen".into());
        }
        if screens.active_stream_id == stream_id {
            return Ok(OK);
        }
        let revision = screens.revision;
        drop(screens);
        s.handle.reset_screen_input()?;
        let old = s.handle.screen_input_enabled.swap(false, Ordering::AcqRel);
        if let Err(e) =
            s.handle
                .control_tx
                .try_send(ControlMessage::ScreenCommand(pb::ScreenCommand {
                    virtual_display: None,
                    stream_id,
                    revision,
                    action: 0,
                }))
        {
            s.handle.screen_input_enabled.store(old, Ordering::Release);
            return Err(e.to_string());
        }
        remote.switched.store(true, Ordering::Release);
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_clipboard_enable(remote: Option<&Remote>, enabled: i32) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let s = remote.active()?;
        let key = s
            .info
            .clipboard_connection_id
            .parse()
            .map_err(|_| "clipboard unavailable")?;
        if s.info.view_only
            || !remote.clipboard.is_enabled()
            || !remote.clipboard.set_session_enabled(key, enabled != 0)
        {
            return Err("clipboard unavailable".into());
        }
        Ok(OK)
    })
}
/// # Safety
/// Text must point to a readable UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn vnt_paste_text(remote: Option<&Remote>, text: *const c_char) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let _guard = remote.runtime.enter();
        remote.active()?.handle.paste_text(string(text)?.into())?;
        Ok(OK)
    })
}
/// # Safety
/// Buffer must be writable for size bytes. A null session selects engine events.
#[no_mangle]
pub unsafe extern "C" fn vnt_event_poll(
    engine: Option<&Engine>,
    remote: Option<&Remote>,
    buf: *mut c_char,
    size: usize,
    need: Option<&mut usize>,
) -> i32 {
    ffi(|| {
        let events = match remote {
            Some(r) => &r.events,
            None => &engine.ok_or("missing engine")?.events,
        };
        let mut queue = events.queue.lock().unwrap();
        let Some(event) = queue.front() else {
            return Ok(AGAIN);
        };
        let status = copy_json(event, buf, size, need)?;
        if status == OK {
            queue.pop_front();
        }
        Ok(status)
    })
}
/// # Safety
/// Buffer must be writable for size bytes. Select host, peers, audio endpoints, displays or session.
#[no_mangle]
pub unsafe extern "C" fn vnt_query(
    engine: Option<&Engine>,
    remote: Option<&Remote>,
    what: u32,
    buf: *mut c_char,
    size: usize,
    need: Option<&mut usize>,
) -> i32 {
    ffi(|| {
        let engine = engine.ok_or("invalid engine")?;
        let result = match what {
            1 => json!(engine.runtime.block_on(async {
                engine
                    .host
                    .lock()
                    .await
                    .as_ref()
                    .filter(|h| h.is_running())
                    .map(|h| h.active_sessions())
            })),
            2 => json!(engine.runtime.block_on(engine.links.snapshot())),
            3 => json!(vnt_audio::list_playback_devices()?),
            4 => json!(vnt_capture::list_monitors().map_err(|e| e.to_string())?),
            5 => {
                let r = remote.ok_or("missing session")?;
                let s = r.active()?;
                let id = s.handle.screens.lock().unwrap().active_stream_id;
                json!({
                    "info": s.info,
                    "activeStreamId": id,
                    "renderer": s.video.renderer.window_stats(id),
                    "frameOutput": r.output.stats(),
                    "metadata": s.video.renderer.snapshot(),
                })
            }
            _ => return Err("unknown query".into()),
        };
        copy_json(&result.to_string(), buf, size, need)
    })
}

#[repr(C)]
pub struct Surface {
    kind: u32,
    display: *mut c_void,
    window: usize,
    width: u32,
    height: u32,
}
/// # Safety
/// Supply a dedicated, valid drawable on its owning thread through detach.
#[no_mangle]
pub unsafe extern "C" fn vnt_view_attach(
    remote: Option<&mut Remote>,
    target: Option<&Surface>,
) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let target = target.ok_or("missing surface")?;
        if target.window == 0 || target.width == 0 || target.height == 0 {
            return Err("invalid drawable".into());
        }
        if remote.display.is_some() {
            return Ok(BUSY);
        }
        let device = remote.active()?.video.renderer.output_gpu();
        #[cfg(any(windows, target_os = "macos"))]
        let display = {
            if target.kind != if cfg!(windows) { 1 } else { 2 } {
                return Err("invalid platform".into());
            }
            Display::new(device, target.window)
        };
        #[cfg(target_os = "linux")]
        let display = Display::from_surface(device, target.kind, target.display, target.window);
        remote.display = Some(display.map_err(|e| e.to_string())?);
        #[cfg(target_os = "macos")]
        {
            remote.last_metal_frame = None;
        }
        remote.viewport = Viewport {
            width: target.width,
            height: target.height,
            window_width: target.width,
            window_height: target.height,
            visible: true,
            ..Default::default()
        };
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_view_resize(remote: Option<&mut Remote>, width: u32, height: u32) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        #[cfg(target_os = "macos")]
        if (remote.viewport.width, remote.viewport.height) != (width, height) {
            remote.last_metal_frame = None;
        }
        remote.viewport = Viewport {
            width,
            height,
            window_width: width,
            window_height: height,
            visible: width > 0 && height > 0,
            ..Default::default()
        };
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_view_present(remote: Option<&mut Remote>) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let Some(target) = remote.current()? else {
            return Ok(AGAIN);
        };
        let Some(frame) = remote
            .active()?
            .video
            .renderer
            .window_frame(target.stream_id)
        else {
            return Ok(AGAIN);
        };
        if frame.stamp[1] != target.generation as u64 {
            return Ok(AGAIN);
        }
        let display = remote.display.as_mut().ok_or("no drawable")?;
        // A repeated Metal submission consumes a refresh slot and can block
        // nextDrawable while the decoder publishes a new picture.
        #[cfg(target_os = "macos")]
        if remote.last_metal_frame == Some((target.revision, frame.stamp)) {
            return Ok(AGAIN);
        }
        if !frame
            .present(display, remote.viewport)
            .map_err(|e| e.to_string())?
        {
            return Ok(AGAIN);
        }
        #[cfg(target_os = "macos")]
        {
            remote.last_metal_frame = Some((target.revision, frame.stamp));
        }
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_view_detach(remote: Option<&mut Remote>) -> i32 {
    ffi(|| {
        remote.ok_or("invalid session")?.display.take();
        Ok(OK)
    })
}

//! iOS native shell ABI. Callbacks copy encoded data during the call; video
//! never enters the Dioxus WebView. Handles are registry IDs, never pointers.
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{c_char, c_void, CStr},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use vnt_client::{
    bridge::{BridgeMsg, MediaSink},
    platform::Outputs,
    ScreenInputTarget,
};
use vnt_link::ServerLinks;
use vnt_mobile::{
    audio,
    platform::{DecoderChoice, NativePlatform},
    Controller,
};
use vnt_proto::EventSink;

const MAX_JSON: usize = 5 * 1024 * 1024;
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub abi_version: u32,
    pub context: *mut c_void,
    pub event: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize)>,
    pub media: Option<unsafe extern "C" fn(*mut c_void, u64, *const u8, usize)>,
    pub video: Option<unsafe extern "C" fn(*mut c_void, u64, u32, u32, u32, u8, *const u8, usize)>,
    pub lifecycle: Option<unsafe extern "C" fn(*mut c_void, u64, u32, u8)>,
    pub release_context: Option<unsafe extern "C" fn(*mut c_void)>,
}
struct NativeCallbacks {
    table: Callbacks,
    closed: AtomicBool,
    armed: AtomicBool,
}
// The C contract requires thread-safe callbacks and keeps context retained until
// release_context. Rust never dereferences the context address.
unsafe impl Send for NativeCallbacks {}
unsafe impl Sync for NativeCallbacks {}
impl EventSink for NativeCallbacks {
    fn emit_json(&self, event: &str, payload: String) {
        if !self.closed.load(Ordering::Acquire) {
            if let Some(callback) = self.table.event {
                unsafe {
                    callback(
                        self.table.context,
                        event.as_ptr(),
                        event.len(),
                        payload.as_ptr(),
                        payload.len(),
                    )
                }
            }
        }
    }
}
impl Drop for NativeCallbacks {
    fn drop(&mut self) {
        if self.armed.load(Ordering::Acquire) {
            if let Some(release) = self.table.release_context {
                unsafe { release(self.table.context) }
            }
        }
    }
}
struct Platform {
    callbacks: Arc<NativeCallbacks>,
    audio: Arc<audio::Audio>,
    epoch: AtomicU64,
    events: Mutex<Option<Arc<dyn EventSink>>>,
    stats: Mutex<Value>,
    needs_keyframe: AtomicBool,
    visible: AtomicBool,
}
impl Platform {
    fn lifecycle(&self, epoch: u64, action: u32, visible: bool) {
        if let Some(callback) = self.callbacks.table.lifecycle {
            unsafe { callback(self.callbacks.table.context, epoch, action, visible as u8) }
        }
    }
}
struct Media {
    platform: Arc<Platform>,
    epoch: u64,
}
impl MediaSink for Media {
    fn send(&self, message: BridgeMsg) {
        let p = &self.platform;
        if p.epoch.load(Ordering::Acquire) != self.epoch
            || p.callbacks.closed.load(Ordering::Acquire)
        {
            return;
        }
        match message {
            BridgeMsg::Text(text) => {
                if let Some(callback) = p.callbacks.table.media {
                    unsafe {
                        callback(
                            p.callbacks.table.context,
                            self.epoch,
                            text.as_ptr(),
                            text.len(),
                        )
                    }
                }
                let events = p.events.lock().unwrap().clone();
                if let Some(events) = events {
                    events.emit_json("client://media", text);
                }
            }
            BridgeMsg::Video {
                stream_id,
                generation,
                pts_ms,
                keyframe,
                data,
                ..
            } => {
                if !p.visible.load(Ordering::Acquire) {
                    return;
                }
                if let Some(callback) = p.callbacks.table.video {
                    unsafe {
                        callback(
                            p.callbacks.table.context,
                            self.epoch,
                            stream_id,
                            generation,
                            pts_ms,
                            keyframe as u8,
                            data.as_ptr(),
                            data.len(),
                        )
                    }
                }
            }
        }
    }
}
struct Adapter(Arc<Platform>);
impl NativePlatform for Adapter {
    fn begin(&self, epoch: u64, choices: Vec<DecoderChoice>, events: Arc<dyn EventSink>) {
        self.0.epoch.store(epoch, Ordering::Release);
        *self.0.events.lock().unwrap() = Some(events);
        *self.0.stats.lock().unwrap() = json!({});
        self.0.needs_keyframe.store(true, Ordering::Release);
        self.0
            .lifecycle(epoch, 0, self.0.visible.load(Ordering::Acquire));
        if let Some(callback) = self.0.callbacks.table.media {
            let text = json!({"type":"decoderChoices","decoders":choices}).to_string();
            unsafe {
                callback(
                    self.0.callbacks.table.context,
                    epoch,
                    text.as_ptr(),
                    text.len(),
                )
            }
        }
    }
    fn outputs(&self, epoch: u64) -> Outputs {
        Outputs {
            client_name: "VNTRemote iOS".into(),
            media: Some(Arc::new(Media {
                platform: self.0.clone(),
                epoch,
            })),
            audio: Arc::new(audio::Factory(self.0.audio.clone())),
        }
    }
    fn end(&self) {
        let epoch = self.0.epoch.swap(0, Ordering::AcqRel);
        self.0.events.lock().unwrap().take();
        self.0.audio.foreground(false);
        self.0.lifecycle(epoch, 1, false);
    }
    fn foreground(&self, visible: bool) {
        self.0.visible.store(visible, Ordering::Release);
        self.0.audio.foreground(visible);
        self.0
            .lifecycle(self.0.epoch.load(Ordering::Acquire), 2, visible);
    }
    fn reset(&self) {
        self.0.needs_keyframe.store(true, Ordering::Release);
        self.0
            .lifecycle(self.0.epoch.load(Ordering::Acquire), 3, true);
    }
    fn keyframe_needed(&self) -> bool {
        self.0.needs_keyframe.load(Ordering::Acquire)
    }
    fn stats(&self) -> Value {
        self.0.stats.lock().unwrap().clone()
    }
}
struct Owner {
    controller: Arc<Controller>,
    platform: Arc<Platform>,
}
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<Owner>>>> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
thread_local! { static ERROR: RefCell<String> = const { RefCell::new(String::new()) }; }
fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vnt-ios")
            .enable_all()
            .build()
            .expect("mobile runtime")
    })
}
fn registry() -> &'static Mutex<HashMap<u64, Arc<Owner>>> {
    REGISTRY.get_or_init(Default::default)
}
fn lookup(handle: u64) -> Result<Arc<Owner>, String> {
    registry()
        .lock()
        .unwrap()
        .get(&handle)
        .cloned()
        .ok_or_else(|| "控制器句柄已失效".into())
}
fn guard<T: Default>(action: impl FnOnce() -> Result<T, String>) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)) {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            ERROR.with(|e| *e.borrow_mut() = error);
            T::default()
        }
        Err(_) => {
            ERROR.with(|e| *e.borrow_mut() = "移动端核心发生错误".into());
            T::default()
        }
    }
}
unsafe fn bytes<'a>(pointer: *const u8, length: usize, limit: usize) -> Result<&'a [u8], String> {
    if pointer.is_null() || length == 0 || length > limit {
        return Err("缓冲区无效".into());
    }
    Ok(std::slice::from_raw_parts(pointer, length))
}
unsafe fn text<'a>(pointer: *const u8, length: usize) -> Result<&'a str, String> {
    std::str::from_utf8(bytes(pointer, length, MAX_JSON)?).map_err(|e| e.to_string())
}
unsafe fn copy_text(value: &str, out: *mut u8, capacity: usize) -> usize {
    let required = value.len() + 1;
    if !out.is_null() && capacity >= required {
        std::ptr::copy_nonoverlapping(value.as_ptr(), out, value.len());
        *out.add(value.len()) = 0;
    }
    required
}

/// # Safety
/// See mobile/ios/include/vnt_mobile.h for callback lifetime and pointer rules.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_create(
    files: *const c_char,
    callbacks: *const Callbacks,
) -> u64 {
    guard(|| {
        if files.is_null() || callbacks.is_null() {
            return Err("初始化参数为空".into());
        }
        let table = *callbacks;
        if table.abi_version != 1
            || table.event.is_none()
            || table.media.is_none()
            || table.video.is_none()
            || table.lifecycle.is_none()
            || table.release_context.is_none()
        {
            return Err("移动端适配 ABI 不兼容".into());
        }
        let directory = CStr::from_ptr(files).to_str().map_err(|e| e.to_string())?;
        let links = Arc::new(
            ServerLinks::new(&Path::new(directory).join("vnt-device-id"))
                .map_err(|e| e.to_string())?,
        );
        let callbacks = Arc::new(NativeCallbacks {
            table,
            closed: AtomicBool::new(false),
            armed: AtomicBool::new(false),
        });
        let platform = Arc::new(Platform {
            callbacks: callbacks.clone(),
            audio: audio::Audio::new(),
            epoch: AtomicU64::new(0),
            events: Mutex::new(None),
            stats: Mutex::new(json!({})),
            needs_keyframe: AtomicBool::new(true),
            visible: AtomicBool::new(true),
        });
        let _runtime = runtime().enter();
        let controller = Controller::new(
            links,
            Arc::new(Adapter(platform.clone())),
            callbacks.clone(),
        );
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        registry().lock().unwrap().insert(
            id,
            Arc::new(Owner {
                controller,
                platform,
            }),
        );
        callbacks.armed.store(true, Ordering::Release);
        Ok(id)
    })
}
#[no_mangle]
pub extern "C" fn vnt_mobile_close(handle: u64) {
    guard(|| {
        if let Some(owner) = registry().lock().unwrap().remove(&handle) {
            owner
                .platform
                .callbacks
                .closed
                .store(true, Ordering::Release);
            owner.controller.close();
        }
        Ok(())
    });
}
/// # Safety
/// Data points to length readable UTF-8 bytes for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_command(handle: u64, data: *const u8, length: usize) -> u8 {
    guard(|| {
        lookup(handle)?
            .controller
            .command_json(text(data, length)?)?;
        Ok(1)
    })
}
/// # Safety
/// Data points to length readable bytes containing up to 64 input records.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_input(
    handle: u64,
    epoch: u64,
    stream: u32,
    generation: u32,
    revision: u64,
    data: *const u8,
    length: usize,
) -> u8 {
    guard(|| {
        lookup(handle)?.controller.input(
            epoch,
            ScreenInputTarget {
                stream_id: stream,
                generation,
                revision,
            },
            bytes(data, length, 64 * 24)?,
        )?;
        Ok(1)
    })
}
/// # Safety
/// Out is null or points to capacity writable bytes. Return size includes NUL.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_snapshot(handle: u64, out: *mut u8, capacity: usize) -> usize {
    guard(|| {
        Ok(copy_text(
            &lookup(handle)?.controller.snapshot_json(),
            out,
            capacity,
        ))
    })
}
/// # Safety
/// Out points to capacity writable bytes, at most 65536. Float32 stereo, 48 kHz.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_read_audio(
    handle: u64,
    out: *mut u8,
    capacity: usize,
) -> usize {
    guard(|| {
        if out.is_null() || capacity == 0 || capacity > 65536 {
            return Err("音频缓冲区无效".into());
        }
        Ok(lookup(handle)?
            .platform
            .audio
            .read(std::slice::from_raw_parts_mut(out, capacity)))
    })
}
/// # Safety
/// JSON points to length readable bytes containing render metrics, never pixels.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_render_state(
    handle: u64,
    epoch: u64,
    keyframe: u8,
    json: *const u8,
    length: usize,
) -> u8 {
    guard(|| {
        let owner = lookup(handle)?;
        if owner.platform.epoch.load(Ordering::Acquire) != epoch {
            return Err("会话已变化".into());
        }
        let value: Value = serde_json::from_str(text(json, length)?).map_err(|e| e.to_string())?;
        if !value.is_object() {
            return Err("渲染指标无效".into());
        }
        *owner.platform.stats.lock().unwrap() = value;
        owner
            .platform
            .needs_keyframe
            .store(keyframe != 0, Ordering::Release);
        Ok(1)
    })
}
/// # Safety
/// Name and reason are readable UTF-8 for the duration of the call.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_decoder_failed(
    handle: u64,
    epoch: u64,
    name: *const u8,
    name_length: usize,
    reason: *const u8,
    reason_length: usize,
) -> u8 {
    guard(|| {
        let owner = lookup(handle)?;
        if owner.platform.epoch.load(Ordering::Acquire) != epoch {
            return Err("会话已变化".into());
        }
        let event = owner.platform.events.lock().unwrap().clone();
        if let Some(event) = event {
            event.emit_json(
                "client://decoderFailed",
                json!({"name":text(name,name_length)?,"reason":text(reason,reason_length)?})
                    .to_string(),
            );
        }
        Ok(1)
    })
}
/// # Safety
/// Out is null or points to capacity writable bytes. Return size includes NUL.
#[no_mangle]
pub unsafe extern "C" fn vnt_mobile_last_error(out: *mut u8, capacity: usize) -> usize {
    ERROR.with(|e| copy_text(&e.borrow(), out, capacity))
}

#[cfg(test)]
mod tests {
    #[test]
    fn invalid_handles_and_empty_ffi_buffers_fail_without_dereference() {
        unsafe {
            assert_eq!(super::vnt_mobile_command(u64::MAX, std::ptr::null(), 0), 0);
            assert_eq!(
                super::vnt_mobile_snapshot(u64::MAX, std::ptr::null_mut(), 0),
                0
            );
            assert!(super::vnt_mobile_last_error(std::ptr::null_mut(), 0) > 1);
            assert_eq!(
                super::vnt_mobile_create(std::ptr::null(), std::ptr::null()),
                0
            );
        }
    }
}

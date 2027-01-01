//! JNI controller. Registry handles never expose pointers, and every session has an epoch.
mod audio;
mod decoder;
mod media;
mod queue;
use jni::{
    objects::{GlobalRef, JByteBuffer, JClass, JObject, JString, JValue},
    sys::{jint, jlong, jstring},
    JNIEnv, JavaVM,
};
use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex, OnceLock,
    },
};
use vnt_client::{platform::Outputs, ScreenInputTarget};
use vnt_link::ServerLinks;
use vnt_mobile::{
    platform::{DecoderChoice, NativePlatform},
    Controller as MobileController,
};
use vnt_proto::EventSink;
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static REGISTRY: OnceLock<Mutex<HashMap<i64, Arc<Controller>>>> = OnceLock::new();
static NEXT: AtomicI64 = AtomicI64::new(1);
fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vnt-io")
            .enable_all()
            .build()
            .expect("network runtime")
    })
}
fn registry() -> &'static Mutex<HashMap<i64, Arc<Controller>>> {
    REGISTRY.get_or_init(Default::default)
}
struct Callback {
    vm: JavaVM,
    object: Option<GlobalRef>,
    closed: AtomicBool,
}
impl EventSink for Callback {
    fn emit_json(&self, event: &str, payload: String) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut env) = self.vm.attach_current_thread() {
            let _ = env.with_local_frame(8, |env| -> jni::errors::Result<()> {
                let event = env.new_string(event)?;
                let payload = env.new_string(payload)?;
                env.call_method(
                    self.object.as_ref().unwrap().as_obj(),
                    "onNativeEvent",
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    &[
                        JValue::Object(event.as_ref()),
                        JValue::Object(payload.as_ref()),
                    ],
                )?;
                Ok(())
            });
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
                log::error!("Android event callback threw");
            }
        }
    }
}
impl Drop for Callback {
    fn drop(&mut self) {
        if let Ok(_env) = self.vm.attach_current_thread() {
            drop(self.object.take());
        }
    }
}
struct Controller {
    mobile: Arc<MobileController>,
    callback: Arc<Callback>,
    renderer: Arc<media::Renderer>,
    audio: Arc<audio::Audio>,
}
struct Platform {
    renderer: Arc<media::Renderer>,
    audio: Arc<audio::Audio>,
}
impl NativePlatform for Platform {
    fn begin(&self, epoch: u64, choices: Vec<DecoderChoice>, events: Arc<dyn EventSink>) {
        self.renderer.begin(epoch, choices, events);
    }
    fn outputs(&self, epoch: u64) -> Outputs {
        Outputs {
            client_name: "VNTRemote Android".into(),
            media: Some(Arc::new(media::Sink {
                renderer: self.renderer.clone(),
                epoch,
            })),
            audio: Arc::new(audio::Factory(self.audio.clone())),
        }
    }
    fn end(&self) {
        self.renderer.end();
        self.audio.foreground(false);
    }
    fn foreground(&self, visible: bool) {
        self.renderer.foreground(visible);
        self.audio.foreground(visible);
    }
    fn reset(&self) {
        self.renderer.reset();
    }
    fn keyframe_needed(&self) -> bool {
        self.renderer.keyframe_needed()
    }
    fn stats(&self) -> serde_json::Value {
        self.renderer.stats()
    }
}
fn lookup(handle: i64) -> Result<Arc<Controller>, String> {
    registry()
        .lock()
        .unwrap()
        .get(&handle)
        .cloned()
        .ok_or_else(|| "控制器句柄已失效".into())
}
fn guarded<T: Default>(env: &mut JNIEnv, f: impl FnOnce(&mut JNIEnv) -> Result<T, String>) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(env))) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            let _ = env.throw_new("java/lang/IllegalStateException", e);
            T::default()
        }
        Err(_) => {
            let _ = env.throw_new("java/lang/IllegalStateException", "原生控制器发生错误");
            T::default()
        }
    }
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeCreate(
    mut env: JNIEnv,
    _: JClass,
    callback: JObject,
    files: JString,
    sdk: jint,
) -> jlong {
    guarded(&mut env, |env| {
        #[cfg(target_os = "android")]
        android_logger::init_once(
            android_logger::Config::default()
                .with_tag("VNTRemote")
                .with_max_level(log::LevelFilter::Info),
        );
        let files: String = env.get_string(&files).map_err(|e| e.to_string())?.into();
        let links = Arc::new(
            ServerLinks::new(&Path::new(&files).join("vnt-device-id"))
                .map_err(|e| e.to_string())?,
        );
        let callback = Arc::new(Callback {
            vm: env.get_java_vm().map_err(|e| e.to_string())?,
            object: Some(env.new_global_ref(callback).map_err(|e| e.to_string())?),
            closed: AtomicBool::new(false),
        });
        let renderer = media::Renderer::new(sdk as u32);
        let audio = audio::Audio::new();
        let platform = Arc::new(Platform {
            renderer: renderer.clone(),
            audio: audio.clone(),
        });
        let _runtime = runtime().enter();
        let mobile = MobileController::new(links, platform, callback.clone());
        let owner = Arc::new(Controller {
            mobile,
            callback,
            renderer,
            audio,
        });
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        registry().lock().unwrap().insert(id, owner);
        Ok(id)
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeCommand(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
    command: JString,
) {
    guarded(&mut env, |env| {
        let text: String = env.get_string(&command).map_err(|e| e.to_string())?.into();
        lookup(handle)?.mobile.command_json(&text)
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeSnapshot(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
) -> jstring {
    guarded(&mut env, |env| {
        env.new_string(lookup(handle)?.mobile.snapshot_json())
            .map(|value| value.into_raw())
            .map_err(|e| e.to_string())
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeDestroy(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
) {
    guarded(&mut env, |_| {
        if let Some(owner) = registry().lock().unwrap().remove(&handle) {
            owner.callback.closed.store(true, Ordering::Release);
            owner.mobile.close();
        }
        Ok(())
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeSurface(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
    surface: JObject,
) {
    guarded(&mut env, |env| {
        let owner = lookup(handle)?;
        #[cfg(target_os = "android")]
        {
            let window = if surface.is_null() {
                None
            } else {
                let pointer = unsafe {
                    ndk_sys::ANativeWindow_fromSurface(
                        env.get_raw().cast(),
                        surface.as_raw().cast(),
                    )
                };
                if pointer.is_null() {
                    return Err("Surface 已失效".into());
                }
                Some(media::Window(pointer))
            };
            owner.renderer.surface(window);
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (env, surface, &owner.renderer);
        }
        Ok(())
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeReadAudio(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
    buffer: JByteBuffer,
) -> jint {
    guarded(&mut env, |env| {
        let owner = lookup(handle)?;
        let ptr = env
            .get_direct_buffer_address(&buffer)
            .map_err(|e| e.to_string())?;
        let len = env
            .get_direct_buffer_capacity(&buffer)
            .map_err(|e| e.to_string())?;
        if len > 65536 {
            return Err("音频缓冲区过大".into());
        }
        let out = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        Ok(owner.audio.read(out) as i32)
    })
}
#[no_mangle]
pub extern "system" fn Java_com_rustvnt_remote_NativeBridge_nativeInput(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
    epoch: jlong,
    stream: jint,
    generation: jint,
    revision: jlong,
    buffer: JByteBuffer,
    count: jint,
) {
    guarded(&mut env, |env| {
        let owner = lookup(handle)?;
        if !(1..=64).contains(&count) {
            return Err("输入批次无效".into());
        }
        let ptr = env
            .get_direct_buffer_address(&buffer)
            .map_err(|e| e.to_string())?;
        let len = env
            .get_direct_buffer_capacity(&buffer)
            .map_err(|e| e.to_string())?;
        if len < (count as usize) * 24 {
            return Err("输入缓冲区不足".into());
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr, count as usize * 24) };
        owner.mobile.input(
            epoch as u64,
            ScreenInputTarget {
                stream_id: stream as u32,
                generation: generation as u32,
                revision: revision as u64,
            },
            bytes,
        )
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn stale_handles_are_rejected() {
        assert!(super::lookup(i64::MAX).is_err());
    }
}

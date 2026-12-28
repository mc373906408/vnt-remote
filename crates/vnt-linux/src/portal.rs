//! The server owns the authorization. Capture and input workers can only borrow it.
use super::{Monitor, NativeFrame, ScreenInfo};
use anyhow::{ensure, Context, Result};
use ashpd::desktop::{
    clipboard::{Clipboard, SetSelectionOptions},
    remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{
        CursorMode, IsScreencastSession, Screencast, SelectSourcesOptions, SourceType, Stream,
    },
    Session,
};
use ashpd::zvariant::{ObjectPath, Value};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    ffi::c_void,
    io::{self, Read, Write},
    os::fd::{IntoRawFd, OwnedFd},
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

unsafe extern "C" {
    fn vnt_pw_open(fd: i32, node: u32, dma: bool) -> *mut c_void;
    fn vnt_pw_close(video: *mut c_void);
    fn vnt_pw_size(video: *mut c_void, width: *mut u32, height: *mut u32) -> bool;
    fn vnt_pw_read(
        video: *mut c_void,
        frame: *mut *mut c_void,
        last: *mut u64,
        width: *mut u32,
        height: *mut u32,
        fourcc: *mut u32,
        dma: *mut bool,
    ) -> i32;
    fn vnt_pw_request_shared_memory(video: *mut c_void);
    fn vnt_pw_cursor(video: *mut c_void, meta: *mut i32, pixels: *mut u32, capacity: usize)
        -> bool;
}
#[derive(Debug)]
pub(crate) struct Video(NonNull<c_void>);
// PipeWire owns the loop thread. Its callbacks and these accessors share a native mutex.
unsafe impl Send for Video {}
unsafe impl Sync for Video {}
impl Drop for Video {
    fn drop(&mut self) {
        unsafe { vnt_pw_close(self.0.as_ptr()) }
    }
}
impl Video {
    pub(crate) fn request_shared_memory(&self) {
        unsafe { vnt_pw_request_shared_memory(self.0.as_ptr()) }
    }
}
struct Source {
    node: u32,
    position: (i32, i32),
    logical: Option<(i32, i32)>,
    video: Arc<Video>,
}
struct Input {
    node: u32,
    kind: i32,
    a: i32,
    b: i32,
    done: std::sync::mpsc::SyncSender<Result<(), String>>,
}
struct Text {
    pending: mpsc::Sender<(String, std::sync::mpsc::SyncSender<bool>)>,
    value: Mutex<Option<String>>,
}
struct Shared {
    sources: Vec<Source>,
    embedded: bool,
    active: AtomicBool,
    ended: tokio::sync::watch::Sender<bool>,
    input: Option<mpsc::Sender<Input>>,
    text: Option<Arc<Text>>,
}
static CURRENT: Mutex<Weak<Shared>> = Mutex::new(Weak::new());
static START: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Wayland 屏幕共享尚未授权或已撤销",
    )
}
fn current() -> io::Result<Arc<Shared>> {
    CURRENT
        .lock()
        .unwrap()
        .upgrade()
        .filter(|s| s.active.load(Ordering::Acquire))
        .ok_or_else(denied)
}
pub fn permissions() -> (bool, bool) {
    current()
        .map(|shared| (shared.input.is_some(), shared.text.is_some()))
        .unwrap_or_default()
}
pub struct Grant {
    shared: Arc<Shared>,
    close: Option<oneshot::Sender<()>>,
}
impl Grant {
    pub fn revoked(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shared.ended.subscribe()
    }
    pub fn control(&self) -> bool {
        self.shared.input.is_some()
    }
    pub fn clipboard(&self) -> bool {
        self.shared.text.is_some()
    }
    pub fn active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire)
    }
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.shared.revoke();
        if let Some(close) = self.close.take() {
            let _ = close.send(());
        }
    }
}

impl Shared {
    fn revoke(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            self.ended.send_replace(true);
        }
    }
}

pub async fn authorize(control: bool, clipboard: bool) -> Result<Grant> {
    let _lock = START.lock().await;
    ensure!(current().is_err(), "当前图形会话正在共享");
    let cast = Screencast::new()
        .await
        .context("ScreenCast Portal 不可用")?;
    let modes = cast.available_cursor_modes().await?;
    let mode = if modes.contains(CursorMode::Metadata) {
        CursorMode::Metadata
    } else if modes.contains(CursorMode::Embedded) {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };
    let options = SelectSourcesOptions::default()
        .set_multiple(true)
        .set_sources(Some(SourceType::Monitor.into()))
        .set_cursor_mode(mode);
    let embedded = mode == CursorMode::Embedded;
    let grant = if control {
        let remote = RemoteDesktop::new()
            .await
            .context("RemoteDesktop Portal 不可用")?;
        let session = Arc::new(remote.create_session(Default::default()).await?);
        let devices = DeviceType::Keyboard | DeviceType::Pointer;
        remote
            .select_devices(
                &session,
                SelectDevicesOptions::default().set_devices(devices),
            )
            .await?
            .response()?;
        cast.select_sources(&session, options).await?.response()?;
        let clip = if clipboard {
            Clipboard::new().await.ok()
        } else {
            None
        };
        let clip = if let Some(c) = clip {
            c.request(&session, Default::default())
                .await
                .ok()
                .map(|_| c)
        } else {
            None
        };
        let response = remote
            .start(&session, None, Default::default())
            .await?
            .response()?;
        let sources = open_streams(&cast, &session, response.streams()).await?;
        let (tx, rx) = mpsc::channel(32);
        let granted = response.devices().contains(devices);
        let text = if let Some(clip) = clip.filter(|_| granted && response.is_clipboard_enabled()) {
            Some(start_clipboard(clip, session.clone()).await?)
        } else {
            None
        };
        let grant = retain(
            session.clone(),
            sources,
            embedded,
            granted.then_some(tx),
            text,
        )
        .await?;
        if granted {
            tokio::spawn(input_loop(
                remote,
                session,
                rx,
                Arc::downgrade(&grant.shared),
            ));
        }
        grant
    } else {
        let session = Arc::new(cast.create_session(Default::default()).await?);
        cast.select_sources(&session, options).await?.response()?;
        let response = cast
            .start(&session, None, Default::default())
            .await?
            .response()?;
        let sources = open_streams(&cast, &session, response.streams()).await?;
        retain(session, sources, embedded, None, None).await?
    };
    *CURRENT.lock().unwrap() = Arc::downgrade(&grant.shared);
    Ok(grant)
}
async fn open_streams<T: IsScreencastSession>(
    cast: &Screencast,
    session: &Session<T>,
    streams: &[Stream],
) -> Result<Vec<Source>> {
    ensure!(!streams.is_empty(), "未授权任何屏幕");
    let mut sources = Vec::new();
    for stream in streams {
        let node = stream.pipe_wire_node_id();
        let mut video = None;
        for dma in [true, false] {
            let fd = cast
                .open_pipe_wire_remote(session, Default::default())
                .await?;
            video = tokio::task::spawn_blocking(move || {
                NonNull::new(unsafe { vnt_pw_open(fd.into_raw_fd(), node, dma) }).map(Video)
            })
            .await?;
            if video.is_some() {
                break;
            }
        }
        sources.push(Source {
            node,
            position: stream.position().unwrap_or_default(),
            logical: stream.size(),
            video: Arc::new(video.context("PipeWire 未交付有效桌面帧")?),
        });
    }
    Ok(sources)
}
async fn retain<T: IsScreencastSession + Send + Sync + 'static>(
    session: Arc<Session<T>>,
    sources: Vec<Source>,
    embedded: bool,
    input: Option<mpsc::Sender<Input>>,
    text: Option<Arc<Text>>,
) -> Result<Grant> {
    let shared = Arc::new(Shared {
        sources,
        embedded,
        active: true.into(),
        input,
        text,
        ended: tokio::sync::watch::channel(false).0,
    });
    let weak = Arc::downgrade(&shared);
    let (tx, rx) = oneshot::channel();
    let (ready, started) = oneshot::channel();
    tokio::spawn(async move {
        let Ok(mut closed) = session.receive_closed().await else {
            let _ = session.close().await;
            return;
        };
        let _ = ready.send(());
        tokio::select! {
            _=rx=>{let _=session.close().await;},
            _=closed.next()=>{},
            _=wait_for_removed_source(&weak)=>{let _=session.close().await;}
        }
        if let Some(access) = weak.upgrade() {
            access.revoke();
        }
    });
    started.await.context("无法监听 Portal 会话关闭")?;
    Ok(Grant {
        shared,
        close: Some(tx),
    })
}

// Some compositors withdraw the PipeWire node before reporting Session.Closed.
async fn wait_for_removed_source(access: &Weak<Shared>) {
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Some(shared) = access.upgrade() else {
            return;
        };
        if shared.sources.iter().any(|source| source.size().is_err()) {
            shared.revoke();
            return;
        }
    }
}
impl Source {
    fn size(&self) -> io::Result<(u32, u32)> {
        let (mut w, mut h) = (0, 0);
        if unsafe { vnt_pw_size(self.video.0.as_ptr(), &mut w, &mut h) } {
            Ok((w, h))
        } else {
            Err(denied())
        }
    }
}
pub(super) fn monitors() -> io::Result<Vec<Monitor>> {
    let access = current()?;
    access
        .sources
        .iter()
        .enumerate()
        .map(|(index, s)| {
            let (width, height) = s.size()?;
            let (x, y) = s.position;
            let mut info = ScreenInfo {
                x,
                y,
                width,
                height,
                primary: (index == 0).into(),
                name: [0; 256],
            };
            for (to, from) in info
                .name
                .iter_mut()
                .zip(format!("Wayland-{}", s.node).bytes())
            {
                *to = from as _;
            }
            Ok(Monitor {
                index: index as u32,
                info,
                source: Some(Binding {
                    node: s.node,
                    access: Arc::downgrade(&access),
                }),
            })
        })
        .collect()
}
#[derive(Clone)]
pub(super) struct Binding {
    node: u32,
    access: Weak<Shared>,
}
impl Binding {
    fn access(&self) -> io::Result<Arc<Shared>> {
        self.access
            .upgrade()
            .filter(|s| s.active.load(Ordering::Acquire))
            .ok_or_else(denied)
    }
    fn source<'a>(&self, shared: &'a Shared) -> io::Result<&'a Source> {
        shared
            .sources
            .iter()
            .find(|s| s.node == self.node)
            .ok_or_else(denied)
    }
    pub fn embedded(&self) -> bool {
        self.access().is_ok_and(|s| s.embedded)
    }
    pub fn read(&self, size: (u32, u32), last: &mut u64) -> io::Result<NativeFrame> {
        let access = self.access()?;
        let src = self.source(&access)?;
        if src.size()? != size {
            return Err(io::Error::other("PipeWire 显示模式已变化"));
        }
        let mut handle = std::ptr::null_mut();
        let (mut width, mut height, mut fourcc) = (0, 0, 0);
        let mut dma = false;
        let rc = unsafe {
            vnt_pw_read(
                src.video.0.as_ptr(),
                &mut handle,
                last,
                &mut width,
                &mut height,
                &mut fourcc,
                &mut dma,
            )
        };
        if rc < 0 {
            // A resize can change the native buffer size between the two calls.
            if src.size().is_err() {
                access.revoke();
            }
            return Err(denied());
        }
        if rc == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let handle = NonNull::new(handle).ok_or_else(denied)?;
        let frame = NativeFrame::new(
            handle,
            Arc::downgrade(&src.video),
            (width, height),
            dma,
            fourcc,
        );
        if !access.active.load(Ordering::Acquire) {
            return Err(denied());
        }
        if (width, height) != size {
            return Err(io::Error::other("PipeWire 显示模式已变化"));
        }
        Ok(frame)
    }
    pub fn cursor(&self, meta: &mut [i32; 7], pixels: &mut [u32]) -> bool {
        let Ok(access) = self.access() else {
            return false;
        };
        let Ok(src) = self.source(&access) else {
            return false;
        };
        unsafe {
            vnt_pw_cursor(
                src.video.0.as_ptr(),
                meta.as_mut_ptr(),
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        }
    }
    pub fn send(&self, kind: i32, a: i32, b: i32) -> io::Result<()> {
        let access = self.access()?;
        let tx = access.input.as_ref().ok_or_else(denied)?;
        let (done, rx) = std::sync::mpsc::sync_channel(1);
        tx.try_send(Input {
            node: self.node,
            kind,
            a,
            b,
            done,
        })
        .map_err(|_| denied())?;
        rx.recv_timeout(Duration::from_millis(500))
            .map_err(|_| denied())?
            .map_err(io::Error::other)
    }
}
async fn input_loop(
    remote: RemoteDesktop,
    session: Arc<Session<RemoteDesktop>>,
    mut rx: mpsc::Receiver<Input>,
    access: Weak<Shared>,
) {
    while let Some(request) = rx.recv().await {
        let Some(shared) = access
            .upgrade()
            .filter(|s| s.active.load(Ordering::Acquire))
        else {
            break;
        };
        let result = tokio::time::timeout(
            Duration::from_millis(400),
            inject(&remote, &session, &request, &shared),
        )
        .await;
        let _ = request.done.send(match result {
            Ok(r) => r.map_err(|e| e.to_string()),
            Err(_) => Err("Portal 输入超时".into()),
        });
    }
}
async fn inject(
    remote: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    event: &Input,
    access: &Shared,
) -> Result<()> {
    let Input {
        kind, a, b, node, ..
    } = *event;
    let source = access
        .sources
        .iter()
        .find(|s| s.node == node)
        .context("屏幕已移除")?;
    let state = if b == 0 {
        KeyState::Released
    } else {
        KeyState::Pressed
    };
    match kind {
        0 => {
            let (w, h) = source.size()?;
            let (lw, lh) = source.logical.unwrap_or((w as i32, h as i32));
            let x = (a - source.position.0) as f64 * lw as f64 / w as f64;
            let y = (b - source.position.1) as f64 * lh as f64 / h as f64;
            remote
                .notify_pointer_motion_absolute(session, node, x, y, Default::default())
                .await?;
        }
        1 => {
            remote
                .notify_pointer_motion(session, a.into(), b.into(), Default::default())
                .await?
        }
        2 if (4..=7).contains(&a) => {
            if b != 0 {
                remote
                    .notify_pointer_axis_discrete(
                        session,
                        if a <= 5 {
                            Axis::Vertical
                        } else {
                            Axis::Horizontal
                        },
                        if a == 4 || a == 6 { -1 } else { 1 },
                        Default::default(),
                    )
                    .await?;
            }
        }
        2 => {
            remote
                .notify_pointer_button(
                    session,
                    match a {
                        1 => 272,
                        2 => 274,
                        3 => 273,
                        8 => 275,
                        9 => 276,
                        _ => anyhow::bail!("未知鼠标按钮"),
                    },
                    state,
                    Default::default(),
                )
                .await?
        }
        3 => {
            remote
                .notify_keyboard_keycode(session, a, state, Default::default())
                .await?
        }
        _ => anyhow::bail!("未知输入类型"),
    }
    Ok(())
}

const MIME: &[&str] = &["text/plain;charset=utf-8", "text/plain"];

fn clipboard_mime(types: &Value<'_>) -> Option<&'static str> {
    // GNOME 46 wraps the string array in a one-field D-Bus structure.
    let array = match types {
        Value::Array(array) => array,
        Value::Structure(wrapper) => match wrapper.fields() {
            [Value::Array(array)] => array,
            _ => return None,
        },
        _ => return None,
    };
    MIME.iter().copied().find(|mime| {
        array
            .inner()
            .iter()
            .any(|value| matches!(value, Value::Str(name) if name.as_str() == *mime))
    })
}

async fn start_clipboard(
    clip: Clipboard,
    session: Arc<Session<RemoteDesktop>>,
) -> Result<Arc<Text>> {
    // ashpd serializes Session as its D-Bus object path. Signals multiplex
    // sessions and a late transfer must never see another grant's clipboard.
    let session_path = serde_json::to_value(session.as_ref())?;
    let (ready, started) = oneshot::channel();
    let (pending, mut rx) = mpsc::channel(4);
    let text = Arc::new(Text {
        pending,
        value: Mutex::new(None),
    });
    let weak = Arc::downgrade(&text);
    tokio::spawn(async move {
        let Ok(transfers) = clip.receive_selection_transfer::<RemoteDesktop>().await else {
            return;
        };
        // ashpd's typed stream discards the entire notification for (as).
        let Ok(changes) = clip.receive_signal("SelectionOwnerChanged").await else {
            return;
        };
        tokio::pin!(transfers, changes);
        let _ = ready.send(());
        let mut owned = None;
        loop {
            tokio::select! {
                request=rx.recv()=>{
                    let Some((value,done))=request else{break;};
                    let ok=clip.set_selection(&session,SetSelectionOptions::default().set_mime_types(MIME)).await.is_ok();
                    if ok {owned=Some(value.clone());if let Some(s)=weak.upgrade(){*s.value.lock().unwrap()=Some(value);}}
                    let _=done.send(ok);
                }
                event=changes.next()=>{
                    let Some(message) = event else { break };
                    let body = message.body();
                    let Ok((source, owner)) = body.deserialize::<(ObjectPath<'_>, HashMap<&str, Value<'_>>)>() else {
                        continue;
                    };
                    if session_path.as_str() != Some(source.as_str())
                        || matches!(owner.get("session_is_owner"), Some(Value::Bool(true))) {
                        continue;
                    }
                    owned=None;
                    let mut value=None;
                    if let Some(mime) = owner.get("mime_types").and_then(clipboard_mime) {
                        if let Ok(fd)=clip.selection_read(&session,mime).await{
                            let read=tokio::task::spawn_blocking(move ||{
                                let mut value=String::new();
                                std::fs::File::from(OwnedFd::from(fd)).take(vnt_proto::control::MAX_CLIPBOARD_TEXT as u64+1).read_to_string(&mut value).ok()?;
                                (value.len()<=vnt_proto::control::MAX_CLIPBOARD_TEXT).then_some(value)
                            });
                            value=read.await.ok().flatten();
                        }
                    }
                    if let Some(s)=weak.upgrade(){*s.value.lock().unwrap()=value;}
                }
                event=transfers.next()=>{
                    let Some((source,mime,serial))=event else{break;};
                    if serde_json::to_value(&source).ok().as_ref()!=Some(&session_path){continue;}
                    let mut success=false;
                    if let Some(value)=owned.clone().filter(|_|MIME.contains(&mime.as_str())){
                        if let Ok(fd)=clip.selection_write(&session,serial).await{
                            success=tokio::task::spawn_blocking(move||std::fs::File::from(OwnedFd::from(fd)).write_all(value.as_bytes()).is_ok()).await.unwrap_or(false);
                        }
                    }
                    let _=clip.selection_write_done(&session,serial,success).await;
                }
            }
        }
    });
    started.await.context("无法监听 Portal 剪贴板")?;
    Ok(text)
}
pub fn clipboard_read() -> Option<io::Result<Option<String>>> {
    let shared = CURRENT.lock().unwrap().upgrade()?;
    let Some(text) = shared
        .text
        .as_ref()
        .filter(|_| shared.active.load(Ordering::Acquire))
    else {
        return Some(Err(denied()));
    };
    let value = text.value.lock().unwrap().clone();
    Some(Ok(value))
}
pub fn clipboard_write(text: &str) -> Option<io::Result<()>> {
    let shared = CURRENT.lock().unwrap().upgrade()?;
    let Some(clip) = shared
        .text
        .as_ref()
        .filter(|_| shared.active.load(Ordering::Acquire))
    else {
        return Some(Err(denied()));
    };
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let ok = clip.pending.try_send((text.to_owned(), tx)).is_ok()
        && rx.recv_timeout(Duration::from_secs(2)) == Ok(true);
    Some(if ok { Ok(()) } else { Err(denied()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_text_accepts_plain_and_gnome_mime_lists() {
        let types = vec!["image/png", "text/plain", "text/plain;charset=utf-8"];
        assert_eq!(clipboard_mime(&Value::from(types.clone())), Some(MIME[0]));
        assert_eq!(clipboard_mime(&Value::from((types,))), Some(MIME[0]));
        assert_eq!(
            clipboard_mime(&Value::from(vec!["text/plain"])),
            Some(MIME[1])
        );
        assert_eq!(clipboard_mime(&Value::from(vec!["image/png"])), None);
        assert_eq!(clipboard_mime(&Value::from("text/plain")), None);
    }
}

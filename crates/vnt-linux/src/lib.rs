//! Linux display session shared by the host capture, cursor and input workers.
#![cfg(target_os = "linux")]
use std::{
    ffi::{c_char, c_void, CStr, CString},
    io,
    ptr::NonNull,
};
use vnt_proto::pb;
pub mod portal;
mod video_frame;
pub mod virtual_monitor;
pub use arboard::{Clipboard, Error as ClipboardError};
pub use video_frame::{DmaBuf, NativeFrame};

#[repr(C)]
#[derive(Clone, Copy)]
struct ScreenInfo {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    primary: u32,
    name: [c_char; 256],
}
unsafe extern "C" {
    fn vnt_x_monitors(out: *mut ScreenInfo, capacity: i32) -> i32;
    fn vnt_x_open(screen: *const ScreenInfo) -> *mut c_void;
    fn vnt_x_read(capture: *mut c_void, dest: *mut u8, bytes: usize) -> bool;
    fn vnt_x_close(capture: *mut c_void);
    fn vnt_x_input_open() -> *mut c_void;
    fn vnt_x_input(handle: *mut c_void, kind: i32, a: i32, b: i32) -> bool;
    fn vnt_x_input_close(handle: *mut c_void);
    fn vnt_x_cursor(meta: *mut i32, pixels: *mut u32, capacity: usize) -> bool;
    fn vnt_linux_secret(
        account: *const c_char,
        password: *const c_char,
        delete: bool,
    ) -> *mut c_char;
    fn secret_password_free(value: *mut c_char);
}

pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland")
}

#[derive(Clone)]
pub struct Monitor {
    index: u32,
    info: ScreenInfo,
    source: Option<portal::Binding>,
}
impl Monitor {
    pub fn all() -> io::Result<Vec<Self>> {
        if wayland() {
            return portal::monitors();
        }
        let mut list = [ScreenInfo {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            primary: 0,
            name: [0; 256],
        }; 64];
        let len = unsafe { vnt_x_monitors(list.as_mut_ptr(), list.len() as i32) };
        if len <= 0 {
            return Err(io::Error::other("无法连接 X11 桌面"));
        }
        Ok(list[..len as usize]
            .iter()
            .enumerate()
            .map(|(index, &info)| Self {
                index: index as u32,
                info,
                source: None,
            })
            .collect())
    }
    pub fn primary() -> io::Result<Self> {
        let list = Self::all()?;
        list.iter()
            .find(|m| m.info.primary != 0)
            .or(list.first())
            .cloned()
            .ok_or_else(|| io::Error::other("未找到主屏幕"))
    }
    pub fn from_index(index: u32) -> io::Result<Self> {
        Self::all()?
            .into_iter()
            .find(|m| m.index == index)
            .ok_or_else(|| io::Error::other("屏幕已移除"))
    }
    pub fn named(name: &str) -> io::Result<Self> {
        Self::all()?
            .into_iter()
            .find(|m| m.name() == name)
            .ok_or_else(|| io::Error::other("屏幕已移除"))
    }
    pub fn index(&self) -> u32 {
        self.index
    }
    pub fn size(&self) -> io::Result<(u32, u32)> {
        Ok((self.info.width, self.info.height))
    }
    pub fn origin(&self) -> (i32, i32) {
        (self.info.x, self.info.y)
    }
    fn name(&self) -> String {
        unsafe { CStr::from_ptr(self.info.name.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }
    pub fn device_name(&self) -> io::Result<String> {
        Ok(self.name())
    }
}

pub struct ScreenGrabber {
    handle: Option<NonNull<c_void>>,
    last: u64,
    monitor: Monitor,
    check_at: std::time::Instant,
}
impl ScreenGrabber {
    pub fn new(monitor: &Monitor) -> io::Result<Self> {
        let handle = if monitor.source.is_some() {
            None
        } else {
            Some(
                NonNull::new(unsafe { vnt_x_open(&monitor.info) })
                    .ok_or_else(|| io::Error::other("无法采集 X11 屏幕，要求 32 位 BGRX"))?,
            )
        };
        Ok(Self {
            handle,
            last: 0,
            monitor: monitor.clone(),
            check_at: std::time::Instant::now(),
        })
    }
    pub fn request_snapshot(&mut self) {
        self.last = 0;
    }
    pub fn cursor_embedded(&self) -> bool {
        self.monitor.source.as_ref().is_some_and(|s| s.embedded())
    }
    pub fn next_native_frame(&mut self) -> io::Result<Option<std::sync::Arc<NativeFrame>>> {
        self.monitor.source.as_ref().map_or(Ok(None), |source| {
            source
                .read(self.monitor.size()?, &mut self.last)
                .map(std::sync::Arc::new)
                .map(Some)
        })
    }
    pub fn read(&mut self, output: &mut [u8]) -> io::Result<(usize, u32, u32)> {
        if let Some(frame) = self.next_native_frame()? {
            let pixels = frame.cpu_pixels()?;
            if pixels.len() != output.len() {
                return Err(io::Error::other("PipeWire 画面尺寸已变化"));
            }
            output.copy_from_slice(pixels);
            return Ok((pixels.len(), frame.width, frame.height));
        }
        if self.check_at.elapsed() >= std::time::Duration::from_millis(500) {
            let current = Monitor::from_index(self.monitor.index)?;
            if current.name() != self.monitor.name()
                || current.origin() != self.monitor.origin()
                || current.size()? != self.monitor.size()?
            {
                return Err(io::Error::other("X11 显示模式已变化"));
            }
            self.check_at = std::time::Instant::now();
        }
        if !unsafe {
            vnt_x_read(
                self.handle.unwrap().as_ptr(),
                output.as_mut_ptr(),
                output.len(),
            )
        } {
            return Err(io::Error::other("X11 画面读取失败"));
        }
        let (width, height) = self.monitor.size()?;
        Ok((width as usize * height as usize * 4, width, height))
    }
}
impl Drop for ScreenGrabber {
    fn drop(&mut self) {
        if let Some(h) = self.handle {
            unsafe { vnt_x_close(h.as_ptr()) }
        }
    }
}

pub struct Input(Option<NonNull<c_void>>, Option<portal::Binding>);
// Each connection has a single owner, serialized by the injector mutex.
unsafe impl Send for Input {}
impl Input {
    pub fn open(monitor: &Monitor) -> io::Result<Self> {
        if let Some(source) = &monitor.source {
            return Ok(Self(None, Some(source.clone())));
        }
        NonNull::new(unsafe { vnt_x_input_open() })
            .map(|h| Self(Some(h), None))
            .ok_or_else(|| io::Error::other("XTest 或 XKB 不可用"))
    }
    pub fn send(&mut self, kind: i32, a: i32, b: i32) -> io::Result<()> {
        if let Some(source) = &self.1 {
            return source.send(kind, a, b);
        }
        if unsafe { vnt_x_input(self.0.unwrap().as_ptr(), kind, a, b) } {
            Ok(())
        } else {
            Err(io::Error::other("XTest 输入失败"))
        }
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            unsafe { vnt_x_input_close(h.as_ptr()) }
        }
    }
}

pub fn cursor(name: &str) -> Option<(Monitor, pb::CursorUpdate)> {
    use std::cell::RefCell;
    use std::time::Instant;
    thread_local! {
        static CURRENT:RefCell<Option<(Monitor,Instant)>>=const{RefCell::new(None)};
        static PIXELS:RefCell<Vec<u32>>=RefCell::new(vec![0;256*256]);
    }
    let monitor = CURRENT.with_borrow_mut(|cached| {
        if let Some((m, at)) = cached.as_ref() {
            if m.name() == name && at.elapsed().as_millis() < 500 {
                return Some(m.clone());
            }
        }
        let m = Monitor::named(name).ok()?;
        *cached = Some((m.clone(), Instant::now()));
        Some(m)
    })?;
    let mut meta = [0; 7];
    let rgba = PIXELS.with_borrow_mut(|pixels| {
        let available = match &monitor.source {
            Some(source) => source.cursor(&mut meta, pixels),
            None => unsafe { vnt_x_cursor(meta.as_mut_ptr(), pixels.as_mut_ptr(), pixels.len()) },
        };
        if !available {
            return None;
        }
        let mut rgba = Vec::with_capacity((meta[2] * meta[3] * 4) as usize);
        for pixel in &pixels[..(meta[2] * meta[3]) as usize] {
            let [a, r, g, b] = pixel.to_be_bytes();
            // XFixes reports premultiplied ARGB. The wire format is straight RGBA.
            let channel =
                |c: u8| ((c as u32 * 255 + a as u32 / 2) / a.max(1) as u32).min(255) as u8;
            rgba.extend_from_slice(&[channel(r), channel(g), channel(b), a]);
        }
        Some(rgba)
    })?;
    let [x, y, w, h, hx, hy, serial] = meta;
    let (x, y) = (x - monitor.info.x, y - monitor.info.y);
    let (source_width, source_height) = monitor.size().ok()?;
    let visible = (0..source_width as i32).contains(&x)
        && (0..source_height as i32).contains(&y)
        && rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 0);
    let shape_id = u64::from(serial as u32).max(1);
    Some((
        monitor,
        pb::CursorUpdate {
            x,
            y,
            source_width,
            source_height,
            visible,
            shape_id,
            shape: Some(pb::CursorShape {
                id: shape_id,
                width: w as u32,
                height: h as u32,
                hotspot_x: hx as u32,
                hotspot_y: hy as u32,
                rgba,
                invert: Vec::new(),
            }),
        },
    ))
}

pub fn secret(account: &str, password: Option<&str>, delete: bool) -> Result<String, String> {
    let account = CString::new(account).map_err(|_| "Secret Service 账户无效")?;
    let password = password
        .map(CString::new)
        .transpose()
        .map_err(|_| "密码无效")?;
    let raw = unsafe {
        vnt_linux_secret(
            account.as_ptr(),
            password.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            delete,
        )
    };
    if delete {
        return Ok(String::new());
    }
    if raw.is_null() {
        return Err("无法访问桌面 Secret Service".into());
    }
    let value = unsafe { CStr::from_ptr(raw) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| "Secret Service 数据无效".to_owned());
    unsafe { secret_password_free(raw) };
    value
}

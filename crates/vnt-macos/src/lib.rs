//! macOS system APIs behind a small C ABI. No native pointer crosses the wire.
#![cfg(target_os = "macos")]
use std::ffi::{c_char, c_void, CStr, CString};

unsafe extern "C" {
    fn vnt_json(op: i32, input: *const c_char) -> *mut c_char;
    fn vnt_free(pointer: *mut c_void);
    fn vnt_clipboard_image(
        bytes: *const u8,
        length: usize,
        sequence: u32,
        context: *const c_void,
        valid: extern "C" fn(*const c_void) -> bool,
    ) -> bool;
    fn vnt_stream_open(display: u32, audio: bool) -> *mut c_void;
    fn vnt_stream_close(stream: *mut c_void);
    fn vnt_stream_native(
        stream: *mut c_void,
        pixel: *mut *mut c_void,
        width: *mut u32,
        height: *mut u32,
        age_us: *mut u64,
    ) -> i32;
    fn vnt_pixel_release(pixel: *mut c_void);
    fn vnt_pixel_read(pixel: *mut c_void, output: *mut u8, capacity: usize) -> bool;
    fn vnt_stream_read(
        stream: *mut c_void,
        output: *mut u8,
        capacity: usize,
        width: *mut u32,
        height: *mut u32,
    ) -> isize;
    fn vnt_input(display: u32, kind: i32, a: f64, b: f64, down: bool) -> bool;
    fn vnt_encoder_open(
        hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        gop: u32,
        quality: u32,
    ) -> *mut c_void;
    fn vnt_encoder_close(encoder: *mut c_void);
    fn vnt_encoder_caps(encoder: *mut c_void) -> u32;
    fn vnt_encoder_bitrate(encoder: *mut c_void, bitrate: u32) -> i32;
    fn vnt_encoder_frame(
        encoder: *mut c_void,
        native: *mut c_void,
        pixels: *const u8,
        crop: *const u32,
        pts: u64,
        key: bool,
        output: *mut u8,
        capacity: usize,
        is_key: *mut bool,
        stages: *mut EncodeStages,
    ) -> isize;
    fn vnt_render_open(device: *const c_char) -> *mut c_void;
    fn vnt_render_close(render: *mut c_void);
    fn vnt_render_write(render: *mut c_void, samples: *const f32, count: usize) -> bool;
    fn vnt_keyboard_open(window: usize) -> *mut c_void;
    fn vnt_keyboard_close(keyboard: *mut c_void);
    fn vnt_keyboard_read(
        keyboard: *mut c_void,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    ) -> *mut c_char;
}
pub fn json(op: i32, input: &serde_json::Value) -> Result<serde_json::Value, String> {
    let input = CString::new(input.to_string()).map_err(|e| e.to_string())?;
    unsafe {
        let result = vnt_json(op, input.as_ptr());
        if result.is_null() {
            return Err("macOS 原生接口无响应".into());
        }
        let value = serde_json::from_slice::<serde_json::Value>(CStr::from_ptr(result).to_bytes());
        vnt_free(result.cast());
        let value = value.map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|e| e.as_str()) {
            return Err(error.into());
        }
        Ok(value)
    }
}
pub fn query(op: i32) -> Result<serde_json::Value, String> {
    json(op, &serde_json::Value::Null)
}
pub fn clipboard_image(png: &[u8], sequence: u32, valid: impl Fn() -> bool) -> Result<(), String> {
    extern "C" fn check<F: Fn() -> bool>(context: *const c_void) -> bool {
        // The synchronous C call cannot retain the callback or its borrowed context.
        let valid = unsafe { &*context.cast::<F>() };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(valid)).unwrap_or(false)
    }
    fn write<F: Fn() -> bool>(png: &[u8], sequence: u32, valid: &F) -> bool {
        unsafe {
            vnt_clipboard_image(
                png.as_ptr(),
                png.len(),
                sequence,
                (valid as *const F).cast(),
                check::<F>,
            )
        }
    }
    if png.len() > 32 * 1024 * 1024 {
        return Err("图片超过剪贴板上限".into());
    }
    if write(png, sequence, &valid) {
        Ok(())
    } else {
        Err("图片已取消、剪贴板已变化或写入失败".into())
    }
}
#[derive(Debug)]
pub struct NativeFrame {
    raw: std::ptr::NonNull<c_void>,
    pub width: u32,
    pub height: u32,
    pub captured_at: std::time::Instant,
    pixels: std::sync::OnceLock<Result<Vec<u8>, String>>,
}
// Immutable CVPixelBuffer leases may be read on any worker. CPU reads are cached once.
unsafe impl Send for NativeFrame {}
unsafe impl Sync for NativeFrame {}
impl Drop for NativeFrame {
    fn drop(&mut self) {
        unsafe { vnt_pixel_release(self.raw.as_ptr()) }
    }
}
impl NativeFrame {
    pub fn cpu_pixels(&self) -> Result<&[u8], String> {
        self.pixels
            .get_or_init(|| {
                let mut pixels = vec![0; self.width as usize * self.height as usize * 4];
                if unsafe { vnt_pixel_read(self.raw.as_ptr(), pixels.as_mut_ptr(), pixels.len()) } {
                    Ok(pixels)
                } else {
                    Err("无法回读原生采集帧".into())
                }
            })
            .as_deref()
            .map_err(Clone::clone)
    }
}
pub struct Stream(*mut c_void, bool);
impl Stream {
    pub fn open(display: u32, audio: bool) -> Result<Self, String> {
        let p = unsafe { vnt_stream_open(display, audio) };
        if p.is_null() {
            Err("无法启动屏幕/系统音频采集，请检查屏幕录制权限和显示器状态".into())
        } else {
            Ok(Self(p, audio))
        }
    }
    pub fn read(&mut self, output: &mut [u8]) -> Result<(usize, u32, u32), String> {
        if !self.1 {
            let Some(frame) = self.native_frame()? else {
                return Ok((0, 0, 0));
            };
            let pixels = frame.cpu_pixels()?;
            if pixels.len() > output.len() {
                return Err("采集尺寸变化或缓冲区不足".into());
            }
            output[..pixels.len()].copy_from_slice(pixels);
            return Ok((pixels.len(), frame.width, frame.height));
        }
        let (mut w, mut h) = (0, 0);
        let n =
            unsafe { vnt_stream_read(self.0, output.as_mut_ptr(), output.len(), &mut w, &mut h) };
        match n {
            -2 => Err("采集尺寸变化或缓冲区不足".into()),
            n if n < 0 => Err("采集已停止或设备不可用".into()),
            n => Ok((n as usize, w, h)),
        }
    }
    pub fn native_frame(&mut self) -> Result<Option<NativeFrame>, String> {
        let (mut raw, mut width, mut height) = (std::ptr::null_mut(), 0, 0);
        let mut age_us = 0;
        match unsafe { vnt_stream_native(self.0, &mut raw, &mut width, &mut height, &mut age_us) } {
            0 => Ok(None),
            1 => Ok(Some(NativeFrame {
                raw: std::ptr::NonNull::new(raw).ok_or("原生帧为空")?,
                width,
                height,
                captured_at: std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_micros(age_us))
                    .unwrap_or_else(std::time::Instant::now),
                pixels: Default::default(),
            })),
            _ => Err("采集已停止或设备不可用".into()),
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { vnt_stream_close(self.0) }
    }
}
pub fn input(display: u32, kind: i32, a: f64, b: f64, down: bool) -> Result<(), String> {
    if unsafe { vnt_input(display, kind, a, b, down) } {
        Ok(())
    } else {
        Err("无法注入输入，请检查辅助功能权限和显示器状态".into())
    }
}
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct EncodeStages {
    pub transfer_us: u64,
    pub transform_us: u64,
    pub codec_us: u64,
}
pub struct Encoder(*mut c_void, u32, u32);
// VTCompressionSession is serially accessed by its owning pipeline; callbacks finish before return.
unsafe impl Send for Encoder {}
impl Encoder {
    pub fn open(
        hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, String> {
        Self::configured(
            hevc,
            width,
            height,
            fps,
            bitrate,
            fps.saturating_mul(2).max(30),
            0,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn configured(
        hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        gop: u32,
        quality: u32,
    ) -> Result<Self, String> {
        let p = unsafe { vnt_encoder_open(hevc, width, height, fps, bitrate, gop, quality) };
        if p.is_null() {
            Err("VideoToolbox 硬件编码器不可用".into())
        } else {
            Ok(Self(p, width, height))
        }
    }
    pub fn capabilities(&self) -> u32 {
        unsafe { vnt_encoder_caps(self.0) }
    }
    pub fn set_bitrate(&mut self, bitrate: u32) -> bool {
        unsafe { vnt_encoder_bitrate(self.0, bitrate) == 1 }
    }
    pub fn frame(
        &mut self,
        pixels: &[u8],
        pts: u64,
        key: bool,
        out: &mut [u8],
    ) -> Result<(usize, bool), String> {
        if pixels.len() != self.1 as usize * self.2 as usize * 4 {
            return Err("BGRA 帧大小不匹配".into());
        }
        self.encode(None, pixels, [0, 0, self.1, self.2], pts, key, out)
            .map(|(n, k, _)| (n, k))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        native: Option<&NativeFrame>,
        pixels: &[u8],
        crop: [u32; 4],
        pts: u64,
        key: bool,
        out: &mut [u8],
    ) -> Result<(usize, bool, EncodeStages), String> {
        if native.is_none() && pixels.len() != self.1 as usize * self.2 as usize * 4 {
            return Err("BGRA 帧大小不匹配".into());
        }
        let mut is_key = false;
        let mut stages = EncodeStages::default();
        let n = unsafe {
            vnt_encoder_frame(
                self.0,
                native.map_or(std::ptr::null_mut(), |f| f.raw.as_ptr()),
                pixels.as_ptr(),
                crop.as_ptr(),
                pts,
                key,
                out.as_mut_ptr(),
                out.len(),
                &mut is_key,
                &mut stages,
            )
        };
        if n < 0 {
            Err("VideoToolbox 编码失败或帧超过上限".into())
        } else {
            Ok((n as usize, is_key, stages))
        }
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { vnt_encoder_close(self.0) }
    }
}
pub struct Render(*mut c_void);
impl Render {
    pub fn open(device: Option<&str>) -> Result<Self, String> {
        let device = CString::new(device.unwrap_or("")).map_err(|e| e.to_string())?;
        let p = unsafe { vnt_render_open(device.as_ptr()) };
        if p.is_null() {
            Err("无法打开音频播放设备".into())
        } else {
            Ok(Self(p))
        }
    }
    pub fn write(&mut self, samples: &[[f32; 2]]) -> Result<(), String> {
        if unsafe { vnt_render_write(self.0, samples.as_ptr().cast(), samples.len() * 2) } {
            Ok(())
        } else {
            Err("音频设备已断开".into())
        }
    }
}
impl Drop for Render {
    fn drop(&mut self) {
        unsafe { vnt_render_close(self.0) }
    }
}
pub struct Keyboard(*mut c_void);
// Native event delivery is marshalled to the main queue; reads are serialized by one worker.
unsafe impl Send for Keyboard {}
impl Keyboard {
    /// `window` must be a live NSWindow obtained from Tauri. The native object retains it.
    ///
    /// # Safety
    /// The address must point to an NSWindow in this process.
    pub unsafe fn open(window: usize) -> Result<Self, String> {
        let p = unsafe { vnt_keyboard_open(window) };
        if p.is_null() {
            Err("无法接管当前窗口键盘".into())
        } else {
            Ok(Self(p))
        }
    }
    pub fn read(&mut self, area: [i32; 4]) -> Result<serde_json::Value, String> {
        unsafe {
            let p = vnt_keyboard_read(self.0, area[0], area[1], area[2], area[3]);
            if p.is_null() {
                return Err("键盘接管已停止".into());
            }
            let result =
                serde_json::from_slice(CStr::from_ptr(p).to_bytes()).map_err(|e| e.to_string());
            vnt_free(p.cast());
            result
        }
    }
}
impl Drop for Keyboard {
    fn drop(&mut self) {
        unsafe { vnt_keyboard_close(self.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_queries_preserve_json_boolean_types() {
        let permissions = query(1).unwrap();
        assert!(permissions["screenRecording"].is_boolean());
        assert!(permissions["accessibility"].is_boolean());
        assert!(query(9).unwrap().is_boolean());
        for monitor in query(0).unwrap().as_array().unwrap() {
            assert!(monitor["primary"].is_boolean());
            assert!(monitor["width"].as_u64().unwrap() > 0);
            assert!(monitor["logicalWidth"].as_f64().unwrap() > 0.0);
        }
        for device in query(7).unwrap().as_array().unwrap() {
            assert!(device["isDefault"].is_boolean());
        }
    }

    #[test]
    #[ignore = "requires screen recording permission; captures real pixels in memory"]
    fn native_capture_and_encoding() {
        let monitors = query(0).unwrap();
        let monitor = monitors.as_array().unwrap().first().expect("display");
        let display = monitor["index"].as_u64().unwrap() as u32;
        let mut capture = Stream::open(display, false).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let frame = loop {
            if let Some(frame) = capture.native_frame().unwrap() {
                break frame;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "first frame timed out"
            );
        };
        assert!(frame.pixels.get().is_none());
        let crop = [16, 16, (frame.width - 32) & !1, (frame.height - 32) & !1];
        let mut encoder = Encoder::open(false, 640, 360, 60, 4000).unwrap();
        let mut packet = vec![0; 8 * 1024 * 1024];
        let (n, key, _) = encoder
            .encode(Some(&frame), &[], crop, 0, true, &mut packet)
            .unwrap();
        assert!(key && n > 4);
        assert_eq!(&packet[..4], &[0, 0, 0, 1]);
        assert!(
            frame.pixels.get().is_none(),
            "native encoding performed CPU readback"
        );
        drop(capture);
        // A consumer lease survives stream teardown and can still be read explicitly.
        assert_eq!(
            frame.cpu_pixels().unwrap().len(),
            frame.width as usize * frame.height as usize * 4
        );
    }
}

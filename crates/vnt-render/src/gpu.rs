//! Native D3D11 / Metal presentation with bounded frame ownership.
use crate::decoder::{Frame, FrameInfo};
use anyhow::{bail, Result};
use std::{
    collections::VecDeque,
    ffi::{c_char, c_void, CStr},
    ptr::NonNull,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub visible: bool,
}
#[repr(C)]
struct NativeViewport {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    window_width: u32,
    window_height: u32,
}
#[repr(C)]
struct NativeCursor {
    id: u64,
    width: u32,
    height: u32,
    rect: [f32; 4],
    rgba: *const u8,
    invert: *const u8,
}
impl From<&crate::cursor::Overlay> for NativeCursor {
    fn from(c: &crate::cursor::Overlay) -> Self {
        match c.shape.as_ref() {
            Some(s) => Self {
                id: s.id,
                width: s.width,
                height: s.height,
                rect: c.rect,
                rgba: s.rgba.as_ptr(),
                invert: if s.invert.is_empty() {
                    std::ptr::null()
                } else {
                    s.invert.as_ptr()
                },
            },
            None => Self {
                id: 0,
                width: 0,
                height: 0,
                rect: [0.; 4],
                rgba: std::ptr::null(),
                invert: std::ptr::null(),
            },
        }
    }
}
impl From<Viewport> for NativeViewport {
    fn from(v: Viewport) -> Self {
        Self {
            x: v.x,
            y: v.y,
            width: v.width,
            height: v.height,
            window_width: v.window_width,
            window_height: v.window_height,
        }
    }
}
unsafe extern "C" {
    fn vnt_gpu_create(error: *mut c_char, size: usize) -> *mut c_void;
    fn vnt_gpu_destroy(device: *mut c_void);
    fn vnt_gpu_lost(device: *mut c_void, invalidate: i32) -> i32;
    fn vnt_gpu_wait(device: *mut c_void, milliseconds: u32, error: *mut c_char, size: usize)
        -> i32;
    fn vnt_gpu_import(
        device: *mut c_void,
        frame: *const FrameInfo,
        error: *mut c_char,
        size: usize,
    ) -> i32;
    fn vnt_gpu_display_create(
        device: *mut c_void,
        window: *mut c_void,
        error: *mut c_char,
        size: usize,
    ) -> *mut c_void;
    fn vnt_gpu_display_destroy(display: *mut c_void);
    fn vnt_gpu_cursor(
        display: *mut c_void,
        cursor: *const NativeCursor,
        error: *mut c_char,
        size: usize,
    ) -> i32;
    fn vnt_gpu_prepare(
        display: *mut c_void,
        viewport: *const NativeViewport,
        error: *mut c_char,
        size: usize,
    ) -> i32;
    fn vnt_gpu_draw(
        display: *mut c_void,
        frame: *const FrameInfo,
        viewport: *const NativeViewport,
        error: *mut c_char,
        size: usize,
    ) -> u64;
    fn vnt_gpu_completed(display: *mut c_void, milliseconds: *mut f64) -> u64;
    #[cfg(test)]
    fn vnt_gpu_validation_pixels(
        device: *mut c_void,
        frame: *const FrameInfo,
        viewport: *const NativeViewport,
        cursor: *const NativeCursor,
        pixels: *mut u8,
        capacity: usize,
        error: *mut c_char,
        size: usize,
    ) -> i32;
}
fn error(buffer: &[c_char]) -> anyhow::Error {
    anyhow::anyhow!(unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_string_lossy()
        .into_owned())
}
pub struct Gpu(NonNull<c_void>);
// The native device serializes submissions and owns all GPU resources.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe { vnt_gpu_destroy(self.0.as_ptr()) }
    }
}
impl Gpu {
    pub fn new() -> Result<Arc<Self>> {
        let mut message = [0; 512];
        let raw = unsafe { vnt_gpu_create(message.as_mut_ptr(), message.len()) };
        Ok(Arc::new(Self(
            NonNull::new(raw).ok_or_else(|| error(&message))?,
        )))
    }
    pub fn is_lost(&self) -> bool {
        unsafe { vnt_gpu_lost(self.0.as_ptr(), 0) != 0 }
    }
    pub fn native_device(&self) -> *mut c_void {
        self.0.as_ptr()
    }
    pub fn poll(&self) -> Result<()> {
        anyhow::ensure!(!self.is_lost(), "Native video device lost");
        Ok(())
    }
    pub fn wait(&self) -> Result<()> {
        let mut message = [0; 512];
        if unsafe { vnt_gpu_wait(self.0.as_ptr(), 5000, message.as_mut_ptr(), message.len()) } < 0 {
            return Err(error(&message));
        }
        Ok(())
    }
    pub fn probe_import(&self, frame: Arc<Frame>) -> Result<()> {
        let mut message = [0; 512];
        if unsafe {
            vnt_gpu_import(
                self.0.as_ptr(),
                &frame.info,
                message.as_mut_ptr(),
                message.len(),
            )
        } < 0
        {
            return Err(error(&message));
        }
        self.wait()
    }
    #[cfg(test)]
    pub fn invalidate(&self) {
        unsafe {
            vnt_gpu_lost(self.0.as_ptr(), 1);
        }
    }
    #[cfg(test)]
    pub(crate) fn validation_pixels(&self, frame: &Frame, viewport: Viewport) -> Result<Vec<u8>> {
        self.validation_cursor(frame, viewport, &Default::default())
    }
    #[cfg(test)]
    fn validation_cursor(
        &self,
        frame: &Frame,
        viewport: Viewport,
        cursor: &crate::cursor::Overlay,
    ) -> Result<Vec<u8>> {
        let mut pixels =
            vec![0; viewport.window_width as usize * viewport.window_height as usize * 4];
        let mut message = [0; 512];
        if unsafe {
            vnt_gpu_validation_pixels(
                self.0.as_ptr(),
                &frame.info,
                &viewport.into(),
                &cursor.into(),
                pixels.as_mut_ptr(),
                pixels.len(),
                message.as_mut_ptr(),
                message.len(),
            )
        } < 0
        {
            return Err(error(&message));
        }
        Ok(pixels)
    }
}
pub struct Devices(Mutex<Arc<Gpu>>);
impl Devices {
    pub fn new(gpu: Arc<Gpu>) -> Self {
        Self(Mutex::new(gpu))
    }
    pub fn current(&self) -> Arc<Gpu> {
        self.0.lock().unwrap().clone()
    }
    pub fn recover(&self) -> Result<Arc<Gpu>> {
        let mut gpu = self.0.lock().unwrap();
        if gpu.is_lost() {
            *gpu = Gpu::new()?;
        }
        Ok(gpu.clone())
    }
}
pub struct Display {
    raw: NonNull<c_void>,
    gpu: Arc<Gpu>,
    pending: VecDeque<(u64, Arc<Frame>)>,
}
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.gpu.wait();
        unsafe { vnt_gpu_display_destroy(self.raw.as_ptr()) }
    }
}
impl Display {
    /// # Safety
    /// The HWND / CAMetalLayer must stay alive until Display is dropped.
    pub unsafe fn new(gpu: Arc<Gpu>, target: usize) -> Result<Self> {
        let mut message = [0; 512];
        let raw = unsafe {
            vnt_gpu_display_create(
                gpu.native_device(),
                target as *mut c_void,
                message.as_mut_ptr(),
                message.len(),
            )
        };
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| error(&message))?,
            gpu,
            pending: VecDeque::new(),
        })
    }
    pub fn draw(&mut self, frame: Arc<Frame>, viewport: Viewport) -> Result<bool> {
        self.draw_latest(viewport, || Some(frame))
    }
    pub fn draw_latest(
        &mut self,
        viewport: Viewport,
        latest: impl FnOnce() -> Option<Arc<Frame>>,
    ) -> Result<bool> {
        self.draw_latest_cursor(viewport, || {
            latest().map(|frame| (frame, Default::default()))
        })
    }
    pub(crate) fn draw_latest_cursor(
        &mut self,
        viewport: Viewport,
        latest: impl FnOnce() -> Option<(Arc<Frame>, crate::cursor::Overlay)>,
    ) -> Result<bool> {
        if !viewport.visible || viewport.width == 0 || viewport.height == 0 {
            return Ok(false);
        }
        if !self.prepare(viewport)? {
            return Ok(false);
        }
        let Some((frame, cursor)) = latest() else {
            return Ok(false);
        };
        let mut message = [0; 512];
        if unsafe {
            vnt_gpu_cursor(
                self.raw.as_ptr(),
                &(&cursor).into(),
                message.as_mut_ptr(),
                message.len(),
            )
        } < 0
        {
            return Err(error(&message));
        }
        let sequence = self.submit(Some(&frame.info), viewport)?;
        self.pending.push_back((sequence, frame));
        Ok(true)
    }
    fn prepare(&mut self, viewport: Viewport) -> Result<bool> {
        let mut message = [0; 512];
        let result = unsafe {
            vnt_gpu_prepare(
                self.raw.as_ptr(),
                &viewport.into(),
                message.as_mut_ptr(),
                message.len(),
            )
        };
        if result < 0 {
            return Err(error(&message));
        }
        let mut timing = -1.;
        let complete = unsafe { vnt_gpu_completed(self.raw.as_ptr(), &mut timing) };
        while self
            .pending
            .front()
            .is_some_and(|(seq, _)| *seq <= complete)
        {
            self.pending.pop_front();
        }
        Ok(result != 0)
    }
    fn submit(&mut self, frame: Option<&FrameInfo>, viewport: Viewport) -> Result<u64> {
        let mut message = [0; 512];
        let sequence = unsafe {
            vnt_gpu_draw(
                self.raw.as_ptr(),
                frame.map_or(std::ptr::null(), |f| f),
                &viewport.into(),
                message.as_mut_ptr(),
                message.len(),
            )
        };
        if sequence == 0 {
            bail!(error(&message));
        }
        Ok(sequence)
    }
    pub fn clear(&mut self, viewport: Viewport) -> Result<bool> {
        if viewport.window_width == 0 || viewport.window_height == 0 || self.gpu.is_lost() {
            return Ok(false);
        }
        if !self.prepare(viewport)? {
            return Ok(false);
        }
        self.submit(None, viewport)?;
        Ok(true)
    }
    pub fn gpu_ms(&self) -> Option<f64> {
        let mut timing = -1.;
        unsafe { vnt_gpu_completed(self.raw.as_ptr(), &mut timing) };
        (timing >= 0.).then_some(timing)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a native GPU and the native video SDK"]
    fn cursor_alpha_inversion_and_viewport_are_composited_after_video_conversion() {
        let gpu = Gpu::new().unwrap();
        let mut decoder = crate::decoder::Decoder::new("h264", 192, 128, false, &gpu).unwrap();
        let mut frames = decoder.decode(crate::PROBES[0].1, 0).unwrap();
        frames.extend(decoder.flush().unwrap());
        let frame = &frames[0];
        let viewport = Viewport {
            x: 8,
            y: 8,
            width: 48,
            height: 48,
            window_width: 64,
            window_height: 64,
            visible: true,
        };
        let base = gpu.validation_pixels(frame, viewport).unwrap();
        let mut rgba = vec![0; 16];
        rgba[..4].copy_from_slice(&[255, 0, 0, 255]);
        rgba[8..12].copy_from_slice(&[0, 0, 255, 128]);
        let cursor = crate::cursor::Overlay {
            rect: [0.25, 0.25, 0.5, 0.5],
            shape: Some(Arc::new(vnt_proto::pb::CursorShape {
                id: 1,
                width: 2,
                height: 2,
                rgba: rgba.clone(),
                invert: vec![0, 0, 0, 0, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            })),
        };
        let pixels = gpu.validation_cursor(frame, viewport, &cursor).unwrap();
        let at = |x: usize, y: usize| (y * 64 + x) * 4;
        assert_eq!(&pixels[at(24, 24)..at(24, 24) + 4], &[255, 0, 0, 255]);
        for c in 0..3 {
            assert!(
                i16::from(pixels[at(40, 24) + c]).abs_diff(i16::from(255 - base[at(40, 24) + c]))
                    <= 1
            );
        }
        for c in 0..3 {
            let expected = (u32::from(base[at(24, 40) + c]) * 127
                + (if c == 2 { 255 * 128 } else { 0 })
                + 127)
                / 255;
            assert!(i32::from(pixels[at(24, 40) + c]).abs_diff(expected as i32) <= 1);
        }
        assert_eq!(
            &pixels[at(40, 40)..at(40, 40) + 4],
            &base[at(40, 40)..at(40, 40) + 4]
        );
        assert_eq!(&pixels[..4], &[0, 0, 0, 255]);
        let color_cursor = crate::cursor::Overlay {
            rect: cursor.rect,
            shape: Some(Arc::new(vnt_proto::pb::CursorShape {
                id: 2,
                width: 2,
                height: 2,
                rgba,
                invert: vec![0, 0, 0, 0, 192, 64, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            })),
        };
        let colored = gpu
            .validation_cursor(frame, viewport, &color_cursor)
            .unwrap();
        for (c, mask) in [192, 64, 32].into_iter().enumerate() {
            assert_eq!(colored[at(40, 24) + c], base[at(40, 24) + c] ^ mask);
        }
    }
    #[test]
    #[ignore = "requires a native GPU and the native video SDK"]
    fn decode_convert_scale_and_readback_for_validation_only() {
        let gpu = Gpu::new().unwrap();
        for (codec, data) in crate::PROBES {
            for hardware in [false, true] {
                if hardware && crate::probe_codec(&gpu, codec, data, true).is_err() {
                    continue;
                }
                let mut decoder =
                    crate::decoder::Decoder::new(codec, 192, 128, hardware, &gpu).unwrap();
                let mut frames = decoder.decode(data, 0).unwrap();
                frames.extend(decoder.flush().unwrap());
                let mut frame = frames.remove(0);
                frame.info.crop_x = 64;
                frame.info.crop_y = 8;
                frame.info.width = 64;
                frame.info.height -= 16;
                if !hardware {
                    for i in 0..3 {
                        if frame.info.planes[i].is_null() {
                            continue;
                        }
                        let h = if i == 0 {
                            frame.info.texture_height
                        } else {
                            frame.info.texture_height.div_ceil(2)
                        };
                        frame.info.planes[i] = unsafe {
                            frame.info.planes[i]
                                .offset((h - 1) as isize * frame.info.strides[i] as isize)
                        };
                        frame.info.strides[i] = -frame.info.strides[i];
                    }
                }
                let pixels = gpu
                    .validation_pixels(
                        &frame,
                        Viewport {
                            x: 8,
                            y: 8,
                            width: 48,
                            height: 48,
                            window_width: 64,
                            window_height: 64,
                            visible: true,
                        },
                    )
                    .unwrap();
                assert_eq!(&pixels[..4], &[0, 0, 0, 255]);
                for x in [12, 32, 51] {
                    let rgb = &pixels[(32 * 64 + x) * 4..(32 * 64 + x) * 4 + 3];
                    assert!(
                        rgb[0] < 15 && rgb[1] > 240 && rgb[2] < 15,
                        "{codec} hardware={hardware}, crop x={x}: {rgb:?}"
                    );
                }
            }
        }
    }
}

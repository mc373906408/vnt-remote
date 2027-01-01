//! Native D3D11 / Metal presentation with bounded frame ownership.
use crate::decoder::{Frame, FrameInfo};
use anyhow::{bail, Result};
use std::{
    collections::VecDeque,
    ffi::{c_char, c_void, CStr},
    ptr::NonNull,
    sync::Arc,
};

pub use crate::presentation::{Devices, Viewport};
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

#[cfg(windows)]
unsafe extern "C" {
    fn vnt_gpu_from_d3d11(device: *mut c_void, error: *mut c_char, size: usize) -> *mut c_void;
    fn vnt_gpu_window_painter_create(
        device: *mut c_void,
        error: *mut c_char,
        size: usize,
    ) -> *mut c_void;
    fn vnt_gpu_window_painter_destroy(painter: *mut c_void);
    fn vnt_gpu_window_wait(
        painter: *mut c_void,
        sequence: u64,
        milliseconds: u32,
        completed: *mut u64,
        timing: *mut WindowWait,
        error: *mut c_char,
        size: usize,
    ) -> i32;
    fn vnt_gpu_window_paint(
        painter: *mut c_void,
        target: *mut c_void,
        frame: *const FrameInfo,
        viewport: *const NativeViewport,
        cursor: *const NativeCursor,
        decoded: *mut c_void,
        tracked: *mut u32,
        completed: *mut u64,
        error: *mut c_char,
        size: usize,
    ) -> u64;
}
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn vnt_gpu_from_metal(
        device: *mut c_void,
        queue: *mut c_void,
        error: *mut c_char,
        size: usize,
    ) -> *mut c_void;
    fn vnt_gpu_metal_painter_create(
        device: *mut c_void,
        error: *mut c_char,
        size: usize,
    ) -> *mut c_void;
    fn vnt_gpu_metal_painter_destroy(painter: *mut c_void);
    fn vnt_gpu_metal_paint(
        painter: *mut c_void,
        command: *mut c_void,
        texture: *mut c_void,
        frame: *const FrameInfo,
        upload: bool,
        viewport: *const NativeViewport,
        cursor: *const NativeCursor,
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
    /// # Safety
    /// `device` points to a valid ID3D11Device. The returned GPU retains it.
    #[cfg(windows)]
    pub unsafe fn from_d3d11(device: *mut c_void) -> Result<Arc<Self>> {
        let mut message = [0; 512];
        let raw = unsafe { vnt_gpu_from_d3d11(device, message.as_mut_ptr(), message.len()) };
        Ok(Arc::new(Self(
            NonNull::new(raw).ok_or_else(|| error(&message))?,
        )))
    }
    /// # Safety
    /// `device` and `queue` point to the renderer's live Metal device and command queue.
    #[cfg(target_os = "macos")]
    pub unsafe fn from_metal(device: *mut c_void, queue: *mut c_void) -> Result<Arc<Self>> {
        let mut message = [0; 512];
        let raw = unsafe { vnt_gpu_from_metal(device, queue, message.as_mut_ptr(), message.len()) };
        Ok(Arc::new(Self(
            NonNull::new(raw).ok_or_else(|| error(&message))?,
        )))
    }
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
    pub(crate) fn readback_rgba8(
        &self,
        frame: &Frame,
        viewport: Viewport,
        cursor: &crate::cursor::Overlay,
        mut pixels: Vec<u8>,
    ) -> Result<Vec<u8>> {
        let byte_len = (viewport.window_width as usize)
            .checked_mul(viewport.window_height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| anyhow::anyhow!("Frame preview dimensions overflow"))?;
        pixels.resize(byte_len, 0);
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
    #[cfg(test)]
    fn validation_cursor(
        &self,
        frame: &Frame,
        viewport: Viewport,
        cursor: &crate::cursor::Overlay,
    ) -> Result<Vec<u8>> {
        self.readback_rgba8(frame, viewport, cursor, Vec::new())
    }
}

/// A render target borrowed from GPUI for one background paint.
pub struct WindowTarget {
    #[cfg(windows)]
    pub render_target: *mut c_void,
    #[cfg(target_os = "macos")]
    pub command_buffer: *mut c_void,
    #[cfg(target_os = "macos")]
    pub texture: *mut c_void,
}

/// CPU wall times for a blocking retirement, shared with d3d11.cpp.
#[repr(C)]
#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowWait {
    pub total_us: u64,
    lock_us: u64,
    check_us: u64,
    flush_us: u64,
    sleep_us: u64,
    release_us: u64,
    checks: u32,
    fence: u32,
}

/// Paints into the GPUI back buffer on its window thread. A decoder texture
/// stays leased until the GPU has completed the corresponding draw.
#[cfg(windows)]
pub struct WindowPainter {
    raw: NonNull<c_void>,
    gpu: Arc<Gpu>,
    pending: VecDeque<(u64, Arc<Frame>)>,
}

#[cfg(windows)]
impl WindowPainter {
    pub fn new(gpu: Arc<Gpu>) -> Result<Self> {
        let mut message = [0; 512];
        let raw = unsafe {
            vnt_gpu_window_painter_create(gpu.native_device(), message.as_mut_ptr(), message.len())
        };
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| error(&message))?,
            gpu,
            pending: VecDeque::new(),
        })
    }

    pub(crate) unsafe fn paint(
        &mut self,
        target: WindowTarget,
        frame: Arc<Frame>,
        cursor: &crate::cursor::Overlay,
        viewport: Viewport,
    ) -> Result<Option<WindowWait>> {
        let mut message = [0; 512];
        let mut completed = 0;
        let mut tracked = 0;
        // Canvas handles are not VideoFrame pointers. Only the native decoder
        // pool can retire its own texture at the next import.
        let decoded = if !frame.canvas && frame.info.hardware != 0 {
            frame.handle.as_ptr()
        } else {
            std::ptr::null_mut()
        };
        let sequence = unsafe {
            vnt_gpu_window_paint(
                self.raw.as_ptr(),
                target.render_target,
                &frame.info,
                &viewport.into(),
                &cursor.into(),
                decoded,
                &mut tracked,
                &mut completed,
                message.as_mut_ptr(),
                message.len(),
            )
        };
        if sequence == 0 {
            bail!(error(&message));
        }
        self.release_completed(completed);
        if tracked != 0 {
            return Ok(None);
        }
        self.pending.push_back((sequence, frame));
        // Leave headroom in the decoder pool for another imported frame.
        if self.pending.len() < 3 {
            return Ok(None);
        }
        self.wait_for_submission(self.pending[0].0).map(Some)
    }

    fn wait_for_submission(&mut self, sequence: u64) -> Result<WindowWait> {
        let started = std::time::Instant::now();
        let mut timing = WindowWait::default();
        let mut message = [0; 512];
        let mut completed = 0;
        if unsafe {
            vnt_gpu_window_wait(
                self.raw.as_ptr(),
                sequence,
                5000,
                &mut completed,
                &mut timing,
                message.as_mut_ptr(),
                message.len(),
            )
        } < 0
        {
            return Err(error(&message));
        }
        let release = std::time::Instant::now();
        self.release_completed(completed);
        timing.release_us = release.elapsed().as_micros() as u64;
        timing.total_us = started.elapsed().as_micros() as u64;
        Ok(timing)
    }

    fn release_completed(&mut self, completed: u64) {
        while self
            .pending
            .front()
            .is_some_and(|(seq, _)| *seq <= completed)
        {
            self.pending.pop_front();
        }
    }
}

/// Encodes video into GPUI's drawable before it encodes the UI pass.
#[cfg(target_os = "macos")]
pub struct WindowPainter {
    raw: NonNull<c_void>,
    uploaded: std::sync::Weak<Frame>,
}

#[cfg(target_os = "macos")]
impl WindowPainter {
    pub fn new(gpu: Arc<Gpu>) -> Result<Self> {
        let mut message = [0; 512];
        let raw = unsafe {
            vnt_gpu_metal_painter_create(gpu.native_device(), message.as_mut_ptr(), message.len())
        };
        Ok(Self {
            raw: NonNull::new(raw).ok_or_else(|| error(&message))?,
            uploaded: std::sync::Weak::new(),
        })
    }

    pub(crate) unsafe fn paint(
        &mut self,
        target: WindowTarget,
        frame: Arc<Frame>,
        cursor: &crate::cursor::Overlay,
        viewport: Viewport,
    ) -> Result<Option<WindowWait>> {
        use block2::RcBlock;
        use objc2::runtime::ProtocolObject;
        use objc2_metal::MTLCommandBuffer;
        use std::cell::Cell;

        let weak = Arc::downgrade(&frame);
        let upload = !self.uploaded.ptr_eq(&weak);
        let mut message = [0; 512];
        let result = unsafe {
            vnt_gpu_metal_paint(
                self.raw.as_ptr(),
                target.command_buffer,
                target.texture,
                &frame.info,
                upload,
                &viewport.into(),
                &cursor.into(),
                message.as_mut_ptr(),
                message.len(),
            )
        };
        if result < 0 {
            self.uploaded = std::sync::Weak::new();
            return Err(error(&message));
        }
        self.uploaded = weak;
        // Retain the imported decoder surface until this very command finishes.
        // Destroying an uncommitted command also drops the block and the lease.
        let lease = Cell::new(Some(frame));
        let block = RcBlock::new(move |_: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
            drop(lease.take());
        });
        let command = unsafe {
            &*target
                .command_buffer
                .cast::<ProtocolObject<dyn MTLCommandBuffer>>()
        };
        unsafe { command.addCompletedHandler(RcBlock::as_ptr(&block)) };
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
impl Drop for WindowPainter {
    fn drop(&mut self) {
        unsafe { vnt_gpu_metal_painter_destroy(self.raw.as_ptr()) }
    }
}

#[cfg(windows)]
impl Drop for WindowPainter {
    fn drop(&mut self) {
        let _ = self.gpu.wait();
        unsafe {
            vnt_gpu_window_painter_destroy(self.raw.as_ptr());
        }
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
pub(crate) mod tests {
    use super::*;

    #[cfg(windows)]
    fn d3d11_device() -> windows::Win32::Graphics::Direct3D11::ID3D11Device {
        use windows::Win32::Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*};

        let mut native_device = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut native_device),
                None,
                None,
            )
            .unwrap();
        }
        native_device.unwrap()
    }

    #[cfg(windows)]
    pub(crate) fn gpui_text_device() -> (
        Arc<Gpu>,
        windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    ) {
        use windows::{core::Interface, Win32::Graphics::Direct3D11::*};
        let device = d3d11_device();
        let gpu = unsafe { Gpu::from_d3d11(device.as_raw()) }.unwrap();
        let context = unsafe { device.GetImmediateContext() }.unwrap();
        // GPUI leaves its dual-source text blend enabled after drawing the status bar.
        let mut desc = D3D11_BLEND_DESC::default();
        desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC1_COLOR,
            DestBlend: D3D11_BLEND_INV_SRC1_COLOR,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_ZERO,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: 7,
        };
        let mut blend = None;
        unsafe {
            device.CreateBlendState(&desc, Some(&mut blend)).unwrap();
            context.OMSetBlendState(blend.as_ref(), None, u32::MAX);
            context.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
            );
        }
        (gpu, context)
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a native D3D11 adapter"]
    fn offscreen_video_isolated_from_gpui_subpixel_text() {
        let (gpu, context) = gpui_text_device();
        let mut decoder = crate::decoder::Decoder::new("h264", 192, 128, false, &gpu).unwrap();
        let mut frames = decoder.decode(crate::PROBES[0].1, 0).unwrap();
        frames.extend(decoder.flush().unwrap());
        let viewport = Viewport {
            width: 96,
            height: 64,
            window_width: 96,
            window_height: 64,
            visible: true,
            ..Default::default()
        };
        let pixels = gpu.validation_pixels(&frames[0], viewport).unwrap();
        assert!(
            pixels[0] > 240 && pixels[1] < 10 && pixels[2] < 10 && pixels[3] == 255,
            "red preview pixel: {:?}",
            &pixels[..4]
        );
        assert_eq!(
            unsafe { context.IAGetPrimitiveTopology() },
            windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a native D3D11 adapter"]
    fn window_painter_retires_decoder_copies_without_another_paint() {
        use windows::{
            core::Interface,
            Win32::Graphics::{
                Direct3D11::*,
                Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
            },
        };
        let native_device = d3d11_device();
        let gpu = unsafe { Gpu::from_d3d11(native_device.as_raw()) }.unwrap();
        let mut decoder = crate::decoder::Decoder::new("h264", 192, 128, true, &gpu).unwrap();
        let mut painter = WindowPainter::new(gpu.clone()).unwrap();
        let target_desc = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: 64,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut target_texture = None;
        unsafe {
            native_device
                .CreateTexture2D(&target_desc, None, Some(&mut target_texture))
                .unwrap();
        }
        let target_texture = target_texture.unwrap();
        let mut target_view = None;
        unsafe {
            native_device
                .CreateRenderTargetView(&target_texture, None, Some(&mut target_view))
                .unwrap();
        }
        let target_view = target_view.unwrap();
        let viewport = Viewport {
            width: 64,
            height: 64,
            window_width: 64,
            window_height: 64,
            visible: true,
            ..Viewport::default()
        };
        let mut copies = Vec::new();
        for sequence in 1..=4 {
            let mut frames = decoder.decode(crate::PROBES[0].1, sequence).unwrap();
            assert_eq!(frames.len(), 1);
            let frame = Arc::new(frames.remove(0));
            copies.push(frame.info.textures[0]);
            unsafe {
                painter
                    .paint(
                        WindowTarget {
                            render_target: target_view.as_raw(),
                        },
                        frame,
                        &crate::cursor::Overlay::default(),
                        viewport,
                    )
                    .unwrap();
            }
        }
        assert!(painter.pending.len() < 3, "oldest paint was not retired");
        gpu.wait().unwrap();
        let mut frames = decoder.decode(crate::PROBES[0].1, 5).unwrap();
        assert_eq!(frames.len(), 1, "the decoder copy pool must be reusable");
        assert!(copies.contains(&frames[0].info.textures[0]));
        // On the fence path the window hands all four leases to the pool.
        // Hold four fresh decodes without a new paint to catch a stale marker.
        if painter.pending.is_empty() {
            for sequence in 6..=8 {
                frames.extend(decoder.decode(crate::PROBES[0].1, sequence).unwrap());
            }
            assert_eq!(frames.len(), 4);
            assert!(decoder.decode(crate::PROBES[0].1, 9).unwrap().is_empty());
            assert_eq!(decoder.take_skipped_imports(), 1);
        }
        unsafe {
            painter
                .paint(
                    WindowTarget {
                        render_target: target_view.as_raw(),
                    },
                    Arc::new(frames.remove(0)),
                    &crate::cursor::Overlay::default(),
                    viewport,
                )
                .unwrap();
        }
    }

    #[test]
    #[ignore = "requires a native GPU and the native video SDK"]
    fn cursor_alpha_inversion_and_viewport_are_composited_after_video_conversion() {
        let gpu = Gpu::new().unwrap();
        let mut decoder =
            crate::decoder::Decoder::new("h264", 192, 128, !crate::SOFTWARE_DECODE_SUPPORTED, &gpu)
                .unwrap();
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
    #[ignore = "requires a GPU and HEVC Main10 hardware; synthetic 0-1000 nit bands"]
    fn hdr_metadata_and_tone_mapping_preserve_highlights() {
        hdr_color_contract(false);
    }

    #[test]
    #[ignore = "requires a native GPU; exercises HDR444 hardware when supported"]
    fn hdr444_preserves_highlights_and_single_pixel_chroma() {
        hdr_color_contract(true);
    }

    fn hdr_color_contract(full: bool) {
        let gpu = Gpu::new().unwrap();
        let hardware_supported = if full {
            crate::probe_hevc_hdr444(&gpu).is_ok()
        } else {
            crate::probe_hevc_hdr(&gpu).is_ok()
        };
        #[cfg(target_os = "macos")]
        assert!(
            hardware_supported,
            "test machine must retain HDR hardware path"
        );
        let mut rendered = Vec::new();
        for hardware in [false, true].into_iter().filter(|hw| {
            if *hw {
                hardware_supported
            } else {
                crate::SOFTWARE_DECODE_SUPPORTED
            }
        }) {
            let mut decoder =
                crate::decoder::Decoder::new("hevc", 192, crate::HEVC_PROBE_HEIGHT, hardware, &gpu)
                    .unwrap();
            let mut frames = decoder
                .decode(
                    if full {
                        include_bytes!("../fixtures/hevc-hdr444.bin").as_slice()
                    } else {
                        include_bytes!("../fixtures/hevc-hdr.bin").as_slice()
                    },
                    0,
                )
                .unwrap();
            frames.extend(decoder.flush().unwrap());
            let frame = frames.remove(0);
            assert!(if full {
                matches!(frame.info.format, 7..=9)
            } else {
                matches!(frame.info.format, 2 | 3)
            });
            assert_eq!(
                (frame.info.transfer, frame.info.primaries, frame.info.matrix),
                (16, 9, 2)
            );
            let frame = Arc::new(frame);
            let picture = frame.output_pixels(&gpu, false, Vec::new()).unwrap();
            use crate::output::Format;
            assert_eq!(
                picture.format,
                if full { Format::I44410 } else { Format::P010 }
            );
            assert_eq!(
                (
                    picture.transfer,
                    picture.primaries,
                    picture.matrix,
                    picture.full_range
                ),
                (16, 9, 2, 0)
            );
            let mut bytes = vec![0; picture.byte_len()];
            picture.copy_to(&mut bytes).unwrap();
            let mut previous_y = None;
            for band in 0..6 {
                let offset = (64 * 192 + band * 32 + 16) * 2;
                let word = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
                assert!(if full { word < 1024 } else { word & 63 == 0 });
                assert!(previous_y.is_none_or(|y| word > y));
                previous_y = Some(word);
            }
            let pixels = gpu
                .validation_pixels(
                    &frame,
                    Viewport {
                        width: 192,
                        height: crate::HEVC_PROBE_HEIGHT,
                        window_width: 192,
                        window_height: crate::HEVC_PROBE_HEIGHT,
                        visible: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut last = None;
            for (band, nits) in [0.0f64, 20.0, 100.0, 203.0, 400.0, 1000.0]
                .into_iter()
                .enumerate()
            {
                let at = (64 * 192 + band * 32 + 16) * 4;
                let rgb = &pixels[at..at + 3];
                let x = nits / 203.0;
                let mapped = (x * (1.0 + x / 24.267) / (1.0 + x)).clamp(0.0, 1.0);
                let srgb = if mapped <= 0.0031308 {
                    12.92 * mapped
                } else {
                    1.055 * mapped.powf(1.0 / 2.4) - 0.055
                };
                assert!(
                    rgb.iter().all(|c| (*c as f64 - srgb * 255.0).abs() < 5.0),
                    "band {band}: {rgb:?}, expected {}",
                    srgb * 255.0
                );
                if let Some(previous) = last {
                    assert!(rgb[0] > previous + 8, "highlights collapsed");
                }
                last = Some(rgb[0]);
            }
            if full {
                for x in 16..176 {
                    let at = ((crate::HEVC_PROBE_HEIGHT as usize - 16) * 192 + x) * 4;
                    let (r, b) = (pixels[at] as i16, pixels[at + 2] as i16);
                    assert!(
                        if x % 2 == 0 { r - b > 50 } else { b - r > 50 },
                        "chroma lost at pixel {x}: r={r} b={b}"
                    );
                }
            }
            rendered.push(pixels);
        }
        if rendered.len() < 2 {
            return;
        }
        let error: u64 = rendered[0]
            .iter()
            .zip(&rendered[1])
            .map(|(a, b)| a.abs_diff(*b) as u64)
            .sum();
        assert!(error < rendered[0].len() as u64 * 3);
    }

    #[test]
    #[ignore = "requires a native GPU; exercises hardware 444 when available"]
    fn full_chroma_color_planes_match_software_and_hardware() {
        let gpu = Gpu::new().unwrap();
        let pixels = |hardware| {
            let mut decoder =
                crate::decoder::Decoder::new("hevc", 192, crate::HEVC_PROBE_HEIGHT, hardware, &gpu)
                    .unwrap();
            let mut frames = decoder
                .decode(include_bytes!("../fixtures/hevc444.bin"), 0)
                .unwrap();
            frames.extend(decoder.flush().unwrap());
            let frame = frames.remove(0);
            assert!(matches!(frame.info.format, 4..=6));
            gpu.validation_pixels(
                &frame,
                Viewport {
                    x: 0,
                    y: 0,
                    width: 192,
                    height: crate::HEVC_PROBE_HEIGHT,
                    window_width: 192,
                    window_height: crate::HEVC_PROBE_HEIGHT,
                    visible: true,
                },
            )
            .unwrap()
        };
        let reference = pixels(!crate::SOFTWARE_DECODE_SUPPORTED);
        assert!(reference.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        // Synthetic fixture is a repeating blue/green gradient with constant red.
        let colors: std::collections::HashSet<_> = reference
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        assert!(colors.len() > 128, "color planes collapsed");
        if crate::SOFTWARE_DECODE_SUPPORTED && crate::probe_hevc444(&gpu).is_ok() {
            let hardware = pixels(true);
            let error: u64 = reference
                .iter()
                .zip(&hardware)
                .map(|(a, b)| a.abs_diff(*b) as u64)
                .sum();
            assert!(
                error < reference.len() as u64 * 3,
                "hardware color conversion differs: {error}"
            );
        }
    }

    #[test]
    #[ignore = "requires a native GPU and the native video SDK"]
    fn decode_convert_scale_and_readback_for_validation_only() {
        let gpu = Gpu::new().unwrap();
        for (codec, data) in crate::PROBES {
            for hardware in [false, true] {
                if !hardware && !crate::SOFTWARE_DECODE_SUPPORTED {
                    continue;
                }
                if hardware && crate::probe_codec(&gpu, codec, data, true).is_err() {
                    continue;
                }
                let mut decoder = crate::decoder::Decoder::new(
                    codec,
                    192,
                    crate::probe_height(codec),
                    hardware,
                    &gpu,
                )
                .unwrap();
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

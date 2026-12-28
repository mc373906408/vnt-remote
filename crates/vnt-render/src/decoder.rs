use anyhow::{bail, Result};
#[cfg(target_os = "linux")]
use std::sync::{Arc, OnceLock};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    ptr::NonNull,
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub texture_width: u32,
    pub texture_height: u32,
    pub crop_x: u32,
    pub crop_y: u32,
    pub format: u32,
    pub hardware: u32,
    pub full_range: u32,
    pub matrix: u32,
    pub transfer: u32,
    pub primaries: u32,
    pub pts: i64,
    pub planes: [*const u8; 3],
    pub strides: [i32; 3],
    pub textures: [*mut c_void; 2],
}

unsafe extern "C" {
    fn vnt_decoder_create(
        codec: *const c_char,
        width: u32,
        height: u32,
        hardware: i32,
        device: *mut c_void,
        error: *mut c_char,
        capacity: usize,
    ) -> *mut c_void;
    fn vnt_decoder_destroy(decoder: *mut c_void);
    fn vnt_decoder_reset(decoder: *mut c_void);
    fn vnt_decoder_send(
        decoder: *mut c_void,
        data: *const u8,
        size: usize,
        pts: i64,
        error: *mut c_char,
        capacity: usize,
    ) -> i32;
    fn vnt_decoder_receive(
        decoder: *mut c_void,
        frame: *mut *mut c_void,
        info: *mut FrameInfo,
        required: i32,
        error: *mut c_char,
        capacity: usize,
    ) -> i32;
    fn vnt_frame_destroy(frame: *mut c_void);
    #[cfg(not(target_os = "linux"))]
    fn vnt_canvas_release(frame: *mut c_void);
}

pub struct Decoder {
    handle: NonNull<c_void>,
    skipped_imports: u64,
}
// A decoder is exclusively owned by one stream worker; FFmpeg does not escape this module.
unsafe impl Send for Decoder {}
pub struct Frame {
    pub(crate) handle: NonNull<c_void>,
    #[cfg(target_os = "linux")]
    downloaded: OnceLock<Result<Arc<Frame>, String>>,
    #[cfg(not(target_os = "linux"))]
    pub(crate) canvas: bool,
    pub info: FrameInfo,
}
// Frames are immutable. The AVFrame retains buffers and platform texture references.
unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}

#[cfg(target_os = "linux")]
impl Frame {
    // A single transfer serves the window, preview and asynchronous SDK worker.
    // Leases retain only the CPU copy, never its parent hardware surface.
    pub(crate) fn cpu_frame(self: &Arc<Self>) -> Result<&Arc<Self>> {
        if !self.info.planes[0].is_null() {
            return Ok(self);
        }
        self.downloaded
            .get_or_init(|| {
                unsafe extern "C" {
                    fn vnt_linux_download(
                        frame: *mut c_void,
                        info: *mut FrameInfo,
                        error: *mut c_char,
                        capacity: usize,
                    ) -> *mut c_void;
                }
                let mut info = self.info;
                let mut error = [0; 512];
                let handle = unsafe {
                    vnt_linux_download(
                        self.handle.as_ptr(),
                        &mut info,
                        error.as_mut_ptr(),
                        error.len(),
                    )
                };
                Ok(Arc::new(Frame {
                    handle: NonNull::new(handle).ok_or_else(|| message(&error))?,
                    downloaded: OnceLock::new(),
                    info,
                }))
            })
            .as_ref()
            .map_err(|error| anyhow::anyhow!("NV12 readback failed: {error}"))
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { vnt_decoder_destroy(self.handle.as_ptr()) }
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            #[cfg(not(target_os = "linux"))]
            if self.canvas {
                vnt_canvas_release(self.handle.as_ptr());
                return;
            }
            vnt_frame_destroy(self.handle.as_ptr());
        }
    }
}
fn message(error: &[c_char]) -> String {
    unsafe { CStr::from_ptr(error.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

impl Decoder {
    pub fn new(
        codec: &str,
        width: u32,
        height: u32,
        hardware: bool,
        gpu: &crate::gpu::Gpu,
    ) -> Result<Self> {
        let name = CString::new(codec)?;
        let mut error = [0; 512];
        let result = unsafe {
            vnt_decoder_create(
                name.as_ptr(),
                width,
                height,
                hardware.into(),
                gpu.native_device(),
                error.as_mut_ptr(),
                error.len(),
            )
        };
        Ok(Self {
            handle: NonNull::new(result).ok_or_else(|| anyhow::anyhow!(message(&error)))?,
            skipped_imports: 0,
        })
    }
    pub(crate) fn take_skipped_imports(&mut self) -> u64 {
        std::mem::take(&mut self.skipped_imports)
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn backend(&self) -> &'static str {
        unsafe extern "C" {
            fn vnt_linux_decoder_backend(decoder: *mut c_void) -> i32;
        }
        match unsafe { vnt_linux_decoder_backend(self.handle.as_ptr()) } {
            1 => "FFmpeg VA-API",
            2 => "FFmpeg NVDEC",
            _ => "FFmpeg software",
        }
    }
    pub fn decode(&mut self, data: &[u8], pts: u32) -> Result<Vec<Frame>> {
        self.decode_for_canvas(data, pts, false)
    }
    pub(crate) fn decode_for_canvas(
        &mut self,
        data: &[u8],
        pts: u32,
        required: bool,
    ) -> Result<Vec<Frame>> {
        let mut error = [0; 512];
        let mut frames = self.receive(required)?;
        let result = unsafe {
            vnt_decoder_send(
                self.handle.as_ptr(),
                data.as_ptr(),
                data.len(),
                pts as i64,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if result != 0 {
            bail!(
                "{}",
                if result < 0 {
                    message(&error)
                } else {
                    "Decoder input still busy".into()
                }
            );
        }
        frames.extend(self.receive(required)?);
        Ok(frames)
    }
    pub(crate) fn reset_references(&mut self) {
        unsafe { vnt_decoder_reset(self.handle.as_ptr()) }
    }
    pub fn flush(&mut self) -> Result<Vec<Frame>> {
        let mut error = [0; 512];
        let result = unsafe {
            vnt_decoder_send(
                self.handle.as_ptr(),
                std::ptr::null(),
                0,
                0,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if result < 0 {
            bail!("{}", message(&error));
        }
        self.receive(false)
    }
    fn receive(&mut self, required: bool) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        loop {
            let mut error = [0; 512];
            let mut handle = std::ptr::null_mut();
            let mut info = FrameInfo::default();
            match unsafe {
                vnt_decoder_receive(
                    self.handle.as_ptr(),
                    &mut handle,
                    &mut info,
                    required.into(),
                    error.as_mut_ptr(),
                    error.len(),
                )
            } {
                0 => return Ok(frames),
                1 => frames.push(Frame {
                    #[cfg(target_os = "linux")]
                    downloaded: OnceLock::new(),
                    #[cfg(not(target_os = "linux"))]
                    canvas: false,
                    handle: NonNull::new(handle).expect("decoder frame"),
                    info,
                }),
                // The decoder advanced its references, but the presentation
                // pool had no unleased texture for this picture.
                2 => self.skipped_imports += 1,
                _ => bail!("{}", message(&error)),
            }
        }
    }
}

impl FrameInfo {
    pub(crate) fn matches_format(&self, format: i32) -> bool {
        if self.format >= 10 {
            return match format {
                0 | 1 => self.format == 10,
                2 | 3 => {
                    self.format == 11
                        && self.transfer == 16
                        && self.primaries == 9
                        && self.matrix == 2
                        && self.full_range == 0
                }
                _ => false,
            };
        }
        match format {
            0 => true,
            1 => self.hardware != 0 && matches!(self.format, 4 | 6),
            2 | 3 => {
                self.hardware != 0
                    && if format == 2 {
                        self.format == 2
                    } else {
                        matches!(self.format, 7 | 9)
                    }
                    && self.transfer == 16
                    && self.primaries == 9
                    && self.matrix == 2
                    && self.full_range == 0
            }
            _ => false,
        }
    }
}

use crate::{
    color, EncodeError, EncodeParams, EncodedPacket, QualityTier, ReconfigureResult,
    RuntimeCapabilities, VideoEncoder,
};
use std::{ffi::c_void, ptr::NonNull};
use vnt_linux::{DmaBuf, NativeFrame};
use vnt_proto::{pb, pb::EncoderMode, Codec};

/// Original screen coordinates. The encoder's destination is the negotiated size.
pub struct LinuxInput<'a> {
    pub native: Option<&'a NativeFrame>,
    pub bgra: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub crop: [u32; 4],
    pub depth: u32,
    pub cursor: Option<&'a pb::CursorUpdate>,
}

#[repr(C)]
struct Input {
    pixels: *const u8,
    dma: *const DmaBuf,
    width: u32,
    height: u32,
    fourcc: u32,
    crop: [u32; 4],
    depth: u32,
    cursor: *const u8,
    cursor_x: i32,
    cursor_y: i32,
    cursor_width: u32,
    cursor_height: u32,
}

unsafe extern "C" {
    fn vnt_linux_encoder_create(
        hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        kbps: u32,
        gop: u32,
        software: bool,
        backend: *mut i32,
    ) -> *mut c_void;
    fn vnt_linux_encoder_destroy(encoder: *mut c_void);
    fn vnt_linux_encoder_update_rate(encoder: *mut c_void, kbps: i32) -> bool;
    fn vnt_linux_prepare(encoder: *mut c_void, source: *const Input) -> bool;
    fn vnt_linux_encode(encoder: *mut c_void, nv12: *const u8, pts: i64, idr: bool) -> i32;
    fn vnt_linux_packet(
        encoder: *mut c_void,
        data: *mut *const u8,
        pts: *mut i64,
        keyframe: *mut bool,
    ) -> i32;
}

struct Handle(NonNull<c_void>);
// FFmpeg objects move with their owning worker and are accessed through &mut only.
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { vnt_linux_encoder_destroy(self.0.as_ptr()) }
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Backend {
    Vaapi,
    Nvenc,
    X264,
}

struct Encoder {
    codec: Codec,
    mode: EncoderMode,
    params: Option<EncodeParams>,
    handle: Option<Handle>,
    backend: Option<Backend>,
    idr: bool,
    nv12: Vec<u8>,
}

pub fn create(codec: Codec, mode: EncoderMode) -> Result<Box<dyn VideoEncoder>, EncodeError> {
    if codec == Codec::Av1 || (mode == EncoderMode::Software && codec != Codec::H264) {
        return Err(EncodeError::Unsupported);
    }
    Ok(Box::new(Encoder {
        codec,
        mode,
        params: None,
        handle: None,
        backend: None,
        idr: true,
        nv12: Vec::new(),
    }))
}

impl Encoder {
    fn open(&self, p: &EncodeParams, software: bool) -> Option<(Handle, Backend)> {
        let mut backend = 0;
        let raw = unsafe {
            vnt_linux_encoder_create(
                self.codec == Codec::Hevc,
                p.width,
                p.height,
                p.fps,
                p.bitrate_kbps,
                p.gop.clamp(1, i32::MAX as u32),
                software,
                &mut backend,
            )
        };
        let handle = Handle(NonNull::new(raw)?);
        let backend = match backend {
            1 => Backend::Vaapi,
            2 => Backend::Nvenc,
            3 if software => Backend::X264,
            _ => return None,
        };
        Some((handle, backend))
    }

    fn raw(&self) -> Result<*mut c_void, EncodeError> {
        self.handle
            .as_ref()
            .map(|handle| handle.0.as_ptr())
            .ok_or(EncodeError::Unsupported)
    }

    fn submit(&mut self, pts: u64, out: &mut Vec<EncodedPacket>) -> Result<(), EncodeError> {
        let encoder = self.raw()?;
        let cpu = if self.backend == Some(Backend::X264) {
            self.nv12.as_ptr()
        } else {
            std::ptr::null()
        };
        let result = unsafe { vnt_linux_encode(encoder, cpu, pts as i64, self.idr) };
        if result < 0 {
            return Err(EncodeError::Encode(format!("avcodec_send_frame: {result}")));
        }
        self.idr = false;
        loop {
            let mut data = std::ptr::null();
            let mut keyframe = false;
            let mut timestamp = 0;
            let size =
                unsafe { vnt_linux_packet(encoder, &mut data, &mut timestamp, &mut keyframe) };
            if size == 0 {
                return Ok(());
            }
            if size < 0 || data.is_null() {
                return Err(EncodeError::Encode(format!(
                    "avcodec_receive_packet: {size}"
                )));
            }
            let data = unsafe { std::slice::from_raw_parts(data, size as usize) }.to_vec();
            out.push(EncodedPacket {
                encode_end_us: None,
                pts_ms: timestamp.max(0) as u64,
                data,
                keyframe,
            });
        }
    }
}

impl VideoEncoder for Encoder {
    fn codec(&self) -> Codec {
        self.codec
    }
    fn name(&self) -> &str {
        match self.backend {
            Some(Backend::Vaapi) => "FFmpeg VA-API",
            Some(Backend::Nvenc) => "FFmpeg NVENC",
            Some(Backend::X264) => "x264",
            None => "FFmpeg",
        }
    }
    fn is_hardware(&self) -> bool {
        self.mode != EncoderMode::Software && self.backend != Some(Backend::X264)
    }
    fn runtime_capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            gpu_transform: matches!(self.backend, Some(Backend::Vaapi | Backend::Nvenc)),
            bitrate_reconfigure: matches!(self.backend, Some(Backend::Nvenc | Backend::X264)),
            quality_tiers: false,
        }
    }
    fn fallback_reason(&self) -> &str {
        if self.mode == EncoderMode::Auto && self.backend == Some(Backend::X264) {
            "VA-API / NVENC 不可用"
        } else {
            ""
        }
    }
    fn reconfigure(
        &mut self,
        p: &EncodeParams,
        _quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        if let Some(old) = self.params {
            p.validate()?;
            let rates_only = EncodeParams {
                bitrate_kbps: p.bitrate_kbps,
                peak_bitrate_kbps: p.peak_bitrate_kbps,
                ..old
            };
            if rates_only == *p {
                if old.bitrate_kbps == p.bitrate_kbps {
                    self.params = Some(*p);
                    return Ok(ReconfigureResult::Unchanged);
                }
                if unsafe { vnt_linux_encoder_update_rate(self.raw()?, p.bitrate_kbps as i32) } {
                    self.params = Some(*p);
                    return Ok(ReconfigureResult::Applied);
                }
            }
        }
        self.configure(p)?;
        Ok(ReconfigureResult::Rebuilt {
            quality_applied: false,
        })
    }
    fn configure(&mut self, p: &EncodeParams) -> Result<(), EncodeError> {
        p.validate()?;
        if p.hdr || p.full_chroma || p.atlas_qp != 0 {
            return Err(EncodeError::Unsupported);
        }
        if self.params == Some(*p) {
            return Ok(());
        }
        let mut opened = None;
        if self.mode != EncoderMode::Software {
            opened = self.open(p, false);
        }
        if opened.is_none() && self.mode != EncoderMode::Hardware && self.codec == Codec::H264 {
            opened = self.open(p, true);
        }
        let (handle, backend) = opened
            .ok_or_else(|| EncodeError::Create("找不到符合会话要求的 Linux 编码器".into()))?;
        self.handle = Some(handle);
        self.backend = Some(backend);
        if backend != Backend::X264 {
            self.nv12 = Vec::new();
        }
        self.params = Some(*p);
        self.idr = true;
        Ok(())
    }
    fn encode_linux(
        &mut self,
        frame: LinuxInput<'_>,
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        if !self.is_hardware()
            || !vnt_proto::validation::valid_video_size(frame.width, frame.height)
        {
            return Err(EncodeError::Unsupported);
        }
        let encoder = self.raw()?;
        let mut source = Input {
            pixels: std::ptr::null(),
            dma: std::ptr::null(),
            width: frame.width,
            height: frame.height,
            fourcc: u32::from_le_bytes(*b"XR24"),
            crop: frame.crop,
            depth: frame.depth,
            cursor: std::ptr::null(),
            cursor_x: 0,
            cursor_y: 0,
            cursor_width: 0,
            cursor_height: 0,
        };
        if let Some(cursor) = frame.cursor.filter(|c| c.visible) {
            if let Some(shape) = cursor.shape.as_ref() {
                if shape.width == 0
                    || shape.height == 0
                    || shape.width > 256
                    || shape.height > 256
                    || shape.rgba.len() != (shape.width * shape.height * 4) as usize
                {
                    return Err(EncodeError::Encode("无效的光标形状".into()));
                }
                source.cursor = shape.rgba.as_ptr();
                source.cursor_x = cursor.x.saturating_sub(shape.hotspot_x as i32);
                source.cursor_y = cursor.y.saturating_sub(shape.hotspot_y as i32);
                source.cursor_width = shape.width;
                source.cursor_height = shape.height;
            }
        }
        let mut pixels = frame.bgra;
        if let Some(native) = frame.native {
            if (native.width, native.height) != (frame.width, frame.height) {
                return Err(EncodeError::Unsupported);
            }
            source.fourcc = native.fourcc;
            if native.dma {
                let prepared = native.with_dma(|dma| {
                    source.dma = dma;
                    unsafe { vnt_linux_prepare(encoder, &source) }
                });
                match prepared {
                    None => return Ok(false),
                    Some(false) => {
                        native.request_shared_memory();
                        return Ok(false);
                    }
                    Some(true) => {
                        self.submit(pts, out)?;
                        return Ok(true);
                    }
                }
            }
            pixels = native
                .shared_pixels()
                .map_err(|e| EncodeError::Encode(e.to_string()))?;
        }
        if pixels.len() != frame.width as usize * frame.height as usize * 4 {
            return Err(EncodeError::Encode("原始 RGB 缓冲长度错误".into()));
        }
        source.pixels = pixels.as_ptr();
        if !unsafe { vnt_linux_prepare(encoder, &source) } {
            return Err(EncodeError::Encode("GPU 图像处理失败".into()));
        }
        self.submit(pts, out)?;
        Ok(true)
    }
    fn encode(
        &mut self,
        bgra: &[u8],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        let p = self.params.ok_or(EncodeError::Unsupported)?;
        if self.is_hardware() {
            let input = LinuxInput {
                native: None,
                bgra,
                width: p.width,
                height: p.height,
                crop: [0, 0, p.width, p.height],
                depth: 24,
                cursor: None,
            };
            self.encode_linux(input, pts, out)?;
            return Ok(());
        }
        let (w, h) = (p.width as usize, p.height as usize);
        if bgra.len() != w * h * 4 {
            return Err(EncodeError::Encode("BGRA 长度与画面尺寸不匹配".into()));
        }
        self.nv12.resize(w * h * 3 / 2, 0);
        color::bgra_to_nv12(bgra, w, h, &mut self.nv12);
        self.submit(pts, out)
    }
    fn force_keyframe(&mut self) -> Result<(), EncodeError> {
        self.idr = true;
        Ok(())
    }
}

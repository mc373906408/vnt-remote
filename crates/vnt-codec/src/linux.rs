use crate::{
    color, openh264_enc::OpenH264Encoder, EncodeError, EncodeParams, EncodedPacket, QualityTier,
    ReconfigureResult, VideoEncoder,
};
use std::{ffi::c_void, ptr::NonNull};
use vnt_proto::{pb::EncoderMode, Codec};

unsafe extern "C" {
    fn vnt_linux_encoder_create(
        hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        kbps: u32,
        gop: u32,
        backend: *mut i32,
    ) -> *mut c_void;
    fn vnt_linux_encoder_destroy(encoder: *mut c_void);
    fn vnt_linux_encoder_update_rate(encoder: *mut c_void, kbps: i32) -> bool;
    fn vnt_linux_encode(encoder: *mut c_void, nv12: *const u8, pts: i64, idr: bool) -> i32;
    fn vnt_linux_packet(
        encoder: *mut c_void,
        data: *mut *const u8,
        pts: *mut i64,
        keyframe: *mut bool,
    ) -> i32;
}

struct Hardware(NonNull<c_void>);
// FFmpeg objects move with their owning worker and are accessed through &mut only.
unsafe impl Send for Hardware {}
impl Drop for Hardware {
    fn drop(&mut self) {
        unsafe { vnt_linux_encoder_destroy(self.0.as_ptr()) }
    }
}
struct Encoder {
    codec: Codec,
    allow_software: bool,
    params: Option<EncodeParams>,
    hardware: Option<Hardware>,
    software: Option<OpenH264Encoder>,
    name: &'static str,
    idr: bool,
    nv12: Vec<u8>,
}

pub fn create(codec: Codec, mode: EncoderMode) -> Result<Box<dyn VideoEncoder>, EncodeError> {
    if mode == EncoderMode::Software {
        return if codec == Codec::H264 {
            Ok(Box::new(OpenH264Encoder::new()?))
        } else {
            Err(EncodeError::Unsupported)
        };
    }
    if codec == Codec::Av1 {
        return Err(EncodeError::Unsupported);
    }
    Ok(Box::new(Encoder {
        codec,
        allow_software: mode == EncoderMode::Auto && codec == Codec::H264,
        params: None,
        hardware: None,
        software: None,
        name: "FFmpeg",
        idr: true,
        nv12: Vec::new(),
    }))
}
impl VideoEncoder for Encoder {
    fn codec(&self) -> Codec {
        self.codec
    }
    fn name(&self) -> &str {
        self.name
    }
    fn is_hardware(&self) -> bool {
        self.software.is_none()
    }
    fn fallback_reason(&self) -> &str {
        if self.software.is_some() {
            "VA-API / NVENC 不可用"
        } else {
            ""
        }
    }
    fn reconfigure(
        &mut self,
        p: &EncodeParams,
        quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        if self.params == Some(*p) {
            return Ok(ReconfigureResult::Unchanged);
        }
        if let Some(encoder) = &mut self.software {
            let result = encoder.reconfigure(p, quality)?;
            self.params = Some(*p);
            return Ok(result);
        }
        if let (Some(old), Some(encoder)) = (self.params, &self.hardware) {
            p.validate()?;
            let rates_only = EncodeParams {
                bitrate_kbps: p.bitrate_kbps,
                peak_bitrate_kbps: p.peak_bitrate_kbps,
                ..old
            };
            if rates_only == *p {
                // Both hardware encoders use CBR. A peak-only change has no effect.
                if old.bitrate_kbps == p.bitrate_kbps {
                    self.params = Some(*p);
                    return Ok(ReconfigureResult::Unchanged);
                }
                if unsafe {
                    vnt_linux_encoder_update_rate(encoder.0.as_ptr(), p.bitrate_kbps as i32)
                } {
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
        let mut backend = 0;
        let encoder = unsafe {
            vnt_linux_encoder_create(
                self.codec == Codec::Hevc,
                p.width,
                p.height,
                p.fps,
                p.bitrate_kbps,
                p.gop.max(1),
                &mut backend,
            )
        };
        if let Some(handle) = NonNull::new(encoder) {
            self.hardware = Some(Hardware(handle));
            self.software = None;
            self.name = if backend == 1 {
                "FFmpeg VA-API"
            } else {
                "FFmpeg NVENC"
            };
            self.nv12
                .resize(p.width as usize * p.height as usize * 3 / 2, 0);
        } else if self.allow_software {
            let mut encoder = OpenH264Encoder::new()?;
            encoder.configure(p)?;
            self.software = Some(encoder);
            self.hardware = None;
            self.name = "openh264";
        } else {
            return Err(EncodeError::Create("VA-API / NVENC 初始化失败".into()));
        }
        self.params = Some(*p);
        self.idr = true;
        Ok(())
    }
    fn encode(
        &mut self,
        bgra: &[u8],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        if let Some(encoder) = &mut self.software {
            return encoder.encode(bgra, pts, out);
        }
        let p = self.params.ok_or(EncodeError::Unsupported)?;
        let encoder = self
            .hardware
            .as_ref()
            .ok_or(EncodeError::Unsupported)?
            .0
            .as_ptr();
        let (w, h) = (p.width as usize, p.height as usize);
        if bgra.len() != w * h * 4 {
            return Err(EncodeError::Encode("BGRA 长度与画面尺寸不匹配".into()));
        }
        color::bgra_to_nv12(bgra, w, h, &mut self.nv12);
        let result = unsafe { vnt_linux_encode(encoder, self.nv12.as_ptr(), pts as i64, self.idr) };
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
    fn force_keyframe(&mut self) -> Result<(), EncodeError> {
        if let Some(encoder) = &mut self.software {
            return encoder.force_keyframe();
        }
        self.idr = true;
        Ok(())
    }
}

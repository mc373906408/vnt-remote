//! Vendor encoding on the capture D3D11 device, with same-codec fallbacks.
use super::*;
use std::{
    ffi::{c_char, c_void, CStr},
    ptr::NonNull,
};

#[repr(C)]
struct Params {
    full_chroma: u32,
    hdr: u32,
    width: u32,
    height: u32,
    fps: u32,
    kbps: u32,
    gop: u32,
    quality: u32,
}
unsafe extern "C" {
    fn vnt_encoder_error() -> *const c_char;
    fn vnt_encoder_create(
        device: *mut c_void,
        params: *const Params,
        codec: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn vnt_encoder_create_adapter(
        index: u32,
        params: *const Params,
        codec: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn vnt_encoder_adapter_count() -> u32;
    fn vnt_encoder_destroy(encoder: *mut c_void);
    fn vnt_encoder_name(encoder: *mut c_void) -> *const c_char;
    fn vnt_encoder_identity(encoder: *mut c_void) -> *const c_char;
    fn vnt_encoder_stages(encoder: *mut c_void, stages: *mut EncodeStages);
    fn vnt_encoder_device(encoder: *mut c_void) -> *mut c_void;
    fn vnt_texture_device(texture: *mut c_void) -> *mut c_void;
    fn vnt_encoder_bitrate(encoder: *mut c_void, kbps: u32) -> i32;
    fn vnt_encoder_encode(
        encoder: *mut c_void,
        texture: *mut c_void,
        capture_handle: *mut c_void,
        crop: *const u32,
        pixels: *const u8,
        size: usize,
        pts: u64,
        key: i32,
        data: *mut *const u8,
        length: *mut usize,
        out_pts: *mut u64,
        out_key: *mut i32,
    ) -> i32;
}
fn error() -> EncodeError {
    EncodeError::Encode(
        unsafe { CStr::from_ptr(vnt_encoder_error()) }
            .to_string_lossy()
            .into_owned(),
    )
}
pub struct NativeEncoder {
    handle: NonNull<c_void>,
    name: String,
    pub identity: String,
    codec: vnt_proto::Codec,
    params: EncodeParams,
    quality: QualityTier,
    keyframe: bool,
    attempted_source: usize,
}
// All calls are serialized by the host encoder worker. The native device
// context uses ID3D11Multithread protection when shared with capture.
unsafe impl Send for NativeEncoder {}
impl Drop for NativeEncoder {
    fn drop(&mut self) {
        unsafe { vnt_encoder_destroy(self.handle.as_ptr()) }
    }
}
impl NativeEncoder {
    fn new(
        codec: vnt_proto::Codec,
        params: &EncodeParams,
        quality: QualityTier,
        device: *mut c_void,
    ) -> Result<Self, EncodeError> {
        Self::open(codec, params, quality, device, None)
    }
    fn open(
        codec: vnt_proto::Codec,
        params: &EncodeParams,
        quality: QualityTier,
        device: *mut c_void,
        adapter: Option<u32>,
    ) -> Result<Self, EncodeError> {
        params.validate()?;
        let p = Params {
            full_chroma: u32::from(params.full_chroma),
            hdr: u32::from(params.hdr),
            width: params.width,
            height: params.height,
            fps: params.fps,
            kbps: params.bitrate_kbps,
            gop: params.gop,
            quality: quality as u32,
        };
        let mut raw = std::ptr::null_mut();
        let id = match codec {
            vnt_proto::Codec::H264 => 1,
            vnt_proto::Codec::Hevc => 2,
            vnt_proto::Codec::Av1 => 3,
        };
        if unsafe {
            match adapter {
                Some(index) => vnt_encoder_create_adapter(index, &p, id, &mut raw),
                None => vnt_encoder_create(device, &p, id, &mut raw),
            }
        } != 0
        {
            return Err(error());
        }
        let handle = NonNull::new(raw).ok_or(EncodeError::Unsupported)?;
        Ok(Self {
            handle,
            name: unsafe { CStr::from_ptr(vnt_encoder_name(raw)) }
                .to_string_lossy()
                .into_owned(),
            identity: unsafe { CStr::from_ptr(vnt_encoder_identity(raw)) }
                .to_string_lossy()
                .into_owned(),
            codec,
            params: *params,
            quality,
            keyframe: true,
            attempted_source: device as usize,
        })
    }
    fn device(&self) -> *mut c_void {
        unsafe { vnt_encoder_device(self.handle.as_ptr()) }
    }
    fn submit(
        &mut self,
        texture: *mut c_void,
        capture_handle: *mut c_void,
        crop: [u32; 4],
        pixels: &[u8],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        let (mut data, mut length, mut timestamp, mut key) = (std::ptr::null(), 0, 0, 0);
        if unsafe {
            vnt_encoder_encode(
                self.handle.as_ptr(),
                texture,
                capture_handle,
                crop.as_ptr(),
                pixels.as_ptr(),
                pixels.len(),
                pts,
                i32::from(self.keyframe),
                &mut data,
                &mut length,
                &mut timestamp,
                &mut key,
            )
        } != 0
        {
            return Err(error());
        }
        if data.is_null() || length == 0 || length > 8 * 1024 * 1024 {
            return Err(EncodeError::Encode(
                "Native encoder produced no bounded output".into(),
            ));
        }
        if self.params.hdr
            && key != 0
            && !(if self.params.full_chroma {
                crate::dependencies::is_hevc_hdr444
            } else {
                crate::dependencies::is_hevc_hdr10
            })(unsafe { std::slice::from_raw_parts(data, length) })
        {
            return Err(EncodeError::Encode("硬件编码未保持 10-bit HDR".into()));
        }
        if self.params.full_chroma
            && !self.params.hdr
            && key != 0
            && !crate::dependencies::is_hevc_444_8(unsafe {
                std::slice::from_raw_parts(data, length)
            })
        {
            return Err(EncodeError::Encode("NVENC 未保持 8-bit 4:4:4".into()));
        }
        out.push(EncodedPacket {
            encode_end_us: None,
            keyframe: key != 0,
            pts_ms: timestamp,
            data: unsafe { std::slice::from_raw_parts(data, length) }.to_vec(),
        });
        self.keyframe = false;
        Ok(())
    }
}
impl VideoEncoder for NativeEncoder {
    fn last_stages(&self) -> Option<EncodeStages> {
        let mut stages = EncodeStages::default();
        unsafe {
            vnt_encoder_stages(self.handle.as_ptr(), &mut stages);
        }
        Some(stages)
    }
    fn codec(&self) -> vnt_proto::Codec {
        self.codec
    }
    fn is_hardware(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn runtime_capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities {
            gpu_transform: true,
            bitrate_reconfigure: true,
            quality_tiers: true,
        }
    }
    fn configure(&mut self, params: &EncodeParams) -> Result<(), EncodeError> {
        self.reconfigure(params, self.quality).map(|_| ())
    }
    fn reconfigure(
        &mut self,
        params: &EncodeParams,
        quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        params.validate()?;
        if *params == self.params && quality == self.quality {
            return Ok(ReconfigureResult::Unchanged);
        }
        if params.hdr == self.params.hdr
            && params.full_chroma == self.params.full_chroma
            && params.width == self.params.width
            && params.height == self.params.height
            && params.fps == self.params.fps
            && params.gop == self.params.gop
            && quality == self.quality
        {
            match unsafe { vnt_encoder_bitrate(self.handle.as_ptr(), params.bitrate_kbps) } {
                0 => {
                    self.params = *params;
                    return Ok(ReconfigureResult::Applied);
                }
                1 => {} // Backend explicitly requires a replacement.
                _ => return Err(error()),
            }
        }
        let mut replacement = Self::new(self.codec, params, quality, self.device())?;
        replacement.attempted_source = self.attempted_source;
        *self = replacement;
        Ok(ReconfigureResult::Rebuilt {
            quality_applied: true,
        })
    }
    fn encode_native(
        &mut self,
        frame: &screencap::NativeFrame,
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        self.encode_native_region(frame, [0, 0, frame.width, frame.height], pts, out)
    }
    fn encode_native_region(
        &mut self,
        frame: &screencap::NativeFrame,
        crop: [u32; 4],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        let device = unsafe { vnt_texture_device(frame.texture_ptr()) };
        if device != self.device() && self.attempted_source != device as usize {
            self.attempted_source = device as usize;
            match Self::new(self.codec, &self.params, self.quality, device) {
                Ok(mut replacement)=>{replacement.attempted_source=device as usize;*self=replacement;},
                Err(error)=>log::warn!("Capture adapter encoder unavailable ({error}); probing synchronized shared D3D11 transfer"),
            }
        }
        self.submit(
            frame.texture_ptr(),
            frame.shared_handle(),
            crop,
            &[],
            pts,
            out,
        )?;
        Ok(true)
    }
    fn encode(
        &mut self,
        pixels: &[u8],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        self.submit(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            [0; 4],
            pixels,
            pts,
            out,
        )
    }
    fn force_keyframe(&mut self) -> Result<(), EncodeError> {
        self.keyframe = true;
        Ok(())
    }
}

pub struct WindowsEncoder {
    codec: vnt_proto::Codec,
    active: Box<dyn VideoEncoder>,
    native_attempted: bool,
    native_active: bool,
    params: Option<EncodeParams>,
    quality: QualityTier,
    attempted_capture: usize,
}
impl WindowsEncoder {
    pub fn new(codec: vnt_proto::Codec) -> Result<Self, EncodeError> {
        Ok(Self {
            codec,
            active: fallback(codec, true)?,
            native_attempted: false,
            native_active: false,
            params: None,
            quality: QualityTier::Speed,
            attempted_capture: 0,
        })
    }
    fn recover(&mut self) -> Result<(), EncodeError> {
        let params = self.params.ok_or(EncodeError::Unsupported)?;
        // Build and configure before dropping the previous usable instance.
        for hardware in [true, false] {
            if let Ok(mut replacement) = fallback(self.codec, hardware) {
                if replacement.configure(&params).is_ok() {
                    log::warn!(
                        "Native vendor encode unavailable; same-codec fallback: {}",
                        replacement.name()
                    );
                    self.active = replacement;
                    self.native_active = false;
                    return self.active.force_keyframe();
                }
            }
        }
        Err(EncodeError::Unsupported)
    }
}
fn fallback(codec: vnt_proto::Codec, hardware: bool) -> Result<Box<dyn VideoEncoder>, EncodeError> {
    if hardware {
        if let Ok(encoder) = mf::MfEncoder::new(codec) {
            return Ok(Box::new(encoder));
        }
    }
    super::create_encoder(codec, false)
}
impl VideoEncoder for WindowsEncoder {
    fn last_stages(&self) -> Option<EncodeStages> {
        self.active.last_stages()
    }
    fn codec(&self) -> vnt_proto::Codec {
        self.codec
    }
    fn is_hardware(&self) -> bool {
        self.active.is_hardware()
    }
    fn name(&self) -> &str {
        self.active.name()
    }
    fn runtime_capabilities(&self) -> RuntimeCapabilities {
        self.active.runtime_capabilities()
    }
    fn configure(&mut self, params: &EncodeParams) -> Result<(), EncodeError> {
        self.reconfigure(params, self.quality).map(|_| ())
    }
    fn reconfigure(
        &mut self,
        params: &EncodeParams,
        quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        if !self.native_attempted {
            self.native_attempted = true;
            match NativeEncoder::new(self.codec, params, quality, std::ptr::null_mut()) {
                Ok(encoder) => {
                    log::info!(
                        "Native encoder selected: {} ({})",
                        encoder.name,
                        encoder.identity
                    );
                    self.active = Box::new(encoder);
                    self.native_active = true;
                    self.params = Some(*params);
                    self.quality = quality;
                    return Ok(ReconfigureResult::Rebuilt {
                        quality_applied: true,
                    });
                }
                Err(error) => log::warn!("Native encoder unavailable on default adapter: {error}"),
            }
        }
        let result = self.active.reconfigure(params, quality)?;
        self.params = Some(*params);
        self.quality = quality;
        Ok(result)
    }
    fn encode_native(
        &mut self,
        frame: &screencap::NativeFrame,
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        self.encode_native_region(frame, [0, 0, frame.width, frame.height], pts, out)
    }
    fn encode_native_region(
        &mut self,
        frame: &screencap::NativeFrame,
        crop: [u32; 4],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        let device = unsafe { vnt_texture_device(frame.texture_ptr()) };
        if !self.native_active && self.attempted_capture != device as usize {
            self.attempted_capture = device as usize;
            if let Some(params) = self.params {
                match NativeEncoder::new(self.codec, &params, self.quality, device) {
                    Ok(encoder) => {
                        log::info!(
                            "Capture adapter encoder selected: {} ({})",
                            encoder.name,
                            encoder.identity
                        );
                        self.active = Box::new(encoder);
                        self.native_active = true;
                    }
                    Err(error) => log::warn!(
                        "Capture adapter GPU encoder unavailable: {error}; using {}",
                        self.active.name()
                    ),
                }
            }
        }
        let result = if self.native_active {
            self.active.encode_native_region(frame, crop, pts, out)
        } else if crop == [0, 0, frame.width, frame.height]
            && self
                .params
                .is_some_and(|p| p.width == frame.width && p.height == frame.height)
        {
            self.active.encode_native(frame, pts, out)
        } else {
            Ok(false)
        };
        match result {
            Err(error)
                if self.native_active && !self.params.is_some_and(|p| p.full_chroma || p.hdr) =>
            {
                self.attempted_capture = device as usize;
                log::warn!(
                    "Vendor/shared GPU path failed: {error}; explicit CPU readback fallback"
                );
                self.recover()?;
                Ok(false)
            }
            other => other,
        }
    }
    fn encode(
        &mut self,
        pixels: &[u8],
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        match self.active.encode(pixels, pts, out) {
            Err(error)
                if self.native_active && !self.params.is_some_and(|p| p.full_chroma || p.hdr) =>
            {
                log::warn!("Vendor encode failed: {error}");
                self.recover()?;
                self.active.encode(pixels, pts, out)
            }
            other => other,
        }
    }
    fn force_keyframe(&mut self) -> Result<(), EncodeError> {
        self.active.force_keyframe()
    }
}

pub fn probe_caps() -> Vec<EncoderCap> {
    // No persisted positive capability based on enumeration: every process
    // samples the installed driver/runtime. Identity includes GPU, LUID,
    // driver version and pinned backend version for reports/cache consumers.
    let params = EncodeParams::new(640, 360, 60, 2000);
    let pixels = vec![128; params.width as usize * params.height as usize * 4];
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<std::collections::HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut caps = Vec::new();
    for adapter in 0..unsafe { vnt_encoder_adapter_count() } {
        for codec in [
            vnt_proto::Codec::Av1,
            vnt_proto::Codec::Hevc,
            vnt_proto::Codec::H264,
        ] {
            let Ok(mut encoder) = NativeEncoder::open(
                codec,
                &params,
                QualityTier::Speed,
                std::ptr::null_mut(),
                Some(adapter),
            ) else {
                continue;
            };
            let key = format!("{}:{codec:?}", encoder.identity);
            let previous = cache.lock().unwrap().get(&key).copied();
            let supported = previous.unwrap_or_else(|| {
                let mut packets = Vec::new();
                let supported = encoder.encode(&pixels, 0, &mut packets).is_ok()
                    && packets.iter().any(|p| p.keyframe && !p.data.is_empty());
                let mut entries = cache.lock().unwrap();
                if entries.len() > 128 {
                    entries.clear();
                }
                entries.insert(key, supported);
                supported
            });
            if supported {
                caps.push(EncoderCap {
                    hevc_hdr: false,
                    hevc_hdr444: false,
                    hevc444: false,
                    codec,
                    hardware: true,
                    name: encoder.name.clone(),
                });
            }
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires the installed Intel/NVIDIA/AMD driver and GPU"]
    fn native_vendor_samples_and_checked_bitrate_reset() {
        for codec in [vnt_proto::Codec::H264, vnt_proto::Codec::Hevc] {
            let mut p = EncodeParams::new(1920, 1080, 60, 12000);
            let mut encoder =
                NativeEncoder::new(codec, &p, QualityTier::Speed, std::ptr::null_mut()).unwrap();
            let pixels = vec![128; p.width as usize * p.height as usize * 4];
            let mut packets = Vec::new();
            for frame in 0..120 {
                if frame == 60 {
                    p.bitrate_kbps = 6000;
                    let applied = encoder.reconfigure(&p, QualityTier::Speed).unwrap();
                    eprintln!("{} {:?} reconfigure: {:?}", encoder.name, codec, applied);
                }
                encoder
                    .encode(&pixels, frame * 1000 / 60, &mut packets)
                    .unwrap();
            }
            assert_eq!(packets.len(), 120);
            assert!(packets[0].keyframe);
            assert!(packets.iter().all(|p| !p.data.is_empty()));
            eprintln!(
                "{} {:?}: 120 frames, {}",
                encoder.name, codec, encoder.identity
            );
        }
    }

    #[test]
    #[ignore = "requires an Intel QSV adapter; verifies hardware rate changes without replacement"]
    fn qsv_rate_adaptation_preserves_the_encoder_and_emits_valid_in_band_keyframes() {
        for codec in [vnt_proto::Codec::H264, vnt_proto::Codec::Hevc] {
            let mut params = EncodeParams::new(1920, 1080, 60, 30000);
            params.gop = 600;
            let mut encoder =
                NativeEncoder::new(codec, &params, QualityTier::Speed, std::ptr::null_mut())
                    .unwrap();
            assert!(
                encoder.name().starts_with("QSV"),
                "this acceptance test requires Intel QSV"
            );
            let handle = encoder.handle;
            let pixels = vec![128; params.width as usize * params.height as usize * 4];
            let mut tracker = crate::dependencies::FrameTracker::new(codec);
            let mut frame = 0;
            for kbps in [30000, 8000, 14000, 21000, 30000] {
                params.bitrate_kbps = kbps;
                let applied = encoder.reconfigure(&params, QualityTier::Speed).unwrap();
                assert!(
                    !matches!(applied, ReconfigureResult::Rebuilt { .. }),
                    "{codec:?} at {kbps}: {applied:?}"
                );
                assert_eq!(encoder.handle, handle);
                for i in 0..30 {
                    let mut output = Vec::new();
                    let pts = frame * 1000 / 60;
                    encoder.encode(&pixels, pts, &mut output).unwrap();
                    assert_eq!(output.len(), 1);
                    assert_eq!(output[0].pts_ms, pts);
                    let dependency = tracker.frame(&output[0].data, output[0].keyframe);
                    assert!(!dependency.unknown);
                    if i == 0 {
                        assert!(output[0].keyframe && dependency.independent);
                    }
                    assert_eq!(
                        dependency.epoch, 1,
                        "an in-band reset keeps the transport epoch"
                    );
                    frame += 1;
                }
                eprintln!("{codec:?} {kbps} kbps: {applied:?}, encoder retained, independently decodable keyframe");
            }
        }
    }
}

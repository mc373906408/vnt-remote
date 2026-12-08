use crate::*;
pub struct VtEncoder {
    codec: vnt_proto::Codec,
    encoder: vnt_macos::Encoder,
    params: EncodeParams,
    key: bool,
    quality: Option<QualityTier>,
    buffer: Vec<u8>,
    stages: EncodeStages,
}
impl VtEncoder {
    pub fn new(codec: vnt_proto::Codec) -> Result<Self, EncodeError> {
        if codec == vnt_proto::Codec::Av1 {
            return Err(EncodeError::Unsupported);
        }
        let params = EncodeParams::new(1280, 720, 30, 4000);
        let encoder = vnt_macos::Encoder::open(
            codec == vnt_proto::Codec::Hevc,
            params.width,
            params.height,
            params.fps,
            params.bitrate_kbps,
        )
        .map_err(EncodeError::Create)?;
        let quality = (encoder.capabilities() & 4 != 0).then_some(QualityTier::Speed);
        Ok(Self {
            codec,
            encoder,
            params,
            key: true,
            quality,
            buffer: vec![0; 8 * 1024 * 1024],
            stages: EncodeStages::default(),
        })
    }
    fn frame(
        &mut self,
        native: Option<&vnt_macos::NativeFrame>,
        pixels: &[u8],
        crop: [u32; 4],
        pts_ms: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        let (n, keyframe, stages) = self
            .encoder
            .encode(native, pixels, crop, pts_ms, self.key, &mut self.buffer)
            .map_err(EncodeError::Encode)?;
        self.stages = EncodeStages {
            transfer_us: stages.transfer_us,
            transform_us: stages.transform_us,
            codec_us: stages.codec_us,
        };
        if n > 0 {
            self.key = false;
            out.push(EncodedPacket {
                keyframe,
                pts_ms,
                data: self.buffer[..n].to_vec(),
            });
        }
        Ok(())
    }
}
impl VideoEncoder for VtEncoder {
    fn last_stages(&self) -> Option<EncodeStages> {
        Some(self.stages)
    }
    fn runtime_capabilities(&self) -> RuntimeCapabilities {
        let caps = self.encoder.capabilities();
        RuntimeCapabilities {
            gpu_transform: caps & 1 != 0,
            bitrate_reconfigure: caps & 2 != 0,
            quality_tiers: caps & 4 != 0,
        }
    }
    fn reconfigure(
        &mut self,
        params: &EncodeParams,
        quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        params.validate()?;
        if *params == self.params && Some(quality) == self.quality {
            return Ok(ReconfigureResult::Unchanged);
        }
        let mut bitrate_only = self.params;
        bitrate_only.bitrate_kbps = params.bitrate_kbps;
        if *params == bitrate_only
            && Some(quality) == self.quality
            && self.encoder.set_bitrate(params.bitrate_kbps)
        {
            self.params = *params;
            return Ok(ReconfigureResult::Applied);
        }
        // Construct first. Unsupported properties or creation failure leave the
        // current session usable and do not report requested parameters as applied.
        let replacement = vnt_macos::Encoder::configured(
            self.codec == vnt_proto::Codec::Hevc,
            params.width,
            params.height,
            params.fps,
            params.bitrate_kbps,
            params.gop,
            quality as u32,
        )
        .map_err(EncodeError::Reconfigure)?;
        let quality_applied = replacement.capabilities() & 4 != 0;
        self.encoder = replacement;
        self.params = *params;
        self.quality = quality_applied.then_some(quality);
        self.key = true;
        Ok(ReconfigureResult::Rebuilt { quality_applied })
    }
    fn codec(&self) -> vnt_proto::Codec {
        self.codec
    }
    fn is_hardware(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        "VideoToolbox"
    }
    fn configure(&mut self, params: &EncodeParams) -> Result<(), EncodeError> {
        self.reconfigure(params, self.quality.unwrap_or_default())?;
        Ok(())
    }
    fn encode(
        &mut self,
        bgra: &[u8],
        pts_ms: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        if bgra.len() != self.params.width as usize * self.params.height as usize * 4 {
            return Err(EncodeError::Encode("BGRA 尺寸不匹配".into()));
        }
        self.frame(
            None,
            bgra,
            [0, 0, self.params.width, self.params.height],
            pts_ms,
            out,
        )
    }
    fn encode_native_region(
        &mut self,
        frame: &vnt_macos::NativeFrame,
        crop: [u32; 4],
        pts_ms: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        self.frame(Some(frame), &[], crop, pts_ms, out)?;
        Ok(true)
    }
    fn encode_native(
        &mut self,
        frame: &vnt_macos::NativeFrame,
        pts_ms: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<bool, EncodeError> {
        self.encode_native_region(frame, [0, 0, frame.width, frame.height], pts_ms, out)
    }
    fn force_keyframe(&mut self) -> Result<(), EncodeError> {
        self.key = true;
        Ok(())
    }
}

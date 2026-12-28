use crate::*;

#[derive(Default)]
pub struct RegionImage(Option<NativeFrame>);

pub struct VtEncoder {
    codec: vnt_proto::Codec,
    encoder: vnt_macos::Encoder,
    params: EncodeParams,
    key: bool,
    buffer: Vec<u8>,
    stages: EncodeStages,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}
impl VtEncoder {
    pub fn new(codec: vnt_proto::Codec) -> Result<Self, EncodeError> {
        Self::configured(codec, EncodeParams::new(1280, 720, 30, 4000))
    }
    pub(super) fn configured(
        codec: vnt_proto::Codec,
        params: EncodeParams,
    ) -> Result<Self, EncodeError> {
        if codec == vnt_proto::Codec::Av1 {
            return Err(EncodeError::Unsupported);
        }
        let encoder = vnt_macos::Encoder::configured_picture(
            codec == vnt_proto::Codec::Hevc,
            params.full_chroma,
            params.hdr,
            params.width,
            params.height,
            params.fps,
            params.bitrate_kbps,
            params.gop,
            QualityTier::Speed as u32,
            params.atlas_qp,
        )
        .map_err(EncodeError::Create)?;
        Ok(Self {
            codec,
            encoder,
            params,
            key: true,
            buffer: vec![0; 8 * 1024 * 1024],
            stages: EncodeStages::default(),
            wake: None,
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
        if self.wake.is_some() {
            self.encoder
                .submit(native, pixels, crop, pts_ms, self.key)
                .map_err(EncodeError::Encode)?;
            self.key = false;
            return Ok(());
        }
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
            if self.params.hdr
                && keyframe
                && !(if self.params.full_chroma {
                    dependencies::is_hevc_hdr444
                } else {
                    dependencies::is_hevc_hdr10
                })(&self.buffer[..n])
            {
                return Err(EncodeError::Encode("VideoToolbox 未保持 10-bit HDR".into()));
            }
            if self.params.full_chroma
                && !self.params.hdr
                && keyframe
                && !dependencies::is_hevc_444_8(&self.buffer[..n])
            {
                return Err(EncodeError::Encode(
                    "VideoToolbox 未保持 8-bit 4:4:4".into(),
                ));
            }
            out.push(EncodedPacket {
                encode_end_us: Some(
                    vnt_proto::transport::now_us().saturating_sub(stages.output_delay_us),
                ),
                keyframe,
                pts_ms,
                data: self.buffer[..n].to_vec(),
            });
        }
        Ok(())
    }
}
impl VideoEncoder for VtEncoder {
    fn set_color_depth(&mut self, depth: u32) {
        self.encoder.set_depth(depth);
    }
    fn independent_output(&self) -> bool {
        self.wake.is_some()
    }
    fn set_waker(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) {
        self.encoder.set_waker(wake.clone());
        self.wake = Some(wake);
    }
    fn submission_delay(&self) -> Option<std::time::Duration> {
        self.encoder.submission_delay()
    }
    fn poll_output(&mut self, out: &mut Vec<EncodedPacket>) -> Result<(), EncodeError> {
        while let Some((n, pts_ms, keyframe, stages)) = self
            .encoder
            .receive(&mut self.buffer)
            .map_err(EncodeError::Encode)?
        {
            self.stages = EncodeStages {
                transfer_us: stages.transfer_us,
                transform_us: stages.transform_us,
                codec_us: stages.codec_us,
            };
            if self.params.hdr
                && keyframe
                && !(if self.params.full_chroma {
                    dependencies::is_hevc_hdr444
                } else {
                    dependencies::is_hevc_hdr10
                })(&self.buffer[..n])
            {
                return Err(EncodeError::Encode("VideoToolbox 未保持 10-bit HDR".into()));
            }
            if self.params.full_chroma
                && !self.params.hdr
                && keyframe
                && !dependencies::is_hevc_444_8(&self.buffer[..n])
            {
                return Err(EncodeError::Encode(
                    "VideoToolbox 未保持 8-bit 4:4:4".into(),
                ));
            }
            out.push(EncodedPacket {
                encode_end_us: Some(
                    vnt_proto::transport::now_us().saturating_sub(stages.output_delay_us),
                ),
                keyframe,
                pts_ms,
                data: self.buffer[..n].to_vec(),
            });
        }
        Ok(())
    }

    fn last_stages(&self) -> Option<EncodeStages> {
        Some(self.stages)
    }
    fn runtime_capabilities(&self) -> RuntimeCapabilities {
        let caps = self.encoder.capabilities();
        RuntimeCapabilities {
            gpu_transform: caps & 1 != 0,
            bitrate_reconfigure: caps & 2 != 0,
            // A real-time remote desktop always prefers encoder throughput.
            // The VT hint is not a user-visible image-quality tier: bitrate,
            // chroma and HDR still control the requested output quality.
            quality_tiers: false,
        }
    }
    fn reconfigure(
        &mut self,
        params: &EncodeParams,
        _quality: QualityTier,
    ) -> Result<ReconfigureResult, EncodeError> {
        // Match uulan's real-time policy. Disabling this hint for "Balanced"
        // spends extra hardware time refining compression at the same bitrate.
        let quality = QualityTier::Speed;
        params.validate()?;
        if *params == self.params {
            return Ok(ReconfigureResult::Unchanged);
        }
        let mut bitrate_only = self.params;
        bitrate_only.bitrate_kbps = params.bitrate_kbps;
        if *params == bitrate_only && self.encoder.set_bitrate(params.bitrate_kbps) {
            self.params = *params;
            return Ok(ReconfigureResult::Applied);
        }
        // Construct first. Unsupported properties or creation failure leave the
        // current session usable and do not report requested parameters as applied.
        let mut replacement = vnt_macos::Encoder::configured_picture(
            self.codec == vnt_proto::Codec::Hevc,
            params.full_chroma,
            params.hdr,
            params.width,
            params.height,
            params.fps,
            params.bitrate_kbps,
            params.gop,
            quality as u32,
            params.atlas_qp,
        )
        .map_err(EncodeError::Reconfigure)?;
        let quality_applied = replacement.capabilities() & 4 != 0;
        if let Some(wake) = &self.wake {
            replacement.set_waker(wake.clone());
        }
        self.encoder = replacement;
        self.params = *params;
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
        self.reconfigure(params, QualityTier::Speed)?;
        Ok(())
    }
    fn encode(
        &mut self,
        bgra: &[u8],
        pts_ms: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        if self.params.atlas_qp == 0
            && bgra.len() != self.params.width as usize * self.params.height as usize * 4
        {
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
    fn region_image(
        &mut self,
        frame: &NativeFrame,
        crop: [u32; 4],
        current: &mut RegionImage,
        previous: Option<&RegionImage>,
        mask: &mut Vec<u32>,
    ) -> Result<bool, EncodeError> {
        // Release the recycled picture before asking the bounded pool for a slot.
        current.0 = None;
        let base = previous.and_then(|image| image.0.as_ref());
        current.0 = Some(
            self.encoder
                .region_image(frame, crop, base, mask)
                .map_err(EncodeError::Encode)?,
        );
        Ok(true)
    }
    fn encode_atlas(
        &mut self,
        image: &RegionImage,
        plan: &vnt_regions::Plan,
        pts: u64,
        out: &mut Vec<EncodedPacket>,
    ) -> Result<(), EncodeError> {
        let source = image.0.as_ref().ok_or(EncodeError::Unsupported)?;
        let copies = crate::region::atlas_copies(plan)?;
        let atlas = self
            .encoder
            .region_atlas(source, &copies, plan.packed_444)
            .map_err(EncodeError::Encode)?;
        self.frame(
            Some(&atlas),
            &[],
            [0, 0, atlas.width, atlas.height],
            pts,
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

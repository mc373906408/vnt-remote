//! D3D11 BGRA -> NV12 video processor and MF-owned bounded sample pool.
use super::*;
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::Common::*};

pub(super) struct GpuInput {
    source: (u32, u32),
    device: ID3D11Device,
    video: ID3D11VideoDevice,
    context: ID3D11DeviceContext,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    pub manager: IMFDXGIDeviceManager,
    allocator: IMFVideoSampleAllocatorEx,
}

// Fixed to the encoder worker. D3D11 immediate context is multithread protected.
unsafe impl Send for GpuInput {}
impl GpuInput {
    pub fn new(frame: &screencap::NativeFrame, p: &EncodeParams) -> Result<Self, EncodeError> {
        unsafe {
            let texture = ID3D11Texture2D::from_raw_borrowed(&frame.texture_ptr())
                .ok_or(EncodeError::Unsupported)?
                .clone();
            let device: ID3D11Device = texture.GetDevice()?;
            let context = device.GetImmediateContext()?;
            let multi: ID3D11Multithread = context.cast()?;
            let _ = multi.SetMultithreadProtected(true);
            let video: ID3D11VideoDevice = device.cast()?;
            let video_context: ID3D11VideoContext = context.cast()?;
            let enumerator =
                video.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL {
                        Numerator: p.fps,
                        Denominator: 1,
                    },
                    InputWidth: frame.width,
                    InputHeight: frame.height,
                    OutputFrameRate: DXGI_RATIONAL {
                        Numerator: p.fps,
                        Denominator: 1,
                    },
                    OutputWidth: p.width,
                    OutputHeight: p.height,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                })?;
            let processor = video.CreateVideoProcessor(&enumerator, 0)?;
            // Require explicit color space support rather than silently producing
            // driver-default BT.601/full-range video.
            let colors: ID3D11VideoContext1 = video_context.cast()?;
            colors.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            colors.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
            );
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&device, token)?;
            let mut raw = std::ptr::null_mut();
            MFCreateVideoSampleAllocatorEx(&IMFVideoSampleAllocatorEx::IID, &mut raw)?;
            let allocator = IMFVideoSampleAllocatorEx::from_raw(raw);
            allocator.SetDirectXManager(&manager)?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.unwrap();
            attrs.SetUINT32(
                &MF_SA_D3D11_BINDFLAGS,
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            )?;
            attrs.SetUINT32(&MF_SA_BUFFERS_PER_SAMPLE, 1)?;
            let media = MFCreateMediaType()?;
            media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            set_frame_layout(&media, p, true)?;
            allocator.InitializeSampleAllocatorEx(2, 4, &attrs, &media)?;
            Ok(Self {
                source: (frame.width, frame.height),
                device,
                video,
                context,
                video_context,
                enumerator,
                processor,
                manager,
                allocator,
            })
        }
    }
    pub fn same_device(&self, frame: &screencap::NativeFrame) -> bool {
        if self.source != (frame.width, frame.height) {
            return false;
        }
        unsafe {
            ID3D11Texture2D::from_raw_borrowed(&frame.texture_ptr())
                .and_then(|t| t.GetDevice().ok())
                .is_some_and(|d| d == self.device)
        }
    }
    pub fn sample(
        &self,
        frame: &screencap::NativeFrame,
        crop: [u32; 4],
        pts: u64,
        p: &EncodeParams,
        first: bool,
    ) -> Result<Option<IMFSample>, EncodeError> {
        let _source_guard = frame
            .lock_texture()
            .map_err(|error| EncodeError::Encode(error.to_string()))?;
        unsafe {
            let sample = match self.allocator.AllocateSample() {
                Ok(sample) => sample,
                Err(e) if e.code() == MF_E_SAMPLEALLOCATOR_EMPTY => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            let buffer: IMFDXGIBuffer = sample
                .GetBufferByIndex(0)?
                .cast()
                .map_err(|e| EncodeError::Encode(format!("GPU sample buffer: {e}")))?;
            let mut raw = std::ptr::null_mut();
            buffer
                .GetResource(&ID3D11Texture2D::IID, &mut raw)
                .map_err(|e| EncodeError::Encode(format!("GPU sample resource: {e}")))?;
            let output = ID3D11Texture2D::from_raw(raw);
            let input = ID3D11Texture2D::from_raw_borrowed(&frame.texture_ptr())
                .unwrap()
                .clone();
            let mut iv = None;
            self.video
                .CreateVideoProcessorInputView(
                    &input,
                    &self.enumerator,
                    &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                        FourCC: 0,
                        ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VPIV {
                                MipSlice: 0,
                                ArraySlice: 0,
                            },
                        },
                    },
                    Some(&mut iv),
                )
                .map_err(|e| EncodeError::Encode(format!("GPU processor input view: {e}")))?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            output.GetDesc(&mut desc);
            let index = buffer.GetSubresourceIndex()?;
            let view = if desc.ArraySize > 1 {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2DARRAY,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2DArray: D3D11_TEX2D_ARRAY_VPOV {
                            MipSlice: 0,
                            FirstArraySlice: index,
                            ArraySize: 1,
                        },
                    },
                }
            } else {
                D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                }
            };
            let mut ov = None;
            self.video
                .CreateVideoProcessorOutputView(&output, &self.enumerator, &view, Some(&mut ov))
                .map_err(|e| {
                    EncodeError::Encode(format!(
                        "GPU processor output view ({desc:?}, index={index}): {e}"
                    ))
                })?;
            use windows::Win32::Foundation::RECT;
            let source = RECT {
                left: crop[0] as i32,
                top: crop[1] as i32,
                right: (crop[0] + crop[2]) as i32,
                bottom: (crop[1] + crop[3]) as i32,
            };
            let destination = RECT {
                left: 0,
                top: 0,
                right: p.width as i32,
                bottom: p.height as i32,
            };
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.processor,
                0,
                true,
                Some(&source),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.processor,
                0,
                true,
                Some(&destination),
            );
            self.video_context.VideoProcessorSetOutputTargetRect(
                &self.processor,
                true,
                Some(&destination),
            );
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(iv),
                ..Default::default()
            };
            let result = self.video_context.VideoProcessorBlt(
                &self.processor,
                &ov.unwrap(),
                0,
                std::slice::from_ref(&stream),
            );
            std::mem::ManuallyDrop::drop(&mut stream.pInputSurface);
            result.map_err(|e| EncodeError::Encode(format!("GPU processor blit: {e}")))?;
            self.context.Flush();
            sample.SetSampleTime((pts * 10_000) as i64)?;
            sample.SetSampleDuration(10_000_000 / p.fps as i64)?;
            sample.SetUINT32(&MFSampleExtension_Discontinuity, u32::from(first))?;
            Ok(Some(sample))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an interactive Windows desktop and D3D11 video processing"]
    fn native_nv12_matches_bt709_limited_cpu_reference() {
        com_init_on_this_thread();
        ensure_mf_started();
        let monitor = screencap::Monitor::primary().unwrap();
        let mut capture =
            screencap::ScreenGrabber::new(&monitor, screencap::CaptureType::Graphics).unwrap();
        let frame = loop {
            match capture.next_native_frame() {
                Ok(Some(frame)) => break frame,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                other => panic!("native capture failed: {other:?}"),
            }
        };
        let p = EncodeParams::new(frame.width, frame.height, 60, 8000);
        let gpu = GpuInput::new(&frame, &p).unwrap();
        let sample = gpu
            .sample(&frame, [0, 0, frame.width, frame.height], 0, &p, true)
            .unwrap()
            .unwrap();
        assert!(!frame.has_cpu_pixels());
        unsafe {
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0).unwrap().cast().unwrap();
            let mut raw = std::ptr::null_mut();
            buffer.GetResource(&ID3D11Texture2D::IID, &mut raw).unwrap();
            let texture = ID3D11Texture2D::from_raw(raw);
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.ArraySize = 1;
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .unwrap();
            let staging = staging.unwrap();
            gpu.context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &texture,
                buffer.GetSubresourceIndex().unwrap(),
                None,
            );
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .unwrap();
            let w = p.width as usize;
            let h = p.height as usize;
            let mut actual = vec![0; w * h * 3 / 2];
            for row in 0..h * 3 / 2 {
                std::ptr::copy_nonoverlapping(
                    (mapped.pData as *const u8).add(row * mapped.RowPitch as usize),
                    actual.as_mut_ptr().add(row * w),
                    w,
                );
            }
            gpu.context.Unmap(&staging, 0);
            let mut expected = vec![0; actual.len()];
            color::bgra_to_nv12(frame.cpu_pixels().unwrap(), w, h, &mut expected);
            for (name, range) in [("Y", 0..w * h), ("UV", w * h..actual.len())] {
                let error: f64 = range
                    .clone()
                    .map(|i| actual[i].abs_diff(expected[i]) as f64)
                    .sum::<f64>()
                    / range.len() as f64;
                eprintln!("GPU BT709 limited {name} mean absolute difference={error:.3}");
                assert!(error < 3.0, "{name} mismatch: {error}");
            }
        }
    }
}

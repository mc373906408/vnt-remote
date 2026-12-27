//! FFmpeg supplies immutable NV12 or I420 planes. GPU resources belong to the drawable,
//! allowing a session to deliver YUV even on machines without a display server.
pub use crate::presentation::{Devices, Viewport};
use crate::{
    cursor::Overlay,
    decoder::{Frame, FrameInfo},
};
use anyhow::{ensure, Context, Result};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
    XlibDisplayHandle, XlibWindowHandle,
};
use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use wgpu::{Device, Queue, Texture, TextureFormat};

pub struct Gpu {
    lost: AtomicBool,
}
impl Gpu {
    pub fn new() -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            lost: AtomicBool::new(false),
        }))
    }
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }
    #[cfg(test)]
    pub fn invalidate(&self) {
        self.lost.store(true, Ordering::Release);
    }
    pub fn native_device(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn probe_import(&self, frame: Arc<Frame>) -> Result<()> {
        let frame = frame.cpu_frame()?;
        for index in 0..plane_count(&frame.info)? {
            plane_bytes(&frame.info, index)?;
        }
        Ok(())
    }
    pub(crate) fn readback_rgba8(
        &self,
        frame: &Arc<Frame>,
        viewport: Viewport,
        cursor: &Overlay,
        mut rgba: Vec<u8>,
    ) -> Result<Vec<u8>> {
        unsafe extern "C" {
            fn vnt_linux_rgba(
                source: *const FrameInfo,
                out: *mut u8,
                width: u32,
                height: u32,
            ) -> bool;
        }
        let (w, h) = (viewport.window_width, viewport.window_height);
        ensure!(
            w > 0 && h > 0 && w <= 16384 && h <= 16384,
            "invalid preview size"
        );
        let frame = frame.cpu_frame()?;
        rgba.resize(w as usize * h as usize * 4, 0);
        ensure!(
            unsafe { vnt_linux_rgba(&frame.info, rgba.as_mut_ptr(), w, h) },
            "libswscale conversion failed"
        );
        if let Some(shape) = &cursor.shape {
            let [left, top, width, height] = cursor.rect;
            let width = (width * w as f32).round() as u32;
            let height = (height * h as f32).round() as u32;
            let x0 = (left * w as f32).round() as i32;
            let y0 = (top * h as f32).round() as i32;
            for y in y0.max(0)..(y0 + height as i32).min(h as i32) {
                for x in x0.max(0)..(x0 + width as i32).min(w as i32) {
                    let sx = (x - x0) as u32 * shape.width / width;
                    let sy = (y - y0) as u32 * shape.height / height;
                    let at = ((sy * shape.width + sx) * 4) as usize;
                    let alpha = u32::from(shape.rgba[at + 3]);
                    let dest = (y as usize * w as usize + x as usize) * 4;
                    for channel in 0..3 {
                        let old = rgba[dest + channel]
                            ^ shape.invert.get(at + channel).copied().unwrap_or(0);
                        rgba[dest + channel] = ((u32::from(old) * (255 - alpha)
                            + u32::from(shape.rgba[at + channel]) * alpha
                            + 127)
                            / 255) as u8;
                    }
                }
            }
        }
        Ok(rgba)
    }
}
fn plane_count(info: &FrameInfo) -> Result<usize> {
    ensure!(
        info.width > 0 && info.height > 0 && info.format <= 1,
        "expected NV12 or I420"
    );
    Ok(if info.format == 1 { 2 } else { 3 })
}
fn plane_bytes(info: &FrameInfo, index: usize) -> Result<&[u8]> {
    let (w, h) = if index == 0 {
        (info.width, info.height)
    } else {
        (
            info.width.div_ceil(2) * (1 + info.format),
            info.height.div_ceil(2),
        )
    };
    let pitch = u32::try_from(info.strides[index])?;
    ensure!(
        pitch >= w && !info.planes[index].is_null(),
        "invalid decoder plane"
    );
    let bytes = pitch as usize * (h - 1) as usize + w as usize;
    Ok(unsafe { std::slice::from_raw_parts(info.planes[index], bytes) })
}
#[derive(Default, serde::Serialize)]
pub(crate) struct WindowWait {
    pub total_us: u64,
}
pub struct WindowTarget<'a> {
    pub device: &'a Device,
    pub queue: &'a Queue,
    pub encoder: &'a mut wgpu::CommandEncoder,
    pub view: &'a wgpu::TextureView,
    pub format: TextureFormat,
}
struct Pipeline {
    device: Device,
    format: TextureFormat,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    planes: [Texture; 3],
    cursor: [Texture; 2],
    size: (u32, u32, u32),
    shape_id: u64,
    bindings: Option<wgpu::BindGroup>,
}
fn texture(device: &Device, width: u32, height: u32, format: TextureFormat) -> Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("VNT video plane"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}
fn upload(queue: &Queue, target: &Texture, data: &[u8], pitch: u32) {
    queue.write_texture(
        target.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(pitch),
            rows_per_image: None,
        },
        target.size(),
    );
}
impl Pipeline {
    fn new(device: &Device, format: TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("VNT YUV"),
            source: wgpu::ShaderSource::Wgsl(include_str!("linux.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("VNT YUV"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("VNT color and cursor"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let planes = std::array::from_fn(|_| texture(device, 1, 1, TextureFormat::R8Unorm));
        let cursor = std::array::from_fn(|_| texture(device, 1, 1, TextureFormat::Rgba8Unorm));
        Self {
            device: device.clone(),
            format,
            pipeline,
            sampler,
            params,
            planes,
            cursor,
            size: (0, 0, 0),
            shape_id: 0,
            bindings: None,
        }
    }
    fn prepare(&mut self, queue: &Queue, info: &FrameInfo, cursor: &Overlay) -> Result<()> {
        let count = plane_count(info)?;
        let (w, h) = (info.width, info.height);
        ensure!(
            w.max(h) <= self.device.limits().max_texture_dimension_2d,
            "frame exceeds GPU limits"
        );
        if self.size != (w, h, info.format) {
            self.planes = std::array::from_fn(|i| {
                if i == 0 {
                    texture(&self.device, w, h, TextureFormat::R8Unorm)
                } else if i >= count {
                    texture(&self.device, 1, 1, TextureFormat::R8Unorm)
                } else {
                    texture(
                        &self.device,
                        w.div_ceil(2),
                        h.div_ceil(2),
                        if info.format == 1 {
                            TextureFormat::Rg8Unorm
                        } else {
                            TextureFormat::R8Unorm
                        },
                    )
                }
            });
            self.size = (w, h, info.format);
            self.bindings = None;
        }
        for index in 0..count {
            upload(
                queue,
                &self.planes[index],
                plane_bytes(info, index)?,
                info.strides[index] as u32,
            );
        }
        if let Some(shape) = cursor.shape.as_ref().filter(|s| s.id != self.shape_id) {
            self.cursor = std::array::from_fn(|_| {
                texture(
                    &self.device,
                    shape.width,
                    shape.height,
                    TextureFormat::Rgba8Unorm,
                )
            });
            upload(queue, &self.cursor[0], &shape.rgba, shape.width * 4);
            if !shape.invert.is_empty() {
                upload(queue, &self.cursor[1], &shape.invert, shape.width * 4);
            }
            self.shape_id = shape.id;
            self.bindings = None;
        }
        let [x, y, width, height] = cursor.rect;
        let values = [
            info.format as f32,
            info.full_range as f32,
            info.matrix as f32,
            u8::from(matches!(
                self.format,
                TextureFormat::Rgba8UnormSrgb | TextureFormat::Bgra8UnormSrgb
            )) as f32,
            x,
            y,
            width,
            height,
        ];
        queue.write_buffer(&self.params, 0, values.map(f32::to_ne_bytes).as_flattened());
        if self.bindings.is_none() {
            let views: Vec<_> = self
                .planes
                .iter()
                .chain(&self.cursor)
                .map(|t| t.create_view(&Default::default()))
                .collect();
            let mut entries: Vec<_> = views
                .iter()
                .enumerate()
                .map(|(i, v)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: wgpu::BindingResource::TextureView(v),
                })
                .collect();
            entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(&self.sampler),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 6,
                resource: self.params.as_entire_binding(),
            });
            self.bindings = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("VNT picture"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &entries,
            }));
        }
        Ok(())
    }
}
pub struct WindowPainter {
    pipeline: Option<Pipeline>,
}
impl WindowPainter {
    pub fn new(_: Arc<Gpu>) -> Result<Self> {
        Ok(Self { pipeline: None })
    }
    pub(crate) fn paint(
        &mut self,
        target: WindowTarget<'_>,
        frame: Arc<Frame>,
        cursor: &Overlay,
        viewport: Viewport,
    ) -> Result<Option<WindowWait>> {
        if self
            .pipeline
            .as_ref()
            .is_none_or(|p| p.device != *target.device || p.format != target.format)
        {
            self.pipeline = Some(Pipeline::new(target.device, target.format));
        }
        let pipeline = self.pipeline.as_mut().unwrap();
        pipeline.prepare(target.queue, &frame.cpu_frame()?.info, cursor)?;
        let mut pass = target
            .encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("VNT background"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            });
        pass.set_viewport(
            viewport.x as f32,
            viewport.y as f32,
            viewport.width as f32,
            viewport.height as f32,
            0.,
            1.,
        );
        pass.set_pipeline(&pipeline.pipeline);
        pass.set_bind_group(0, pipeline.bindings.as_ref().unwrap(), &[]);
        pass.draw(0..3, 0..1);
        Ok(None)
    }
}

pub struct Display {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: Device,
    queue: Queue,
    painter: WindowPainter,
}
impl Display {
    /// # Safety
    /// The caller keeps the Xlib or Wayland pair alive exclusively for this drawable until detach.
    pub unsafe fn from_surface(
        gpu: Arc<Gpu>,
        kind: u32,
        display: *mut c_void,
        window: usize,
    ) -> Result<Self> {
        let display = NonNull::new(display).context("missing Linux display")?;
        let (display, window) = match kind {
            3 => (
                RawDisplayHandle::Xlib(XlibDisplayHandle::new(Some(display), 0)),
                RawWindowHandle::Xlib(XlibWindowHandle::new(window as _)),
            ),
            4 => (
                RawDisplayHandle::Wayland(WaylandDisplayHandle::new(display)),
                RawWindowHandle::Wayland(WaylandWindowHandle::new(
                    NonNull::new(window as *mut c_void).context("missing wl_surface")?,
                )),
            ),
            _ => anyhow::bail!("expected Xlib or Wayland drawable"),
        };
        let instance = wgpu::Instance::default();
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(display),
                raw_window_handle: window,
            })
        }?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                ..Default::default()
            }))?;
        let mut config = surface
            .get_default_config(&adapter, 1, 1)
            .context("unsupported surface")?;
        config.width = 0;
        config.desired_maximum_frame_latency = 1;
        config.present_mode = wgpu::PresentMode::AutoNoVsync;
        let painter = WindowPainter::new(gpu)?;
        Ok(Self {
            device,
            queue,
            surface,
            config,
            painter,
        })
    }
    pub(crate) fn draw_latest_cursor(
        &mut self,
        viewport: Viewport,
        latest: impl FnOnce() -> Option<(Arc<Frame>, Overlay)>,
    ) -> Result<bool> {
        if !viewport.visible || viewport.width == 0 || viewport.height == 0 {
            return Ok(false);
        }
        if (self.config.width, self.config.height)
            != (viewport.window_width, viewport.window_height)
        {
            ensure!(
                viewport.window_width.max(viewport.window_height)
                    <= self.device.limits().max_texture_dimension_2d,
                "drawable exceeds GPU limits"
            );
            self.config.width = viewport.window_width;
            self.config.height = viewport.window_height;
            self.surface.configure(&self.device, &self.config);
        }
        use wgpu::CurrentSurfaceTexture::*;
        let drawable = match self.surface.get_current_texture() {
            Success(texture) | Suboptimal(texture) => texture,
            Lost | Outdated => {
                self.config.width = 0;
                return Ok(false);
            }
            Timeout | Occluded => return Ok(false),
            Validation => anyhow::bail!("surface validation failed"),
        };
        let Some((picture, cursor)) = latest() else {
            return Ok(false);
        };
        let view = drawable.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let target = WindowTarget {
            device: &self.device,
            queue: &self.queue,
            view: &view,
            encoder: &mut encoder,
            format: self.config.format,
        };
        self.painter.paint(target, picture, &cursor, viewport)?;
        self.queue.submit([encoder.finish()]);
        self.queue.present(drawable);
        Ok(true)
    }
}

//! Read-only leases on complete pictures. Never export a decoder or GPU pointer.
use crate::{
    decoder::{Frame, FrameInfo},
    gpu::{Display, Gpu, Viewport},
    session::{Session, WindowFrame},
};
use anyhow::{ensure, Result};
use std::{sync::Arc, time::Instant};

#[cfg(test)]
mod tests;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Nv12 = 1,
    I420,
    P010,
    I444,
    I44410,
    Bgra,
}

pub struct Pixels {
    // Borrowed CPU planes belong to a refcounted AVFrame. Hardware pictures have
    // independent storage, so a late consumer cannot hold up the reference pool.
    _source: Option<Arc<Frame>>,
    storage: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
    pub format: Format,
    pub matrix: u32,
    pub full_range: u32,
    pub primaries: u32,
    pub transfer: u32,
    planes: [*const u8; 3],
    strides: [i32; 3],
}
// Plane pointers refer only to immutable storage held by the lease itself.
unsafe impl Send for Pixels {}
unsafe impl Sync for Pixels {}
impl Pixels {
    /// Reclaim only storage owned by this lease. A borrowed AVFrame drops here.
    pub fn into_storage(self) -> Vec<u8> {
        self.storage
    }
    pub fn planes(&self) -> [*const u8; 3] {
        self.planes
    }
    pub fn strides(&self) -> [i32; 3] {
        self.strides
    }
    pub fn geometry(&self) -> Vec<(usize, usize)> {
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        match self.format {
            Format::Nv12 => vec![(w, h), (cw * 2, ch)],
            Format::I420 => vec![(w, h), (cw, ch), (cw, ch)],
            Format::P010 => vec![(w * 2, h), (cw * 4, ch)],
            Format::I444 => vec![(w, h); 3],
            Format::I44410 => vec![(w * 2, h); 3],
            Format::Bgra => vec![(w * 4, h)],
        }
    }
    pub fn byte_len(&self) -> usize {
        self.geometry().iter().map(|(w, h)| w * h).sum()
    }
    pub fn copy_to(&self, dst: &mut [u8]) -> Result<()> {
        ensure!(dst.len() >= self.byte_len(), "output buffer too small");
        let mut offset = 0;
        for (i, (bytes, rows)) in self.geometry().into_iter().enumerate() {
            for row in 0..rows {
                let src = unsafe { self.planes[i].offset(row as isize * self.strides[i] as isize) };
                dst[offset..offset + bytes]
                    .copy_from_slice(unsafe { std::slice::from_raw_parts(src, bytes) });
                offset += bytes;
            }
        }
        Ok(())
    }
    fn packed(&mut self) {
        self.storage.resize(self.byte_len(), 0);
        let mut offset = 0;
        for (i, (bytes, rows)) in self.geometry().into_iter().enumerate() {
            self.planes[i] = self.storage[offset..].as_ptr();
            self.strides[i] = bytes as i32;
            offset += bytes * rows;
        }
    }
}

impl Session {
    pub fn output_gpu(&self) -> Arc<Gpu> {
        self.devices.current()
    }
}

impl WindowFrame {
    pub fn present(&self, display: &mut Display, viewport: Viewport) -> Result<bool> {
        let start = Instant::now();
        let now = vnt_proto::transport::now_us();
        let drawn = display
            .draw_latest_cursor(viewport, || Some((self.frame.clone(), self.cursor.clone())))?;
        if drawn {
            self.record_paint(start, now, None);
        }
        Ok(drawn)
    }
    pub fn pixels(&self, gpu: &Gpu, bgra: bool) -> Result<Pixels> {
        self.pixels_in(gpu, bgra, Vec::new())
    }
    pub fn pixels_in(&self, gpu: &Gpu, bgra: bool, storage: Vec<u8>) -> Result<Pixels> {
        self.frame.output_pixels(gpu, bgra, storage)
    }
}

impl Frame {
    pub(crate) fn output_pixels(
        self: &Arc<Self>,
        gpu: &Gpu,
        bgra: bool,
        storage: Vec<u8>,
    ) -> Result<Pixels> {
        let f = self.info;
        let format = if bgra {
            Format::Bgra
        } else {
            match f.format {
                0 => Format::I420,
                1 => Format::Nv12,
                2 | 3 => Format::P010,
                4..=6 | 10 => Format::I444,
                7..=9 | 11 => Format::I44410,
                _ => anyhow::bail!("unknown pixel layout"),
            }
        };
        let mut out = Pixels {
            _source: None,
            storage,
            width: f.width,
            height: f.height,
            pts_us: f.pts.max(0) as u64 * 1000,
            format,
            matrix: f.matrix,
            full_range: f.full_range,
            transfer: f.transfer,
            primaries: f.primaries,
            planes: [std::ptr::null(); 3],
            strides: [0; 3],
        };
        if bgra {
            let viewport = Viewport {
                width: f.width,
                height: f.height,
                window_width: f.width,
                window_height: f.height,
                visible: true,
                ..Default::default()
            };
            out.storage = gpu.readback_rgba8(self, viewport, &Default::default(), out.storage)?;
            for pixel in out.storage.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            out.full_range = 1;
            out.primaries = 1;
            out.transfer = 13;
            out.packed();
            return Ok(out);
        }
        ensure!(
            f.crop_x + f.width <= f.texture_width && f.crop_y + f.height <= f.texture_height,
            "invalid crop"
        );
        #[cfg(target_os = "linux")]
        let source = self.cpu_frame()?;
        #[cfg(not(target_os = "linux"))]
        let source = self;
        let mut src = source.info;
        let direct = matches!(f.format, 0..=2 | 5 | 8);
        // Packed GPU data must remain live until unpack has filled all output planes.
        let mut staging = Vec::new();
        if src.planes[0].is_null() {
            let destination = if direct {
                &mut out.storage
            } else {
                &mut staging
            };
            download(gpu, &mut src, destination)?;
        } else {
            out._source = Some(source.clone());
        }
        if direct {
            for (i, (width, _)) in out.geometry().into_iter().enumerate() {
                let half = i > 0 && f.format <= 2;
                let x = if half { f.crop_x / 2 } else { f.crop_x };
                let y = if half { f.crop_y / 2 } else { f.crop_y };
                let step = if half && f.format != 0 { 2 } else { 1 }
                    * if matches!(f.format, 2 | 8) { 2 } else { 1 };
                let x = x as usize * step;
                ensure!(
                    !src.planes[i].is_null()
                        && (src.strides[i].unsigned_abs() as usize) >= width + x,
                    "invalid plane"
                );
                out.planes[i] = unsafe {
                    src.planes[i].offset(y as isize * src.strides[i] as isize + x as isize)
                };
                out.strides[i] = src.strides[i];
            }
            return Ok(out);
        }
        out.packed();
        unpack(&src, &mut out)?;
        out._source = None;
        Ok(out)
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn download(gpu: &Gpu, info: &mut FrameInfo, data: &mut Vec<u8>) -> Result<()> {
    unsafe extern "C" {
        fn vnt_download_planes(
            device: *mut std::ffi::c_void,
            info: *const FrameInfo,
            out: *mut u8,
            pitch: usize,
            size: usize,
        ) -> i32;
    }
    let (w, h) = (info.texture_width as usize, info.texture_height as usize);
    let (row, rows) = match info.format {
        1 => (w, h + h.div_ceil(2)),
        2 => (2 * w, h + h.div_ceil(2)),
        4 => (2 * w, 2 * h),
        7 => (4 * w, 2 * h),
        6 | 9 | 10 => (4 * w, h),
        11 => (8 * w, h),
        _ => anyhow::bail!("unsupported GPU layout"),
    };
    let pitch = row.next_multiple_of(256);
    data.resize(pitch * rows, 0);
    ensure!(
        unsafe {
            vnt_download_planes(
                gpu.native_device(),
                info,
                data.as_mut_ptr(),
                pitch,
                data.len(),
            )
        } == 0,
        "GPU readback failed"
    );
    info.planes[0] = data.as_ptr();
    if rows > h {
        info.planes[1] = data[h * pitch..].as_ptr();
    }
    info.strides = [pitch as i32; 3];
    Ok(())
}
#[cfg(target_os = "linux")]
fn download(_: &Gpu, _: &mut FrameInfo, _: &mut Vec<u8>) -> Result<()> {
    anyhow::bail!("missing mapped Linux planes")
}

fn unpack(src: &FrameInfo, out: &mut Pixels) -> Result<()> {
    let (w, h) = (src.width as usize, src.height as usize);
    let (left, top) = (src.crop_x as usize, src.crop_y as usize);
    let line = |plane: usize, y: usize, n: usize| -> Result<&[u8]> {
        ensure!(
            !src.planes[plane].is_null() && src.strides[plane].unsigned_abs() as usize >= n,
            "truncated YUV plane"
        );
        Ok(unsafe {
            std::slice::from_raw_parts(
                src.planes[plane].offset(y as isize * src.strides[plane] as isize),
                n,
            )
        })
    };
    let word = |p: &[u8], i: usize| u16::from_le_bytes([p[i * 2], p[i * 2 + 1]]);
    if src.format == 3 {
        let mut index = 0;
        for (plane, cols, rows, count) in [(0, w, h, 1), (1, w.div_ceil(2), h.div_ceil(2), 2)] {
            for y in 0..rows {
                let x0 = left >> plane;
                for c in 0..count {
                    let row = line(plane + c, (top >> plane) + y, (x0 + cols) * 2)?;
                    for x in 0..cols {
                        let i = index + 2 * (x * count + c);
                        out.storage[i..i + 2]
                            .copy_from_slice(&(word(row, x + x0) << 6).to_le_bytes());
                    }
                }
                index += cols * count * 2;
            }
        }
        return Ok(());
    }
    let bytes = match src.format {
        4 => 1,
        7 => 2,
        11 => 8,
        _ => 4,
    };
    for y in 0..h {
        let row = line(0, top + y, (left + w) * bytes)?;
        let uv = if matches!(src.format, 4 | 7) {
            line(1, top + y, (left + w) * bytes * 2)?
        } else {
            &[]
        };
        for x in 0..w {
            let pos = x + left;
            let p = &row[pos * bytes..];
            let components = match src.format {
                4 => [p[0] as u16, uv[2 * pos] as u16, uv[2 * pos + 1] as u16],
                6 => [p[2] as u16, p[1] as u16, p[0] as u16],
                7 => [
                    word(p, 0) >> 6,
                    word(uv, pos * 2) >> 6,
                    word(uv, pos * 2 + 1) >> 6,
                ],
                9 => {
                    let bits = u32::from_le_bytes(p[..4].try_into()?);
                    [10, 0, 20].map(|shift| ((bits >> shift) & 1023u32) as u16)
                }
                10 => [p[0] as u16, p[1] as u16, p[2] as u16],
                11 => [0, 1, 2].map(|c| ((word(p, c) as u32 * 1023 + 32767) / 65535) as u16),
                _ => anyhow::bail!("unsupported packed layout"),
            };
            for (c, value) in components.into_iter().enumerate() {
                let i = (c * h + y) * w + x;
                if out.format == Format::I444 {
                    out.storage[i] = value as u8;
                } else {
                    out.storage[2 * i..2 * i + 2].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }
    Ok(())
}

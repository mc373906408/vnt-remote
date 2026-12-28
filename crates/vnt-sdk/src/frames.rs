use super::*;
use std::{collections::HashMap, time::Instant};
use vnt_proto::timing::Distribution;
use vnt_render::output::{Format, Pixels};

const MAX_LEASES: usize = 3;

#[repr(C)]
pub struct VideoFrame {
    struct_size: u32,
    width: u32,
    height: u32,
    pixel_format: u32,
    bit_depth: u32,
    plane_count: u32,
    planes: [*const u8; 3],
    strides: [i32; 3],
    color_matrix: u32,
    color_range: u32,
    color_primaries: u32,
    color_transfer: u32,
    pts_us: u64,
    frame_id: u64,
    stream_id: u32,
    generation: u32,
    cursor_embedded: u32,
}
struct Picture {
    pixels: Pixels,
    stamp: [u64; 5],
    embedded: bool,
    capture_start_us: Option<u64>,
    preparation_us: u64,
}
impl Picture {
    fn describe(&self, id: u64) -> VideoFrame {
        let p = &self.pixels;
        VideoFrame {
            struct_size: size_of::<VideoFrame>() as u32,
            width: p.width,
            height: p.height,
            pixel_format: p.format as u32,
            bit_depth: if matches!(p.format, Format::P010 | Format::I44410) {
                10
            } else {
                8
            },
            plane_count: p.geometry().len() as u32,
            planes: p.planes(),
            strides: p.strides(),
            color_matrix: p.matrix,
            color_range: p.full_range,
            color_primaries: p.primaries,
            color_transfer: p.transfer,
            pts_us: p.pts_us,
            frame_id: id,
            stream_id: self.stamp[0] as u32,
            generation: self.stamp[1] as u32,
            cursor_embedded: self.embedded.into(),
        }
    }
}
#[derive(Default)]
pub(super) struct Output {
    pending: Option<oneshot::Receiver<Result<Picture, String>>>,
    held: HashMap<u64, Picture>,
    // A slot is either available here, owned by the worker, or leased to C.
    available: Vec<Vec<u8>>,
    last: Option<[u64; 4]>,
    bgra: bool,
    delivered: u64,
    delivered_bytes: u64,
    last_capture_us: Option<u64>,
    preparation: Distribution,
    total_preparation_us: u64,
}
impl Output {
    pub(super) fn busy(&self) -> bool {
        !self.held.is_empty()
    }
    pub(super) fn stats(&self) -> serde_json::Value {
        json!({
            "delivered": self.delivered,
            "bytes": self.delivered_bytes,
            "held": self.held.len(),
            "lastCaptureStartUs": self.last_capture_us,
            "preparation": self.preparation.snapshot(),
            "totalPreparationUs": self.total_preparation_us,
        })
    }
}
#[no_mangle]
pub extern "C" fn vnt_frame_acquire(
    remote: Option<&mut Remote>,
    dest: Option<&mut VideoFrame>,
) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let dest = dest.ok_or("invalid result")?;
        if dest.struct_size < size_of::<VideoFrame>() as u32 {
            return Err("VntVideoFrame ABI mismatch".into());
        }
        if remote.output.held.len() >= MAX_LEASES {
            return Ok(BUSY);
        }
        if remote.ready()? == AGAIN {
            return Ok(AGAIN);
        }
        let Some(target) = remote.current()? else {
            return Ok(AGAIN);
        };
        let renderer = remote.active()?.video.renderer.clone();
        let frame = renderer.window_frame(target.stream_id);
        let out = &mut remote.output;
        // Drain an in-flight worker even on a screen switch. Dropping its
        // receiver alone cannot stop a blocking GPU transfer.
        if remote.switched.load(Ordering::Acquire) {
            if let Some(rx) = &mut out.pending {
                if matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                    return Ok(AGAIN);
                }
                out.pending = None;
            }
            remote.switched.store(false, Ordering::Release);
            out.last = None;
        }
        if let Some(mut rx) = out.pending.take() {
            match rx.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => {
                    out.pending = Some(rx);
                    return Ok(AGAIN);
                }
                Err(_) => return Err("readback cancelled".into()),
                Ok(result) => {
                    let picture = result?;
                    if frame.as_ref().is_some_and(|f| {
                        !f.is_held()
                            && f.stamp[..3] == picture.stamp[..3]
                            && f.stamp[1] == target.generation as u64
                    }) {
                        static NEXT: std::sync::atomic::AtomicU64 =
                            std::sync::atomic::AtomicU64::new(1);
                        let lease = NEXT.fetch_add(1, Ordering::Relaxed);
                        out.last = Some(picture.stamp[..4].try_into().unwrap());
                        out.delivered += 1;
                        out.delivered_bytes += picture.pixels.byte_len() as u64;
                        out.last_capture_us = picture.capture_start_us.filter(|&us| us != 0);
                        out.preparation.push(picture.preparation_us);
                        out.total_preparation_us += picture.preparation_us;
                        *dest = picture.describe(lease);
                        out.held.insert(lease, picture);
                        return Ok(OK);
                    }
                }
            }
        }
        let Some(frame) = frame else { return Ok(AGAIN) };
        if frame.is_held()
            || frame.stamp[1] != target.generation as u64
            || out.last.is_some_and(|v| v == frame.stamp[..4])
        {
            return Ok(AGAIN);
        }
        let (tx, rx) = oneshot::channel();
        out.pending = Some(rx);
        let gpu = renderer.output_gpu();
        let bgra = out.bgra;
        let storage = out.available.pop().unwrap_or_default();
        remote.runtime.spawn_blocking(move || {
            let started = Instant::now();
            let result = frame
                .pixels_in(&gpu, bgra, storage)
                .map(|pixels| Picture {
                    preparation_us: started.elapsed().as_micros() as u64,
                    capture_start_us: frame.capture_start_us(),
                    pixels,
                    stamp: frame.stamp,
                    embedded: frame.cursor_embedded,
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
        Ok(AGAIN)
    })
}
#[no_mangle]
pub extern "C" fn vnt_frame_output(remote: Option<&mut Remote>, format: u32) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let bgra = match format {
            0 => false,
            6 => true,
            _ => return Err("choose AUTO_YUV or BGRA".into()),
        };
        if remote.output.bgra != bgra {
            if remote.output.pending.is_some() {
                return Ok(BUSY);
            }
            remote.output.bgra = bgra;
            remote.output.last = None;
        }
        Ok(OK)
    })
}
#[no_mangle]
pub extern "C" fn vnt_frame_release(
    remote: Option<&mut Remote>,
    frame: Option<&mut VideoFrame>,
) -> i32 {
    ffi(|| {
        let remote = remote.ok_or("invalid session")?;
        let frame = frame.ok_or("missing frame")?;
        let released = remote
            .output
            .held
            .remove(&frame.frame_id)
            .ok_or("unknown or released lease")?;
        let storage = released.pixels.into_storage();
        if !storage.is_empty() {
            debug_assert!(remote.output.available.len() < MAX_LEASES);
            remote.output.available.push(storage);
        }
        frame.frame_id = 0;
        frame.planes = [ptr::null(); 3];
        Ok(OK)
    })
}
/// # Safety
/// Destination must be writable for size bytes and must not overlap the source planes.
#[no_mangle]
pub unsafe extern "C" fn vnt_frame_read(
    remote: Option<&Remote>,
    id: u64,
    buf: *mut u8,
    size: usize,
    need: Option<&mut usize>,
) -> i32 {
    ffi(|| {
        let p = &remote
            .ok_or("invalid session")?
            .output
            .held
            .get(&id)
            .ok_or("invalid lease")?
            .pixels;
        let bytes = p.byte_len();
        if let Some(need) = need {
            *need = bytes;
        }
        if buf.is_null() || size < bytes {
            return Ok(SMALL);
        }
        p.copy_to(std::slice::from_raw_parts_mut(buf, bytes))
            .map_err(|e| e.to_string())?;
        Ok(OK)
    })
}

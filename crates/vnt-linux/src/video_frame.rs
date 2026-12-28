use std::{ffi::c_void, io, ptr::NonNull, sync::Weak};

use crate::portal::Video;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DmaBuf {
    pub fd: i32,
    pub size: u32,
    pub offset: u32,
    pub stride: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

unsafe extern "C" {
    fn vnt_pw_frame_release(frame: *mut c_void);
    fn vnt_pw_frame_pixels(frame: *mut c_void, len: *mut usize, bgra: bool) -> *const u8;
    fn vnt_pw_frame_dma_lock(frame: *mut c_void) -> *const DmaBuf;
    fn vnt_pw_frame_dma_unlock(frame: *mut c_void);
}

/// One published PipeWire image. DMA-BUF access is valid only while its lease
/// is held and may expire if the producer is replacing or reclaiming buffers.
#[derive(Debug)]
pub struct NativeFrame {
    handle: NonNull<c_void>,
    video: Weak<Video>,
    pub width: u32,
    pub height: u32,
    pub dma: bool,
    pub fourcc: u32,
}

// The native handle owns a shared frame reference. Access to borrowed storage
// is serialized. CPU slices point at the frame's own immutable storage.
unsafe impl Send for NativeFrame {}
unsafe impl Sync for NativeFrame {}

impl NativeFrame {
    pub(crate) fn new(
        handle: NonNull<c_void>,
        video: Weak<Video>,
        size: (u32, u32),
        dma: bool,
        fourcc: u32,
    ) -> Self {
        Self {
            handle,
            video,
            width: size.0,
            height: size.1,
            dma,
            fourcc,
        }
    }

    pub fn cpu_pixels(&self) -> io::Result<&[u8]> {
        self.pixels(true)
    }

    pub fn shared_pixels(&self) -> io::Result<&[u8]> {
        if self.dma {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.pixels(false)
    }

    fn pixels(&self, bgra: bool) -> io::Result<&[u8]> {
        let mut len = 0;
        let bytes = unsafe { vnt_pw_frame_pixels(self.handle.as_ptr(), &mut len, bgra) };
        if bytes.is_null() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(unsafe { std::slice::from_raw_parts(bytes, len) })
    }

    pub fn with_dma<T>(&self, read: impl FnOnce(&DmaBuf) -> T) -> Option<T> {
        let dma = unsafe { vnt_pw_frame_dma_lock(self.handle.as_ptr()).as_ref() }?;
        let _guard = DmaRead(self.handle);
        Some(read(dma))
    }

    pub fn request_shared_memory(&self) {
        if let Some(video) = self.video.upgrade() {
            video.request_shared_memory();
        }
    }
}

impl Drop for NativeFrame {
    fn drop(&mut self) {
        unsafe { vnt_pw_frame_release(self.handle.as_ptr()) }
    }
}

struct DmaRead(NonNull<c_void>);
impl Drop for DmaRead {
    fn drop(&mut self) {
        unsafe { vnt_pw_frame_dma_unlock(self.0.as_ptr()) }
    }
}

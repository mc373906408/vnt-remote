use std::{ffi::c_void, io, ptr::NonNull};
unsafe extern "C" {
    fn vnt_virtual_fallback_only(display: u32) -> bool;
    fn vnt_virtual_create(
        width: u32,
        height: u32,
        hz: u32,
        hidpi: bool,
        exclusive: bool,
        display: *mut u32,
        actual_hz: *mut u32,
    ) -> *mut c_void;
    fn vnt_virtual_exclusive(handle: *mut c_void) -> bool;
    fn vnt_virtual_exclusive_valid(display: u32) -> bool;
    fn vnt_virtual_release(handle: *mut c_void);
}
pub struct VirtualMonitor {
    handle: NonNull<c_void>,
    pub id: u32,
    pub hz: u32,
}
// The retained lease uses thread-safe CoreGraphics calls. Only the owner can change it.
unsafe impl Send for VirtualMonitor {}
unsafe impl Sync for VirtualMonitor {}
impl VirtualMonitor {
    pub fn fallback_only(display: u32) -> bool {
        unsafe { vnt_virtual_fallback_only(display) }
    }

    pub fn exclusive_valid(display: u32) -> bool {
        unsafe { vnt_virtual_exclusive_valid(display) }
    }

    pub fn new(width: u32, height: u32, hz: u32, hidpi: bool, exclusive: bool) -> io::Result<Self> {
        let (mut id, mut actual) = (0, 0);
        let handle = unsafe {
            vnt_virtual_create(width, height, hz, hidpi, exclusive, &mut id, &mut actual)
        };
        let handle = NonNull::new(handle).ok_or_else(|| {
            io::Error::other("此系统未提供可用的 CGVirtualDisplay 或不支持所请求的显示模式")
        })?;
        Ok(Self {
            handle,
            id,
            hz: actual,
        })
    }
    pub fn exclusive(&mut self) -> io::Result<()> {
        if !unsafe { vnt_virtual_exclusive(self.handle.as_ptr()) } {
            return Err(io::Error::other("无法镜像并遮黑所有实体屏，已还原布局"));
        }
        Ok(())
    }
}
impl Drop for VirtualMonitor {
    fn drop(&mut self) {
        unsafe { vnt_virtual_release(self.handle.as_ptr()) }
    }
}

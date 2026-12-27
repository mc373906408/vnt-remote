use crate::windows::common::Grabber;
use crate::windows::monitor::Monitor;
use crate::Region;
use std::io;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT, Common::DXGI_MODE_ROTATION_IDENTITY,
};

pub struct ScreenGrabber {
    cursor_embedded:bool,
    previous_id: Option<u64>,
    monitor: Monitor,
    refresh_hz: Option<u32>,
    native: super::native::NativePool,
    duplication: Option<IDXGIOutputDuplication>,
    output: IDXGIOutput1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<ID3D11Texture2D>,
    staging_key: (u32, u32, i32),
}

impl ScreenGrabber {
    pub fn refresh_hz(&self) -> Option<u32> {
        self.refresh_hz
    }

    fn current_refresh(monitor: &Monitor) -> Option<u32> {
        let hz = monitor.current_mode().ok()?.dmDisplayFrequency;
        (hz > 1).then_some(hz)
    }

    pub fn new(monitor: &Monitor) -> io::Result<Self> {
        unsafe {
            // GDI monitor indices are not DXGI output indices, and the selected
            // monitor may belong to a different GPU than the default adapter.
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut selected = None;
            let mut adapter_index = 0;
            while let Ok(adapter) = factory.EnumAdapters1(adapter_index) {
                let mut output_index = 0;
                while let Ok(output) = adapter.EnumOutputs(output_index) {
                    if output.GetDesc()?.Monitor == monitor.h_monitor() {
                        selected = Some((adapter.clone(), output.cast::<IDXGIOutput1>()?));
                        break;
                    }
                    output_index += 1;
                }
                if selected.is_some() {
                    break;
                }
                adapter_index += 1;
            }
            let (adapter, output) = selected.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Selected monitor has no DXGI output",
                )
            })?;
            let mut device = None;
            let mut context = None;

            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;

            let device = device.ok_or_else(|| io::Error::other("No D3D11 device"))?;
            let context = context.ok_or_else(|| io::Error::other("No D3D11 context"))?;

            let duplication = output.DuplicateOutput(&device)?;
            Ok(Self {
                cursor_embedded:true,
                previous_id: None,
                monitor: monitor.clone(),
                refresh_hz: Self::current_refresh(monitor),
                duplication: Some(duplication),
                output,
                device,
                context,
                staging: None,
                native: Default::default(),
                staging_key: (0, 0, 0),
            })
        }
    }
    fn next_texture(&mut self, timeout_ms: u32) -> io::Result<Option<(ID3D11Texture2D, DxgiFrameGuard, Option<u64>, i64)>> {
        unsafe {
            if self.duplication.is_none() {
                self.duplication = Some(self.output.DuplicateOutput(&self.device)?);
                self.refresh_hz = Self::current_refresh(&self.monitor);
            }
            let duplication = self.duplication.as_ref().unwrap();
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut desktop_resource = None;

            static TRACE_STAGES: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
                std::env::var("VNT_DIAGNOSTIC_STAGES").as_deref() == Ok("1")
            });
            let started = (*TRACE_STAGES).then(std::time::Instant::now);
            let acquired = duplication.AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_resource);
            if let Some(started) = started {
                eprintln!("DXGI wait_us={} present_qpc={} accumulated={} acquired={}",
                    started.elapsed().as_micros(), frame_info.LastPresentTime,
                    frame_info.AccumulatedFrames, acquired.is_ok());
            }
            if let Err(error) = acquired {
                if error.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(None); // An idle desktop is not a failed capture session.
                }
                if error.code() == DXGI_ERROR_ACCESS_LOST {
                    // DWM/fullscreen transitions invalidate duplication, not
                    // necessarily the desktop, device or video format. Release
                    // it and reopen on the next paced capture tick. Real desktop
                    // switches remain scoped by DesktopCapture's before/after
                    // checks; do not publish cached pixels across this boundary.
                    self.invalidate_duplication();
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "DXGI duplication is reopening"));
                }
                return Err(error.into());
            }
            let guard = DxgiFrameGuard(duplication.clone());
            // DXGI reports whether the pointer is supplied separately. When it
            // is part of the desktop bitmap the controller must not draw it twice.
            if frame_info.LastMouseUpdateTime != 0 {self.cursor_embedded=!frame_info.PointerPosition.Visible.as_bool();}
            // A pointer-only wake can precede the very first desktop image.
            // Release it and use the same cache / WouldBlock path as an idle
            // desktop. Its texture can be black and has no capture timestamp.
            if frame_info.LastPresentTime == 0 {
                return Ok(None);
            }
            // A failed texture import or a busy pool breaks the delta chain.
            let previous = self.previous_id.take();

            let desktop_resource = desktop_resource
                .ok_or_else(|| io::Error::other("Failed to acquire desktop resource"))?;

            let desktop_texture: ID3D11Texture2D = desktop_resource.cast()?;
            Ok(Some((desktop_texture, guard, previous, frame_info.LastPresentTime)))
        }
    }
    fn invalidate_duplication(&mut self) {
        self.duplication = None;
        self.previous_id = None;
        self.cursor_embedded = true;
        self.native = Default::default();
        self.staging = None;
        self.staging_key = (0, 0, 0);
    }
    pub fn next_native_frame(&mut self, timeout_ms: u32) -> io::Result<std::sync::Arc<super::NativeFrame>> {
        self.native.retire();
        if let Some((texture, guard, previous, present_qpc)) = self.next_texture(timeout_ms)? {
            let damage = previous.and_then(|id| guard.damage(id));
            let frame = self.native.copy(&self.device, &self.context, &texture, None, damage, present_qpc)?;
            self.previous_id = Some(frame.content_id());
            Ok(frame)
        } else {
            self.native.latest()
        }
    }
    pub fn cursor_embedded(&self)->bool{self.cursor_embedded}
}
impl Grabber for ScreenGrabber {
    fn get_device(&self) -> &ID3D11Device {
        &self.device
    }

    fn get_context(&self) -> &ID3D11DeviceContext {
        &self.context
    }
    fn next_frame_impl(
        &mut self,
        buf: &mut [u8],
        region: Option<Region>,
    ) -> io::Result<(usize, u32, u32)> {
        if let Some((texture, _guard, _, _)) = self.next_texture(0)? {
            let (desc, width, height) = self.get_desc(&texture, None)?;
            let key = (width, height, desc.Format.0);
            if self.staging.is_none() || self.staging_key != key {
                self.staging = Some(self.create_texture2d(desc)?);
                self.staging_key = key;
            }
            unsafe {
                self.context
                    .CopyResource(self.staging.as_ref().unwrap(), &texture);
            }
        }
        let staging = self.staging.as_ref().ok_or_else(|| {
            io::Error::new(io::ErrorKind::WouldBlock, "waiting for first DXGI frame")
        })?;
        self.read_resource(staging, region, self.staging_key.0, self.staging_key.1, buf)
    }
}
struct DxgiFrameGuard(IDXGIOutputDuplication);
impl DxgiFrameGuard {
    fn damage(&self, previous_id: u64) -> Option<super::DesktopDamage> {
        // Keep the metadata bounded. Overflow, rotation and missing damage
        // all use the ordinary full-picture comparison.
        let desc = unsafe { self.0.GetDesc() };
        if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
            return None;
        }
        let mut dirty = [RECT::default(); 256];
        let mut moves = [DXGI_OUTDUPL_MOVE_RECT::default(); 128];
        let (mut dirty_len, mut move_len) = (0, 0);
        unsafe {
            self.0.GetFrameDirtyRects(std::mem::size_of_val(&dirty) as u32, dirty.as_mut_ptr(), &mut dirty_len).ok()?;
            self.0.GetFrameMoveRects(std::mem::size_of_val(&moves) as u32, moves.as_mut_ptr(), &mut move_len).ok()?;
        }
        let dirty = dirty.get(..dirty_len as usize / std::mem::size_of::<RECT>())?;
        let moves = moves.get(..move_len as usize / std::mem::size_of::<DXGI_OUTDUPL_MOVE_RECT>())?;
        let (width, height) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        for r in dirty.iter().chain(moves.iter().map(|m| &m.DestinationRect)) {
            if r.left < 0 || r.top < 0 || r.right <= r.left || r.bottom <= r.top
                || r.right as u32 > width || r.bottom as u32 > height {
                return None;
            }
            left = left.min(r.left as u32);
            top = top.min(r.top as u32);
            right = right.max(r.right as u32);
            bottom = bottom.max(r.bottom as u32);
        }
        let motion = moves.iter().max_by_key(|m| {
            let d = m.DestinationRect;
            (d.right - d.left) * (d.bottom - d.top)
        }).map(|m| (m.SourcePoint.x - m.DestinationRect.left, m.SourcePoint.y - m.DestinationRect.top));
        (right > left && bottom > top).then_some(super::DesktopDamage {
            previous_id,
            bounds: [left, top, right, bottom],
            motion,
        })
    }
}
impl Drop for DxgiFrameGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::{Duration, Instant}};

    fn frame(grabber: &mut ScreenGrabber) -> Arc<super::super::NativeFrame> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match grabber.next_native_frame(0) {
                Ok(frame) => return frame,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("DXGI recovery did not produce a frame: {error}"),
            }
        }
    }

    #[test]
    #[ignore = "requires a real interactive Windows desktop and D3D11"]
    fn duplication_reopens_without_reusing_pixels_from_the_invalidated_source() {
        // Service capture binds its fresh worker to the active desktop before
        // enumerating outputs. Reproduce that boundary in this libtest thread.
        #[link(name = "user32")]
        unsafe extern "system" {
            fn OpenInputDesktop(flags: u32, inherit: i32, access: u32) -> isize;
            fn SetThreadDesktop(desktop: isize) -> i32;
            fn CloseDesktop(desktop: isize) -> i32;
        }
        struct Desktop(isize);
        impl Drop for Desktop {
            fn drop(&mut self) { unsafe { CloseDesktop(self.0); } }
        }
        let desktop = Desktop(unsafe { OpenInputDesktop(0, 0, 0x01FF) });
        assert_ne!(desktop.0, 0, "{}", io::Error::last_os_error());
        assert_ne!(unsafe { SetThreadDesktop(desktop.0) }, 0, "{}", io::Error::last_os_error());
        let mut capture = Monitor::all().unwrap().into_iter().find_map(|monitor| {
            match ScreenGrabber::new(&monitor) {
                Ok(capture) => {
                    eprintln!("DXGI acceptance on monitor {}", monitor.index());
                    Some(capture)
                }
                Err(error) => {
                    eprintln!("DXGI monitor {} unavailable: {error}", monitor.index());
                    None
                }
            }
        }).expect("an attached display supporting DXGI duplication");
        let mut previous = frame(&mut capture);
        for _ in 0..5 {
            capture.invalidate_duplication();
            assert!(capture.duplication.is_none());
            assert_eq!(capture.native.latest().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            let recovered = frame(&mut capture);
            assert!(!Arc::ptr_eq(&previous, &recovered));
            assert!(recovered.width > 0 && recovered.height > 0);
            assert!(!recovered.cpu_pixels().unwrap().is_empty());
            previous = recovered;
        }
    }
}

// Adapted from uulan/client/src/host/displays.rs (MIT, see LICENSE).
//! This PC's monitors, as the DXGI outputs Desktop Duplication captures.

use std::collections::HashMap;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

#[derive(Clone, Debug)]
pub struct Display {
    /// N of `\\.\DISPLAYN`: stable while the monitor stays plugged in.
    pub id: u32,
    /// GDI device name, `\\.\DISPLAYN`.
    pub device: String,
    /// Desktop coordinates in physical pixels.
    pub rect: RECT,
    /// A Virtual Display Driver monitor (vdisplay.rs), ours or another program's: no screen anyone
    /// looks at here.
    pub virt: bool,
    pub target: Target,
    /// The device its adapter is: `ROOT\VNTREMOTEVDD\0000`, `PCI\VEN_10DE&DEV_...`.
    pub adapter_id: String,
    /// The system's fallback desktop without a connected monitor target.
    pub fallback: bool,
}

/// A monitor in the display config, whichever `\\.\DISPLAYN` it is: the adapter's LUID, the target id.
pub type Target = (i64, u32);

impl Display {
    pub fn width(&self) -> u32 {
        (self.rect.right - self.rect.left).max(0) as u32
    }
    pub fn height(&self) -> u32 {
        (self.rect.bottom - self.rect.top).max(0) as u32
    }
}

fn wide(s: &[u16]) -> String {
    let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

/// Every attached output, including indirect displays hosted by a software
/// adapter. Adapter flags describe rendering, not whether an output is present.
pub fn all() -> Vec<Display> {
    // The service agent can run without the desktop application's DPI manifest.
    // DXGI coordinates must match the physical mode, even on a scaled desktop.
    struct RestoreDpi {
        previous: DPI_AWARENESS_CONTEXT,
    }
    impl Drop for RestoreDpi {
        fn drop(&mut self) {
            if !self.previous.0.is_null() {
                unsafe { SetThreadDpiAwarenessContext(self.previous) };
            }
        }
    }
    let _dpi = RestoreDpi {
        previous: unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        },
    };
    let mut monitors = unsafe { monitors() };
    let mut out = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        for a in 0.. {
            let Ok(ad) = f.EnumAdapters1(a) else { break };
            for o in 0.. {
                let Ok(output) = ad.EnumOutputs(o) else { break };
                let Ok(d) = output.GetDesc() else { continue };
                if !d.AttachedToDesktop.as_bool() {
                    continue;
                }
                let device = wide(&d.DeviceName);
                let digits: String = device
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                let id = digits
                    .chars()
                    .rev()
                    .collect::<String>()
                    .parse()
                    .unwrap_or(out.len() as u32 + 1);
                let rect = d.DesktopCoordinates;
                let m = monitors.remove(&device);
                out.push(Display {
                    id,
                    virt: m.as_ref().is_some_and(|m| m.virt),
                    target: m.as_ref().map(|m| m.target).unwrap_or_default(),
                    fallback: m.as_ref().is_some_and(|m| m.fallback),
                    adapter_id: m.map(|m| m.adapter_id).unwrap_or_default(),
                    device,
                    rect,
                });
            }
        }
    }
    out.sort_by_key(|d| d.id);
    out
}

struct Monitor {
    target: Target,
    adapter_id: String,
    virt: bool,
    fallback: bool,
}

pub fn fallback_only() -> bool {
    let displays = all();
    !displays.is_empty() && displays.iter().all(|display| display.fallback)
}

fn is_fallback_path(adapter_id: &str, monitor_path: &[u16]) -> bool {
    adapter_id
        .to_ascii_uppercase()
        .starts_with(r"ROOT\BASICDISPLAY\")
        && wide(monitor_path).is_empty()
}

/// EDID MTT 1337: \\?\DISPLAY#MTT1337#... (the Virtual Display Driver's own).
fn is_virtual_path(device_path: &[u16]) -> bool {
    wide(device_path).to_ascii_uppercase().contains("#MTT1337#")
}

/// `\\?\ROOT#VNTREMOTEVDD#0000#{5b45201d-...}` -> `ROOT\VNTREMOTEVDD\0000`.
fn instance_of(interface: &str) -> String {
    let path = interface.strip_prefix(r"\\?\").unwrap_or(interface);
    path.rsplit_once("#{")
        .map_or(path, |p| p.0)
        .replace('#', r"\")
        .to_ascii_uppercase()
}

pub fn target_of(p: &windows::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO) -> Target {
    let a = p.targetInfo.adapterId;
    (
        (a.HighPart as i64) << 32 | a.LowPart as i64,
        p.targetInfo.id,
    )
}

/// Instance ID of the device that is adapter `luid`.
pub(super) unsafe fn adapter_of(luid: windows::Win32::Foundation::LUID) -> String {
    use windows::Win32::Devices::Display::*;
    let mut ad = DISPLAYCONFIG_ADAPTER_NAME::default();
    ad.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME;
    ad.header.size = std::mem::size_of::<DISPLAYCONFIG_ADAPTER_NAME>() as u32;
    ad.header.adapterId = luid;
    if DisplayConfigGetDeviceInfo(&mut ad.header) != 0 {
        return String::new();
    }
    instance_of(&wide(&ad.adapterDevicePath))
}

/// Device `adapter_id` has a monitor connected, on the desktop or not.
pub fn connected(adapter_id: &str) -> bool {
    use windows::Win32::Devices::Display::*;
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut np, &mut nm).is_err() {
            return false;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ALL_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .is_err()
        {
            return false;
        }
        paths.truncate(np as usize);
        let mut seen: Vec<i64> = Vec::new();
        paths
            .iter()
            .filter(|p| p.targetInfo.targetAvailable.as_bool())
            .any(|p| {
                let adapter = target_of(p).0;
                if seen.contains(&adapter) {
                    return false;
                }
                seen.push(adapter);
                adapter_of(p.targetInfo.adapterId) == adapter_id
            })
    }
}

/// `\\.\DISPLAYN` -> its monitor.
unsafe fn monitors() -> HashMap<String, Monitor> {
    use windows::Win32::Devices::Display::*;
    let mut map = HashMap::new();
    let (mut np, mut nm) = (0u32, 0u32);
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
        return map;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    if QueryDisplayConfig(
        QDC_ONLY_ACTIVE_PATHS,
        &mut np,
        paths.as_mut_ptr(),
        &mut nm,
        modes.as_mut_ptr(),
        None,
    )
    .is_err()
    {
        return map;
    }
    for p in &paths[..np as usize] {
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        src.header.adapterId = p.sourceInfo.adapterId;
        src.header.id = p.sourceInfo.id;
        if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
            continue;
        }
        let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        tgt.header.adapterId = p.targetInfo.adapterId;
        tgt.header.id = p.targetInfo.id;
        if DisplayConfigGetDeviceInfo(&mut tgt.header) != 0 {
            continue;
        }
        let adapter_id = adapter_of(p.targetInfo.adapterId);
        let virt =
            super::vdisplay::is_driver_of(&adapter_id) || is_virtual_path(&tgt.monitorDevicePath);
        let m = Monitor {
            target: target_of(p),
            fallback: is_fallback_path(&adapter_id, &tgt.monitorDevicePath),
            adapter_id,
            virt,
        };
        map.insert(wide(&src.viewGdiDeviceName), m);
    }
    map
}

#[cfg(test)]
mod tests {
    #[test]
    fn fallback_requires_the_system_adapter_and_no_monitor_path() {
        let monitor: Vec<u16> = r"\\?\DISPLAY#Default_Monitor#0"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        assert!(super::is_fallback_path(r"ROOT\BASICDISPLAY\0000", &[0]));
        assert!(super::is_fallback_path(r"root\basicdisplay\0001", &[0]));
        assert!(!super::is_fallback_path(
            r"ROOT\BASICDISPLAY\0000",
            &monitor
        ));
        for adapter in [
            "",
            r"PCI\VEN_1234&DEV_1111\0",
            r"ROOT\VNTREMOTEVDD\0000",
            r"ROOT\BASICDISPLAY2\0000",
        ] {
            assert!(!super::is_fallback_path(adapter, &[0]));
        }
    }

    #[test]
    fn device_of_an_adapter_path() {
        let path = r"\\?\Root#VntRemoteVDD#0000#{5b45201d-f2f2-4f3b-85bb-30ff1f953599}";
        assert_eq!(super::instance_of(path), r"ROOT\VNTREMOTEVDD\0000");
        assert_eq!(
            super::instance_of(r"\\?\PCI#VEN_10DE&DEV_2684#4&1#{5b45201d}"),
            r"PCI\VEN_10DE&DEV_2684\4&1"
        );
    }
}

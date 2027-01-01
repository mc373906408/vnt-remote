// Adapted from uulan/client/src/host/vdisplay.rs (MIT, see LICENSE).
use super::display_off;
use super::displays::{self, Display, Target};
use super::dpi;
use super::log;
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Display::{SDC_APPLY, SDC_TOPOLOGY_EXTEND};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_NO_MORE_ITEMS};
use windows::Win32::System::Registry::*;

/// The driver's hardware ID (its INF), and the other one it goes by (devices made by a program
/// while it runs).
const HWID: &str = r"Root\MttVDD";
const HWIDS: [&str; 2] = [HWID, "MttVDD"];
/// Our device: ROOT\VNTREMOTEVDD\NNNN.
const DEVICE: &str = "VNTREMOTEVDD";
const REG_KEY: &str = r"SOFTWARE\MikeTheTech\VirtualDisplayDriver";
/// Where the setup program puts the driver package (MttVDD.inf / .dll / .cat).
const FILES: [&str; 3] = ["MttVDD.inf", "MttVDD.dll", "MttVDD.cat"];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// vdd next to the installed exe: the driver package, and its settings (the driver's host reads them
/// as LOCAL SERVICE, so not in the SYSTEM-only %ProgramData%\VNT Remote).
pub fn dir() -> PathBuf {
    std::env::current_exe()
        .expect("service path")
        .parent()
        .unwrap()
        .join("vdd")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

/// The driver's own EDID ("VDD by MTT", EDID MTT 1337), the rest of its 256 bytes zeros.
#[rustfmt::skip]
const EDID: [u8; 160] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x36, 0x94, 0x37, 0x13, 0xe7, 0x1e, 0xe7, 0x1e,
    0x1c, 0x22, 0x01, 0x03, 0x80, 0x32, 0x1f, 0x78, 0x07, 0xee, 0x95, 0xa3, 0x54, 0x4c, 0x99, 0x26,
    0x0f, 0x50, 0x54, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c,
    0x45, 0x00, 0x63, 0xc8, 0x10, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0xfd, 0x00, 0x17, 0xf0, 0x0f,
    0xff, 0x37, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xfc,
    0x00, 0x56, 0x44, 0x44, 0x20, 0x62, 0x79, 0x20, 0x4d, 0x54, 0x54, 0x0a, 0x20, 0x20, 0x01, 0xc2,
    0x02, 0x03, 0x20, 0x40, 0xe6, 0x06, 0x0d, 0x01, 0xa2, 0xa2, 0x10, 0xe3, 0x05, 0xd8, 0x00, 0x67,
    0xd8, 0x5d, 0xc4, 0x01, 0x6e, 0x80, 0x00, 0x68, 0x03, 0x0c, 0x00, 0x00, 0x00, 0x30, 0x00, 0x0b,
];

/// What the monitor says about itself: the driver's EDID, but as big as an ordinary desktop monitor
/// (27" at 16:9; wider ones as high). Windows picks the display scaling by that, 150 % for 4K and
/// 100 % for 1440 lines, and keeps what the user changes it to. The driver's own says 355 x 200 mm,
/// a 16" laptop: 250 % for 4K.
fn edid(s: Spec) -> [u8; 256] {
    let (w, h) = ((336 * s.width / s.height).min(4095), 336u32);
    let mut e = [0; 256];
    e[..EDID.len()].copy_from_slice(&EDID);
    // In cm, then in mm in the detailed timing.
    (e[21], e[22]) = ((w / 10).min(255) as u8, (h / 10) as u8);
    (e[66], e[67], e[68]) = (w as u8, h as u8, ((w >> 8) << 4 | h >> 8) as u8);
    for block in e.chunks_mut(128) {
        block[127] = block[..127].iter().fold(0u8, |sum, b| sum.wrapping_sub(*b));
    }
    e
}

/// vdd_settings.xml with `s` as the only size: first at `s.hz` (the preferred mode Windows picks
/// for a new monitor), then 120 Hz (if higher) and 60 Hz as fallbacks.
fn settings_xml(s: Spec) -> String {
    let mut rates = vec![s.hz];
    for r in [120u32, 60] {
        if !rates.contains(&r) {
            rates.push(r);
        }
    }
    let mut modes = String::new();
    for hz in rates {
        modes += &format!(
            "    <resolution><width>{}</width><height>{}</height><refresh_rate>{}</refresh_rate></resolution>\n",
            s.width, s.height, hz
        );
    }
    format!(
        "<?xml version='1.0' encoding='utf-8'?>
<!-- Written by VNT Remote for its virtual monitor (client/src/host/vdisplay.rs): each session rewrites it. -->
<vdd_settings>
  <monitors><count>1</count></monitors>
  <gpu><friendlyname>default</friendlyname></gpu>
  <resolutions>
{modes}  </resolutions>
  <logging><SendLogsThroughPipe>false</SendLogsThroughPipe><logging>false</logging><debuglogging>false</debuglogging></logging>
  <colour><SDR10bit>false</SDR10bit><HDRPlus>false</HDRPlus><ColourFormat>RGB</ColourFormat></colour>
  <cursor><HardwareCursor>true</HardwareCursor><CursorMaxX>128</CursorMaxX><CursorMaxY>128</CursorMaxY><AlphaCursorSupport>true</AlphaCursorSupport><XorCursorSupportLevel>2</XorCursorSupportLevel></cursor>
  <edid><CustomEdid>true</CustomEdid><CustomDisplayId>false</CustomDisplayId><PreventSpoof>false</PreventSpoof><EdidCeaOverride>false</EdidCeaOverride></edid>
  <iddcx><D3D12SwapChain>true</D3D12SwapChain><VirtualI2c>false</VirtualI2c><StaticDesktopReencodeFrameCount>0</StaticDesktopReencodeFrameCount></iddcx>
</vdd_settings>
"
    )
}

fn write_settings(s: Spec) -> Result<()> {
    for (name, data) in [
        ("user_edid.bin", &edid(s)[..]),
        ("vdd_settings.xml", settings_xml(s).as_bytes()),
    ] {
        let path = dir().join(name);
        let tmp = dir().join(format!("{name}.tmp"));
        std::fs::write(&tmp, data).with_context(|| format!("写入 {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("写入 {}", path.display()))?;
    }
    Ok(())
}

// ---- devices ------------------------------------------------------------------------

/// A device information set (destroyed on drop).
struct DevSet(HDEVINFO);

impl Drop for DevSet {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

/// A device with the driver.
struct Device {
    data: SP_DEVINFO_DATA,
    /// Instance ID, `ROOT\VNTREMOTEVDD\0000`.
    id: String,
}

struct Found {
    ours: Option<Device>,
    others: Vec<Device>,
}

impl Found {
    fn by_id(&self, id: &str) -> Option<&Device> {
        self.ours.iter().chain(&self.others).find(|d| d.id == id)
    }

    unsafe fn choose(&self) -> Result<&Device> {
        // All instances share VDDPath. A started adapter can still be waiting
        // for its first display target, so an empty desktop cannot prove idleness.
        for device in &self.others {
            check_borrowable(&device.id, node_status(&device.data))?;
        }
        if let Some(ours) = &self.ours {
            if self.others.is_empty() || path_is_ours() {
                return Ok(ours);
            }
        }
        self.others.first().ok_or_else(|| anyhow!(not_installed()))
    }
}

fn explicitly_disabled((status, problem): (CM_DEVNODE_STATUS_FLAGS, CM_PROB)) -> bool {
    status.0 & DN_STARTED.0 == 0 && status.0 & DN_HAS_PROBLEM.0 != 0 && problem == CM_PROB_DISABLED
}

fn check_borrowable(id: &str, state: Option<(CM_DEVNODE_STATUS_FLAGS, CM_PROB)>) -> Result<()> {
    let (status, problem) = state.context("无法确认第三方虚拟显示设备的状态")?;
    ensure!(
        status.0 & DN_STARTED.0 == 0,
        "第三方虚拟显示设备已被占用，请先在原应用中释放设备（{id}）"
    );
    ensure!(
        explicitly_disabled((status, problem)),
        "第三方虚拟显示设备未处于已禁用状态（{id}）"
    );
    Ok(())
}

/// Our own device, by its instance ID.
pub fn is_ours(id: &str) -> bool {
    id.to_ascii_uppercase()
        .starts_with(&format!(r"ROOT\{DEVICE}\"))
}

/// The device with this instance ID has the Virtual Display Driver.
pub fn is_driver_of(id: &str) -> bool {
    if id.is_empty() || is_ours(id) {
        return !id.is_empty();
    }
    unsafe {
        let mut node = 0u32;
        if CM_Locate_DevNodeW(
            &mut node,
            PCWSTR(wide(id).as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        ) != CR_SUCCESS
        {
            return false;
        }
        let mut buf = [0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        CM_Get_DevNode_Registry_PropertyW(
            node,
            CM_DRP_HARDWAREID,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            &mut len,
            0,
        ) == CR_SUCCESS
            && is_hwid(&multi_sz(&buf))
    }
}

fn is_hwid(ids: &[String]) -> bool {
    ids.iter()
        .any(|i| HWIDS.iter().any(|h| h.eq_ignore_ascii_case(i)))
}

fn multi_sz(w: &[u16]) -> Vec<String> {
    w.split(|&c| c == 0)
        .take_while(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

unsafe fn instance_id(set: &DevSet, d: &SP_DEVINFO_DATA) -> String {
    let mut buf = [0u16; 512];
    let mut n = 0u32;
    if SetupDiGetDeviceInstanceIdW(set.0, d, Some(&mut buf), Some(&mut n)).is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)])
}

unsafe fn hardware_ids(set: &DevSet, d: &SP_DEVINFO_DATA) -> Vec<String> {
    let mut buf = [0u8; 1024];
    if SetupDiGetDeviceRegistryPropertyW(set.0, d, SPDRP_HARDWAREID, None, Some(&mut buf), None)
        .is_err()
    {
        return Vec::new();
    }
    let w: Vec<u16> = buf
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    multi_sz(&w)
}

/// The display-class devices with the driver (of others', not the ones that are no longer there).
unsafe fn find() -> Result<(DevSet, Found)> {
    let set = DevSet(SetupDiGetClassDevsW(
        Some(&GUID_DEVCLASS_DISPLAY),
        PCWSTR::null(),
        None,
        SETUP_DI_GET_CLASS_DEVS_FLAGS(0),
    )?);
    let mut found = Found {
        ours: None,
        others: Vec::new(),
    };
    for i in 0.. {
        let mut d = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if let Err(e) = SetupDiEnumDeviceInfo(set.0, i, &mut d) {
            if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() {
                break;
            }
            continue;
        }
        if !is_hwid(&hardware_ids(&set, &d)) {
            continue;
        }
        let dev = Device {
            id: instance_id(&set, &d).to_ascii_uppercase(),
            data: d,
        };
        if is_ours(&dev.id) {
            found.ours = Some(dev);
        } else if node_status(&d).is_some() {
            ensure!(!dev.id.is_empty(), "无法识别第三方虚拟显示设备");
            found.others.push(dev);
        }
    }
    Ok((set, found))
}

unsafe fn set_state(set: &DevSet, d: &SP_DEVINFO_DATA, enable: bool) -> Result<()> {
    let p = SP_PROPCHANGE_PARAMS {
        ClassInstallHeader: SP_CLASSINSTALL_HEADER {
            cbSize: std::mem::size_of::<SP_CLASSINSTALL_HEADER>() as u32,
            InstallFunction: DIF_PROPERTYCHANGE,
        },
        StateChange: if enable { DICS_ENABLE } else { DICS_DISABLE },
        Scope: DICS_FLAG_GLOBAL,
        HwProfile: 0,
    };
    SetupDiSetClassInstallParamsW(
        set.0,
        Some(d),
        Some(&p.ClassInstallHeader),
        std::mem::size_of::<SP_PROPCHANGE_PARAMS>() as u32,
    )?;
    SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, set.0, Some(d)).with_context(|| {
        if enable {
            "启用虚拟显示器"
        } else {
            "停用虚拟显示器"
        }
    })?;
    Ok(())
}

/// None: the device is not there (Windows only remembers it).
unsafe fn node_status(d: &SP_DEVINFO_DATA) -> Option<(CM_DEVNODE_STATUS_FLAGS, CM_PROB)> {
    let (mut status, mut problem) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
    (CM_Get_DevNode_Status(&mut status, &mut problem, d.DevInst, 0) == CR_SUCCESS)
        .then_some((status, problem))
}

/// Started, i.e. not disabled (and driver installed).
unsafe fn enabled(d: &SP_DEVINFO_DATA) -> bool {
    node_status(d).is_some_and(|(status, _)| status.0 & DN_STARTED.0 != 0)
}

// ---- install ------------------------------------------------------------------------

fn read_vddpath() -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(REG_KEY).as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
        .ok()
        .ok()?;
        let mut buf = [0u16; 520];
        let mut len = (buf.len() * 2) as u32;
        let r = RegQueryValueExW(
            key,
            PCWSTR(wide("VDDPATH").as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(key);
        r.ok().ok()?;
        Some(String::from_utf16_lossy(
            &buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)],
        ))
    }
}

fn same_dir(a: &str, b: &Path) -> bool {
    a.trim_end_matches('\\')
        .eq_ignore_ascii_case(b.display().to_string().trim_end_matches('\\'))
}

fn path_is_ours() -> bool {
    read_vddpath().is_some_and(|p| same_dir(&p, &dir()))
}

fn set_vddpath(path: Option<&Path>) -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(wide(REG_KEY).as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let name = wide("VDDPATH");
        let r = match path {
            Some(p) => {
                let v = wide(&p.display().to_string());
                RegSetValueExW(
                    key,
                    PCWSTR(name.as_ptr()),
                    None,
                    REG_SZ,
                    Some(std::slice::from_raw_parts(
                        v.as_ptr() as *const u8,
                        v.len() * 2,
                    )),
                )
            }
            None => RegDeleteValueW(key, PCWSTR(name.as_ptr())),
        };
        let _ = RegCloseKey(key);
        r.ok()?;
        Ok(())
    }
}

/// HKLM\Software\VNT Remote: the driver package's name in the driver store (oemNN.inf), for uninstall.
const VDD_INF: &str = "VddInf";
/// There too: why the driver could not be installed, for 本机 and the viewer.
const VDD_ERROR: &str = "VddError";
/// There too: the settings path another program left behind when its driver went, for uninstall.
const VDD_PATH_BEFORE: &str = "VddPathBefore";
/// There too, while another program's device is borrowed: `on` / `off`, its instance ID and the mode it
/// had ("on ROOT\DISPLAY\0000 1920 1080 60"), for the next host if this one dies.
const VDD_BORROWED: &str = "VddBorrowed";

fn remember(name: &str, text: Option<&str>) {
    if let Err(error) = write_record(name, text) {
        tracing::warn!(name, %error, "保存虚拟屏驱动信息失败");
    }
}

pub(super) fn write_record(name: &str, text: Option<&str>) -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!(r"Software\VNT Remote"),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_ALL_ACCESS,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let name = wide(name);
        let name = PCWSTR(name.as_ptr());
        let result = match text {
            Some(t) => {
                let v = wide(t);
                RegSetValueExW(
                    key,
                    name,
                    None,
                    REG_SZ,
                    Some(std::slice::from_raw_parts(
                        v.as_ptr() as *const u8,
                        v.len() * 2,
                    )),
                )
            }
            None => RegDeleteValueW(key, name),
        };
        let _ = RegCloseKey(key);
        if text.is_some() || result != ERROR_FILE_NOT_FOUND {
            result.ok()?;
        }
        Ok(())
    }
}

fn remembered(name: &str) -> Option<String> {
    read_record(name).ok().flatten()
}

pub(super) fn read_record(name: &str) -> Result<Option<String>> {
    unsafe {
        let mut key = HKEY::default();
        let opened = RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!(r"Software\VNT Remote"),
            None,
            KEY_READ,
            &mut key,
        );
        if opened == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        opened.ok()?;
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let name = wide(name);
        let r = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(key);
        if r == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        r.ok()?;
        let end = buf
            .iter()
            .position(|&c| c == 0)
            .context("驱动记录缺少结束符")?;
        ensure!(end > 0, "空的虚拟屏驱动记录");
        Ok(Some(String::from_utf16(&buf[..end])?))
    }
}

/// How `install` went.
pub fn remember_install(r: &Result<()>) {
    let why = r
        .as_ref()
        .err()
        .map(|e| format!("{e:#}").chars().take(300).collect::<String>());
    remember(VDD_ERROR, why.as_deref());
}

fn not_installed() -> String {
    match remembered(VDD_ERROR) {
        Some(e) => format!("虚拟显示器驱动没有装上：{e}"),
        None => "虚拟显示器驱动没有装上".into(),
    }
}

/// Device Manager's code for what is wrong with the device, if anything (disabled is how it should be).
unsafe fn problem_code(d: &SP_DEVINFO_DATA) -> Option<u32> {
    let (status, problem) = node_status(d)?;
    (status.0 & DN_HAS_PROBLEM.0 != 0 && problem != CM_PROB_DISABLED).then_some(problem.0)
}

/// --install-service, as administrator: the driver package from `src` (next to the exe being
/// installed) into vdd next to the installed exe, into the driver store (where Windows asks whether
/// to trust its publisher, unless it already does), and onto our device, which is then disabled
/// until a session needs it. `previous`: the vdd folder of the copy the service ran so far (VNT Remote
/// moved): the driver's settings may point there, and that is ours too.
pub fn install(src: &Path, previous: Option<&Path>) -> Result<()> {
    let dst = dir();
    if !FILES
        .iter()
        .all(|f| src.join(f).exists() || dst.join(f).exists())
    {
        bail!("安装包里没有虚拟显示器驱动（{}）", src.display());
    }
    std::fs::create_dir_all(&dst)?;
    if src.canonicalize().ok() != dst.canonicalize().ok() {
        for f in FILES {
            if src.join(f).exists() {
                std::fs::copy(src.join(f), dst.join(f)).with_context(|| format!("复制 {f}"))?;
            }
        }
    }
    unsafe {
        let (_set, found) = find()?;
        if !found.others.is_empty() {
            // Installing the driver would also replace theirs.
            log("已检测到其他程序安装的 Virtual Display Driver，使用虚拟屏时将检查设备是否空闲");
            return Ok(());
        }
    }
    // Left behind by a program whose driver is gone.
    if let Some(p) =
        read_vddpath().filter(|p| !same_dir(p, &dst) && !previous.is_some_and(|o| same_dir(p, o)))
    {
        remember(VDD_PATH_BEFORE, Some(&p));
    }
    set_vddpath(Some(&dst))?;
    write_settings(Spec {
        width: 1920,
        height: 1080,
        hz: 60,
    })?;
    let inf = dst.join("MttVDD.inf");
    let inf_w = wide(&inf.display().to_string());
    unsafe {
        // Into the driver store (the publisher prompt, if any, is here).
        let mut oem = [0u16; 260];
        let mut comp = PWSTR::null();
        SetupCopyOEMInfW(
            PCWSTR(inf_w.as_ptr()),
            PCWSTR::null(),
            SPOST_PATH,
            SP_COPY_STYLE(0),
            Some(&mut oem),
            None,
            Some(&mut comp),
        )
        .context("把虚拟显示器驱动放进驱动库（没有信任它的发布者？）")?;
        if !comp.is_null() {
            remember(VDD_INF, Some(&comp.to_string().unwrap_or_default()));
        }
        let (set, found) = find()?;
        let created = found.ours.is_none();
        if created {
            let list = DevSet(SetupDiCreateDeviceInfoList(
                Some(&GUID_DEVCLASS_DISPLAY),
                None,
            )?);
            let mut d = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            SetupDiCreateDeviceInfoW(
                list.0,
                PCWSTR(wide(DEVICE).as_ptr()),
                &GUID_DEVCLASS_DISPLAY,
                PCWSTR(wide("VNT Remote 虚拟显示器").as_ptr()),
                None,
                DICD_GENERATE_ID,
                Some(&mut d),
            )?;
            let ids: Vec<u8> = wide(HWID)
                .into_iter()
                .chain(Some(0))
                .flat_map(|c| c.to_le_bytes())
                .collect();
            SetupDiSetDeviceRegistryPropertyW(list.0, &mut d, SPDRP_HARDWAREID, Some(&ids))?;
            SetupDiCallClassInstaller(DIF_REGISTERDEVICE, list.0, Some(&d))
                .context("创建虚拟显示器设备")?;
        }
        drop(set);
        let mut reboot = windows::core::BOOL(0);
        if let Err(e) = UpdateDriverForPlugAndPlayDevicesW(
            None,
            PCWSTR(wide(HWID).as_ptr()),
            PCWSTR(inf_w.as_ptr()),
            UPDATEDRIVERFORPLUGANDPLAYDEVICES_FLAGS(0),
            Some(&mut reboot),
        ) {
            // ERROR_NO_MORE_ITEMS: the device already has this driver.
            if e.code() != ERROR_NO_MORE_ITEMS.to_hresult() {
                if created {
                    let _ = remove_device();
                }
                return Err(anyhow!(e).context("给虚拟显示器设备装驱动"));
            }
        }
        let (set, found) = find()?;
        let device = found.ours.context("虚拟显示器设备没有建好")?;
        disable_owned(set, device)?;
    }
    Ok(())
}

// Driver binding and display hotplug can both race DIF_PROPERTYCHANGE.
// Retry only on the same owned instance, never on a borrowed adapter.
unsafe fn disable_owned(mut set: DevSet, mut device: Device) -> Result<()> {
    for attempt in 1..=3 {
        if node_status(&device.data).is_some_and(explicitly_disabled) {
            return Ok(());
        }
        let Err(error) = set_state(&set, &device.data, false) else {
            break;
        };
        let transient = error
            .downcast_ref::<windows::core::Error>()
            .is_some_and(|e| e.code() == ERROR_INVALID_DATA.to_hresult());
        if !transient || attempt == 3 {
            return Err(error);
        }
        tracing::warn!(id = %device.id, attempt, "停用虚拟显示器失败，重新枚举设备：{error:#}");
        std::thread::sleep(Duration::from_millis(100));
        let (next_set, next) = find()?;
        device = next
            .ours
            .filter(|d| d.id == device.id)
            .context("待停用的虚拟显示设备已变化")?;
        set = next_set;
    }
    wait_disabled(&device)
}

unsafe fn wait_disabled(device: &Device) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !node_status(&device.data).is_some_and(explicitly_disabled) {
        ensure!(Instant::now() < deadline, "虚拟设备 {} 未停用", device.id);
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

unsafe fn remove_device() -> Result<()> {
    let (set, found) = find()?;
    let Some(d) = found.ours else { return Ok(()) };
    let p = SP_REMOVEDEVICE_PARAMS {
        ClassInstallHeader: SP_CLASSINSTALL_HEADER {
            cbSize: std::mem::size_of::<SP_CLASSINSTALL_HEADER>() as u32,
            InstallFunction: DIF_REMOVE,
        },
        Scope: DI_REMOVEDEVICE_GLOBAL,
        HwProfile: 0,
    };
    SetupDiSetClassInstallParamsW(
        set.0,
        Some(&d.data),
        Some(&p.ClassInstallHeader),
        std::mem::size_of::<SP_REMOVEDEVICE_PARAMS>() as u32,
    )?;
    SetupDiCallClassInstaller(DIF_REMOVE, set.0, Some(&d.data))?;
    Ok(())
}

/// --uninstall-service: our device, the driver package (unless another device uses it) and the
/// settings path.
pub fn uninstall(previous: Option<&Path>) {
    unsafe {
        if let Err(e) = remove_device() {
            log(format!("虚拟显示器设备没有删掉：{e:#}"));
        }
        let others = find().map(|(_, f)| !f.others.is_empty()).unwrap_or(true);
        if !others {
            if let Some(inf) = remembered(VDD_INF) {
                let _ = SetupUninstallOEMInfW(PCWSTR(wide(&inf).as_ptr()), 0, None);
            }
        }
    }
    remember(VDD_INF, None);
    remember(VDD_ERROR, None);
    let before = remembered(VDD_PATH_BEFORE);
    if read_vddpath()
        .is_some_and(|p| same_dir(&p, &dir()) || previous.is_some_and(|o| same_dir(&p, o)))
    {
        let _ = set_vddpath(before.as_deref().map(Path::new));
    }
    remember(VDD_PATH_BEFORE, None);
}

// ---- sessions -----------------------------------------------------------------------

// The broker serializes leases across agents. Only the outer authenticated
// session owns a reconnect timer. EOF here must start recovery immediately.
struct Shown {
    id: String,
    original: Option<display_off::Layout>,
}

impl Shown {
    fn restore(&self) -> Result<()> {
        dpi::restore(&self.id)?;
        unsafe { turn_off(&self.id)? };
        if !is_ours(&self.id) {
            write_record(VDD_BORROWED, None)?;
        }
        if let Some(layout) = &self.original {
            layout.restore_after_release()?;
        }
        display_off::restore_original()?;
        Ok(())
    }
}

pub struct Hold {
    pub target: Target,
    shown: Option<Shown>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(s) = self.shown.take() {
            if let Err(error) = s.restore() {
                log(format!("虚拟屏释放失败，等待恢复：{error:#}"));
            }
        }
    }
}

impl Hold {
    pub fn release_now(mut self) -> Result<()> {
        self.shown.take().context("虚拟屏已释放")?.restore()
    }

    // Keep the last working output until the interactive agent can recover
    // the physical desktop. The enabled device or loan is the durable marker.
    pub fn defer(mut self) {
        self.shown.take();
    }
}

/// Locate the exact device again. Another program may have installed an
/// additional VDD since the loan was recorded.
unsafe fn turn_off(id: &str) -> Result<()> {
    let (set, found) = find()?;
    if is_ours(id) {
        let device = found
            .ours
            .filter(|d| d.id == id)
            .context("待停用的虚拟显示设备已变化")?;
        disable_owned(set, device)?;
    } else {
        let device = found.by_id(id).context("借用的虚拟显示设备已变化")?;
        if enabled(&device.data) {
            set_state(&set, &device.data, false)?;
        }
        wait_disabled(device)?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while displays::all().iter().any(|d| d.adapter_id == id) {
        ensure!(Instant::now() < deadline, "虚拟设备 {id} 仍在输出");
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn our_enabled_device() -> Result<Option<String>> {
    let (_set, found) = unsafe { find()? };
    Ok(found
        .ours
        .filter(|d| unsafe { enabled(&d.data) })
        .map(|d| d.id))
}

/// Session 0 can inspect the device and the loan but cannot apply a topology.
pub fn needs_recovery() -> Result<bool> {
    Ok(read_record(VDD_BORROWED)?.is_some()
        || our_enabled_device()?.is_some()
        || display_off::has_original()?)
}

pub fn cleanup() -> Result<()> {
    let ours = our_enabled_device()?;
    let record = read_record(VDD_BORROWED)?;
    let borrowed = record
        .as_deref()
        .map(|s| borrowed_from(s).context("无效的虚拟屏借用记录"))
        .transpose()?;
    if ours.is_none() && borrowed.is_none() && !display_off::has_original()? {
        return Ok(());
    }
    // Never disable the only visible output while a connected physical
    // monitor is still dark. Systems with no physical target are headless.
    // Recover DPI while the virtual source is still active. A scale failure
    // must not prevent the physical desktop from coming back.
    let scale = match (&ours, &borrowed) {
        (_, Some(loan)) => dpi::restore(loan.id),
        (Some(id), None) => dpi::restore(id),
        _ => Ok(()),
    };
    display_off::recover()?;
    scale?;
    if let Some(id) = ours {
        unsafe { turn_off(&id)? };
    }
    if let Some(b) = borrowed {
        if b.was_on {
            display_off::restore_kept()?;
            if let Some(mode) = b.mode {
                let m = displays::all()
                    .into_iter()
                    .find(|m| m.adapter_id == b.id)
                    .context("借用的虚拟屏尚未恢复")?;
                if current_mode(&m.device) != Some(mode) {
                    set_mode(&m.device, mode, false)?;
                }
                ensure!(
                    current_mode(&m.device) == Some(mode),
                    "借用的虚拟屏模式未恢复"
                );
            }
        } else {
            unsafe { turn_off(b.id)? };
        }
        write_record(VDD_BORROWED, None)?;
    }
    display_off::restore_original()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BorrowedFrom<'a> {
    was_on: bool,
    id: &'a str,
    mode: Option<Spec>,
}

/// Reads what VDD_BORROWED says.
fn borrowed_from(s: &str) -> Option<BorrowedFrom<'_>> {
    let mut words = s.split_whitespace();
    let was_on = match words.next()? {
        "on" => true,
        "off" => false,
        _ => return None,
    };
    let id = words.next()?;
    if is_ours(id) || !id.contains('\\') {
        return None;
    }
    let mode = if let Some(width) = words.next() {
        let mode = Spec {
            width: width.parse().ok()?,
            height: words.next()?.parse().ok()?,
            hz: words.next()?.parse().ok()?,
        };
        if mode.width == 0 || mode.height == 0 || mode.hz == 0 || words.next().is_some() {
            return None;
        }
        Some(mode)
    } else {
        None
    };
    Some(BorrowedFrom { was_on, id, mode })
}

/// Called on the interactive desktop with the exclusive agent lock held.
pub fn acquire(spec: Spec) -> Result<Hold> {
    let shown = unsafe { turn_on(spec)? };
    let id = shown.id.clone();
    let mut hold = Hold {
        target: Default::default(),
        shown: Some(shown),
    };
    let m = match appeared(&id) {
        Some(m) => m,
        None => {
            let code = unsafe { find() }.ok().and_then(|(_set, found)| {
                found
                    .by_id(&id)
                    .and_then(|d| unsafe { problem_code(&d.data) })
            });
            hold.release_now().context("虚拟屏未出现，回滚失败")?;
            bail!(
                "虚拟显示器 10 秒内没有出现{}",
                code.map_or(String::new(), |c| format!("，设备管理器里的代码 {c}"))
            );
        }
    };
    hold.target = m.target;
    let ours = is_ours(&id);
    let want = if ours {
        spec
    } else {
        closest(&modes(&m.device), spec).unwrap_or(spec)
    };
    // Windows starts it at the EDID's preferred 1920x1080@60, not at the driver's first mode.
    // Check refresh rate as well as resolution (a 1080p viewer asking for 120/144 Hz needs set_mode too).
    let mut note = String::new();
    let cur = current_mode(&m.device).unwrap_or(Spec {
        width: m.width(),
        height: m.height(),
        hz: 0,
    });
    if cur != want {
        note = match set_mode(&m.device, want, ours) {
            Ok(hz) => {
                // Until DXGI has the new size.
                let end = Instant::now() + Duration::from_secs(3);
                while Instant::now() < end
                    && !displays::all().iter().any(|d| {
                        d.target == m.target && (d.width(), d.height()) == (want.width, want.height)
                    })
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                format!(", set to {}x{} @{hz}Hz", want.width, want.height)
            }
            Err(e) => format!(", stays {}x{} @{}Hz: {e:#}", cur.width, cur.height, cur.hz),
        };
    }
    let whose = if ours {
        ""
    } else {
        ", borrowed from another program"
    };
    log(format!(
        "virtual monitor {} on (wanted {}x{} @{}Hz{whose}){note}",
        m.device, spec.width, spec.height, spec.hz
    ));
    Ok(hold)
}

/// Enables our device at `spec`, or borrows an explicitly disabled adapter.
unsafe fn turn_on(spec: Spec) -> Result<Shown> {
    let (set, found) = find()?;
    let d = found.choose()?;
    // Enabling a new output can replace unsaved display settings before
    // exclusive mode even starts. A headless session has no layout to save.
    let original = displays::all()
        .iter()
        .any(|display| !display.virt && !display.fallback)
        .then(display_off::query)
        .transpose()?;
    if let Some(layout) = &original {
        layout.remember()?;
    }
    let shown = Shown {
        id: d.id.clone(),
        original,
    };
    if is_ours(&d.id) {
        if !path_is_ours() {
            set_vddpath(Some(&dir()))?;
        }
        write_settings(spec)?;
        if enabled(&d.data) {
            set_state(&set, &d.data, false)?;
        }
        set_state(&set, &d.data, true)?;
        return Ok(shown);
    }
    // Installing the driver for theirs turned ours on as well: not a monitor anyone wants.
    if let Some(ours) = &found.ours {
        if enabled(&ours.data) {
            turn_off(&ours.id)?;
        }
    }
    write_record(VDD_BORROWED, Some(&format!("off {}", d.id)))?;
    // Another application can start the adapter independently of our agent lock.
    if let Err(error) = check_borrowable(&d.id, node_status(&d.data)) {
        write_record(VDD_BORROWED, None)?;
        return Err(error);
    }
    if let Err(error) = set_state(&set, &d.data, true) {
        // A failed class installer can still have changed the device.
        turn_off(&d.id).context("启用第三方虚拟屏失败，设备未能回滚")?;
        write_record(VDD_BORROWED, None)?;
        return Err(error);
    }
    Ok(shown)
}

/// Windows lists the monitor a moment after the driver starts. Not at all if it keeps a layout
/// without it (a monitor turned off in Settings, 仅电脑屏幕): then the desktop is extended to it.
fn appeared(id: &str) -> Option<Display> {
    let start = Instant::now();
    let mut connected = None;
    let mut extended = false;
    loop {
        if let Some(m) = displays::all().into_iter().find(|m| m.adapter_id == id) {
            return Some(m);
        }
        if start.elapsed() >= Duration::from_secs(10) {
            return None;
        }
        if connected.is_none() && displays::connected(id) {
            connected = Some(Instant::now());
        }
        if !extended && connected.is_some_and(|t| t.elapsed() >= Duration::from_secs(1)) {
            extended = true;
            let r = display_off::apply(None, SDC_APPLY | SDC_TOPOLOGY_EXTEND);
            log(format!(
                "virtual monitor: connected but not on the desktop, extending it: {r:?}"
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The sizes and rates monitor `device` offers.
fn modes(device: &str) -> Vec<Spec> {
    use windows::Win32::Graphics::Gdi::*;
    let name = wide(device);
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let mut v = Vec::new();
    while unsafe {
        EnumDisplaySettingsW(
            PCWSTR(name.as_ptr()),
            ENUM_DISPLAY_SETTINGS_MODE(v.len() as u32),
            &mut dm,
        )
    }
    .as_bool()
    {
        v.push(Spec {
            width: dm.dmPelsWidth,
            height: dm.dmPelsHeight,
            hz: dm.dmDisplayFrequency,
        });
    }
    v
}

/// The mode that shows the most on a screen of `want`'s size, scaled to fit: the smallest of those
/// that are about as good, at the wanted rate, else the next higher one.
fn closest(modes: &[Spec], want: Spec) -> Option<Spec> {
    let pixels = |m: &Spec| {
        let fit = (want.width as f64 / m.width as f64)
            .min(want.height as f64 / m.height as f64)
            .min(1.0);
        m.width as f64 * m.height as f64 * fit * fit
    };
    let best = modes.iter().map(pixels).fold(0.0, f64::max);
    let area = |m: &Spec| m.width * m.height;
    let size = modes
        .iter()
        .filter(|m| pixels(m) >= best * 0.98)
        .min_by_key(|m| area(m))?;
    let same = modes
        .iter()
        .filter(|m| (m.width, m.height) == (size.width, size.height));
    same.copied()
        .min_by_key(|m| (m.hz < want.hz, m.hz.abs_diff(want.hz)))
}

pub fn current_mode(device: &str) -> Option<Spec> {
    use windows::Win32::Graphics::Gdi::*;
    let name = wide(device);
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() }
        .then_some(Spec {
            width: dm.dmPelsWidth,
            height: dm.dmPelsHeight,
            hz: dm.dmDisplayFrequency,
        })
}

/// Switches monitor `device` (\\.\DISPLAYn) to `s`, trying s.hz then 120 Hz then 60 Hz. Returns the
/// rate. `keep`: Windows remembers it for this monitor.
fn set_mode(device: &str, s: Spec, keep: bool) -> Result<u32> {
    use windows::Win32::Graphics::Gdi::*;
    let flags = if keep {
        CDS_UPDATEREGISTRY | CDS_GLOBAL
    } else {
        CDS_TYPE(0)
    };
    let name = wide(device);
    let mut rates = vec![s.hz];
    for r in [120u32, 60] {
        if !rates.contains(&r) {
            rates.push(r);
        }
    }
    let mut last = DISP_CHANGE_SUCCESSFUL;
    for hz in rates {
        let dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
            dmPelsWidth: s.width,
            dmPelsHeight: s.height,
            dmDisplayFrequency: hz,
            ..Default::default()
        };
        last = unsafe {
            ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&dm), None, flags, None)
        };
        if last == DISP_CHANGE_SUCCESSFUL {
            return Ok(hz);
        }
    }
    bail!("ChangeDisplaySettingsEx {}", last.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicitly_disabled_third_party_adapter_is_available() {
        let id = r"ROOT\UULANVDD\0000";
        assert!(check_borrowable(id, Some((DN_HAS_PROBLEM, CM_PROB_DISABLED))).is_ok());
        for state in [
            None,
            Some((DN_STARTED, CM_PROB(0))),
            Some((DN_STARTED | DN_HAS_PROBLEM, CM_PROB_DISABLED)),
            Some((CM_DEVNODE_STATUS_FLAGS(0), CM_PROB_DISABLED)),
            Some((DN_HAS_PROBLEM, CM_PROB(10))),
        ] {
            assert!(check_borrowable(id, state).is_err());
        }
    }

    #[test]
    fn loan_recovery_targets_the_exact_instance_even_when_enumeration_changes() {
        let device = |id: &str| Device {
            id: id.into(),
            data: SP_DEVINFO_DATA::default(),
        };
        let loan = r"ROOT\DISPLAY\0001";
        let found = Found {
            ours: Some(device(r"ROOT\VNTREMOTEVDD\0000")),
            others: vec![device(r"ROOT\DISPLAY\0000"), device(loan)],
        };
        assert_eq!(found.by_id(loan).unwrap().id, loan);
        assert!(found.by_id(r"ROOT\DISPLAY\0002").is_none());
    }

    #[test]
    fn legacy_loans_preserve_state_and_reject_partial_records() {
        let id = r"ROOT\DISPLAY\0000";
        assert_eq!(
            borrowed_from(r"on ROOT\DISPLAY\0000 1920 1080 144"),
            Some(BorrowedFrom {
                was_on: true,
                id,
                mode: Some(Spec {
                    width: 1920,
                    height: 1080,
                    hz: 144
                }),
            })
        );
        assert_eq!(
            borrowed_from(r"off ROOT\DISPLAY\0000"),
            Some(BorrowedFrom {
                was_on: false,
                id,
                mode: None
            })
        );
        for bad in [
            r"unknown ROOT\DISPLAY\0000",
            r"on ROOT\DISPLAY\0000 1920 1080",
            r"on ROOT\DISPLAY\0000 1920 1080 0",
            r"off ROOT\VNTREMOTEVDD\0000",
            "on",
        ] {
            assert_eq!(borrowed_from(bad), None, "{bad}");
        }
    }
}

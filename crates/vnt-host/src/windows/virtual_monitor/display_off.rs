// Adapted from uulan/client/src/host/display_off.rs (MIT, see LICENSE).
//! Temporary exclusive desktop. Restore the output before disabling the VDD.

use super::displays::{self, Display};
use super::log;
use super::native::Desktop;
use super::vdisplay::{self, Spec};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_NOT_SUPPORTED, LUID, POINTL};
use windows::Win32::Graphics::Gdi::{
    DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID,
};

#[derive(Clone)]
pub struct Layout {
    pub(super) paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

const ORIGINAL_LAYOUT: &str = "VddLayout";

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedLayout {
    version: u32,
    outputs: Vec<SavedOutput>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedOutput {
    target: displays::Target,
    source: displays::Target,
    width: u32,
    height: u32,
    pixel_format: i32,
    position: [i32; 2],
    rotation: i32,
    refresh: [u32; 2],
    scaling: i32,
    scan_line: i32,
}

impl SavedLayout {
    fn capture(layout: &Layout) -> Result<Self> {
        let outputs = layout
            .paths
            .iter()
            .map(|path| {
                let source = layout.source(path).context("原布局缺少源模式")?;
                Ok(SavedOutput {
                    target: displays::target_of(path),
                    source: source_of(path),
                    width: source.width,
                    height: source.height,
                    pixel_format: source.pixelFormat.0,
                    position: [source.position.x, source.position.y],
                    rotation: path.targetInfo.rotation.0,
                    refresh: [
                        path.targetInfo.refreshRate.Numerator,
                        path.targetInfo.refreshRate.Denominator,
                    ],
                    scaling: path.targetInfo.scaling.0,
                    scan_line: path.targetInfo.scanLineOrdering.0,
                })
            })
            .collect::<Result<_>>()?;
        let saved = Self {
            version: 1,
            outputs,
        };
        saved.validate()?;
        Ok(saved)
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "未知的虚拟屏原布局版本");
        ensure!(!self.outputs.is_empty(), "原布局没有输出");
        for (index, saved) in self.outputs.iter().enumerate() {
            ensure!(
                saved.width > 0
                    && saved.height > 0
                    && saved.refresh[0] > 0
                    && saved.refresh[1] > 0
                    && (1..=5).contains(&saved.pixel_format)
                    && (1..=4).contains(&saved.rotation)
                    && !self.outputs[..index]
                        .iter()
                        .any(|other| other.target == saved.target),
                "无效的虚拟屏原布局"
            );
            for other in &self.outputs[..index] {
                if saved.source == other.source {
                    ensure!(
                        saved.width == other.width
                            && saved.height == other.height
                            && saved.pixel_format == other.pixel_format
                            && saved.position == other.position,
                        "镜像输出的源模式不一致"
                    );
                }
            }
        }
        Ok(())
    }

    fn rebuild(&self, mut current: Layout) -> Result<Option<Layout>> {
        self.validate()?;
        // Keep new outputs and reject identities from another adapter lifetime.
        if self.outputs.len() != current.paths.len()
            || !self.outputs.iter().all(|saved| {
                current.has_target(saved.target)
                    && current
                        .paths
                        .iter()
                        .any(|path| source_of(path).0 == saved.source.0)
            })
        {
            return Ok(None);
        }
        current.paths.sort_by_key(|path| {
            self.outputs
                .iter()
                .position(|saved| displays::target_of(path) == saved.target)
                .unwrap_or(usize::MAX)
        });
        current.modes.clear();
        for saved in &self.outputs {
            let path = current
                .paths
                .iter_mut()
                .find(|path| displays::target_of(path) == saved.target)
                .context("原布局目标已下线")?;
            let adapter = LUID {
                LowPart: saved.source.0 as u32,
                HighPart: (saved.source.0 >> 32) as i32,
            };
            let index = current
                .modes
                .iter()
                .position(|mode| mode.adapterId == adapter && mode.id == saved.source.1)
                .unwrap_or_else(|| {
                    let index = current.modes.len();
                    current.modes.push(DISPLAYCONFIG_MODE_INFO {
                        infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                        id: saved.source.1,
                        adapterId: adapter,
                        ..Default::default()
                    });
                    index
                });
            current.modes[index].Anonymous = DISPLAYCONFIG_MODE_INFO_0 {
                sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                    width: saved.width,
                    height: saved.height,
                    pixelFormat: DISPLAYCONFIG_PIXELFORMAT(saved.pixel_format),
                    position: POINTL {
                        x: saved.position[0],
                        y: saved.position[1],
                    },
                },
            };
            path.sourceInfo.adapterId = adapter;
            path.sourceInfo.id = saved.source.1;
            path.sourceInfo.Anonymous.modeInfoIdx = index as u32;
            path.targetInfo.rotation = DISPLAYCONFIG_ROTATION(saved.rotation);
            path.targetInfo.scaling = DISPLAYCONFIG_SCALING(saved.scaling);
            path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING(saved.scan_line);
            path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
                Numerator: saved.refresh[0],
                Denominator: saved.refresh[1],
            };
            // The system database may have selected a different target timing.
            // Let Windows resolve it from the restored source mode and rate.
            path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        }
        Ok(Some(current))
    }
}

fn source_of(path: &DISPLAYCONFIG_PATH_INFO) -> displays::Target {
    let source = &path.sourceInfo;
    (
        ((source.adapterId.HighPart as i64) << 32) | source.adapterId.LowPart as i64,
        source.id,
    )
}

pub(super) fn has_original() -> Result<bool> {
    Ok(vdisplay::read_record(ORIGINAL_LAYOUT)?.is_some())
}

pub(super) fn restore_original() -> Result<()> {
    let Some(record) = vdisplay::read_record(ORIGINAL_LAYOUT)? else {
        return Ok(());
    };
    let saved: SavedLayout = serde_json::from_str(&record).context("读取虚拟屏原布局")?;
    let current = query()?;
    if let Some(layout) = saved.rebuild(current.clone())? {
        if layout.needs_restore(&current) {
            restore(&layout)?;
        }
    }
    vdisplay::write_record(ORIGINAL_LAYOUT, None)
}

/// The active display paths and their modes.
pub fn query() -> Result<Layout> {
    query_paths(QDC_ONLY_ACTIVE_PATHS)
}

fn query_paths(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Result<Layout> {
    unsafe {
        for _ in 0..3 {
            let (mut np, mut nm) = (0u32, 0u32);
            GetDisplayConfigBufferSizes(flags, &mut np, &mut nm).ok()?;
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let r = QueryDisplayConfig(
                flags,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                None,
            );
            // The layout changed between the two calls: again.
            if r == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            r.ok()?;
            paths.truncate(np as usize);
            modes.truncate(nm as usize);
            return Ok(Layout { paths, modes });
        }
        bail!("QueryDisplayConfig: the layout keeps changing")
    }
}

pub fn apply(layout: Option<&Layout>, flags: SET_DISPLAY_CONFIG_FLAGS) -> Result<()> {
    let paths = layout.map(|l| l.paths.as_slice());
    let modes = layout.map(|l| l.modes.as_slice());
    // S3 can resume this thread before WDDM or the input desktop is ready.
    // Keep the original layout alive through that interval, including fallback.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut code = unsafe { SetDisplayConfig(paths, modes, flags) };
    while (code == ERROR_ACCESS_DENIED.0 as i32 || code == ERROR_NOT_SUPPORTED.0 as i32)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(100));
        let _desktop = Desktop::input().and_then(Desktop::bind_scoped);
        code = unsafe { SetDisplayConfig(paths, modes, flags) };
    }
    if code != 0 {
        return Err(std::io::Error::from_raw_os_error(code)).context("SetDisplayConfig");
    }
    Ok(())
}

fn apply_layout(layout: &Layout) -> Result<()> {
    let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
    apply(Some(layout), flags)
}

/// Waits up to `d` for `done` to hold for the monitors DXGI lists.
fn wait_for(d: Duration, done: impl Fn(&[Display]) -> bool) -> Option<Vec<Display>> {
    let end = Instant::now() + d;
    loop {
        let all = displays::all();
        if done(&all) {
            return Some(all);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The real monitors are dark while this lives.
pub struct Dark {
    /// The layout to put back (the real monitors, with the virtual one beside them).
    saved: Option<Layout>,
    hold: Option<vdisplay::Hold>,
}

impl Dark {
    /// Turns the real monitors' outputs off, leaving the virtual one (at `spec`) on its own.
    /// Returns it, as Windows lists it once it is the only one.
    pub fn start(spec: Spec) -> Result<(Dark, Display)> {
        // The system host: the display layout is set from the input desktop.

        let hold = vdisplay::acquire(spec)?;
        let target = hold.target;
        let virtual_screen = displays::all()
            .into_iter()
            .find(|m| m.target == target)
            .ok_or_else(|| anyhow!("虚拟屏未就绪"))?;
        if !vnt_capture::list_available_monitors()?
            .iter()
            .any(|m| m.name == virtual_screen.device)
        {
            hold.release_now()?;
            bail!("虚拟屏暂时无法采集");
        }
        let mut dark = Dark {
            saved: None,
            hold: Some(hold),
        };
        let saved = query()?;
        let mut off = saved.clone();
        let mut kept = 0;
        for p in off.paths.iter_mut() {
            if displays::target_of(p) == target {
                kept += 1;
                // The only monitor left: at the desktop's origin.
                let i = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
                if let Some(m) = off
                    .modes
                    .get_mut(i)
                    .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
                {
                    m.Anonymous.sourceMode.position = POINTL { x: 0, y: 0 };
                }
            } else {
                p.flags &= !DISPLAYCONFIG_PATH_ACTIVE;
                p.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
                p.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            }
        }
        if kept == 0 {
            bail!("虚拟显示器没有出现在显示布局里");
        }
        let real = off.paths.len() - kept;
        if real > 0 {
            if let Err(e) = apply_layout(&off) {
                // Some drivers want the active paths only.
                log(format!(
                    "displays off: {e:#}; trying with the virtual monitor's path alone"
                ));
                off.paths
                    .retain(|p| p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0);
                apply_layout(&off).map_err(|e| anyhow!("关不掉实体显示器：{e:#}"))?;
            }
            dark.saved = Some(saved);
            log(format!(
                "displays off: {real} other monitor(s), streaming the virtual monitor"
            ));
        }
        let all = wait_for(Duration::from_secs(5), |all| {
            all.iter().all(|d| d.target == target) && !all.is_empty()
        })
        .ok_or_else(|| anyhow!("实体显示器 5 秒内没有关掉"))?;
        let v = all
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("虚拟显示器不见了"))?;
        Ok((dark, v))
    }

    fn restore(&mut self) -> Result<()> {
        let Some(hold) = self.hold.take() else {
            return Ok(());
        };
        if let Some(layout) = self.saved.take() {
            if query_paths(QDC_ALL_PATHS).is_ok_and(|all| layout.targets_changed(&all)) {
                log("显示目标已变化，按当前连接的显示器恢复桌面");
                return recover_and_release(hold);
            }
            if let Err(error) = restore(&layout) {
                recover_and_release(hold).with_context(|| format!("恢复原布局失败：{error:#}"))?;
                return Err(error);
            }
        }
        hold.release_now()
    }

    pub fn close(mut self) -> Result<()> {
        self.restore()
    }
}

fn recover_and_release(hold: vdisplay::Hold) -> Result<()> {
    if let Err(error) = recover() {
        hold.defer();
        return Err(error);
    }
    hold.release_now()
}

impl Drop for Dark {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            log(format!("恢复独占布局失败：{error:#}"));
        }
    }
}

impl Layout {
    pub(super) fn remember(&self) -> Result<()> {
        let record = serde_json::to_string(&SavedLayout::capture(self)?)?;
        vdisplay::write_record(ORIGINAL_LAYOUT, Some(&record))
    }

    fn has_target(&self, target: displays::Target) -> bool {
        self.paths.iter().any(|p| displays::target_of(p) == target)
    }

    // Exclusive mode deliberately leaves the old paths inactive. Match them
    // against all available targets, and preserve any newly active output.
    fn targets_changed(&self, all: &Layout) -> bool {
        let missing = self.paths.iter().any(|saved| {
            !all.paths.iter().any(|path| {
                path.targetInfo.targetAvailable.as_bool()
                    && displays::target_of(path) == displays::target_of(saved)
            })
        });
        missing
            || all.paths.iter().any(|path| {
                path.flags & DISPLAYCONFIG_PATH_ACTIVE != 0
                    && !self.has_target(displays::target_of(path))
            })
    }

    fn needs_restore(&self, current: &Layout) -> bool {
        // A hotplug or a new adapter LUID invalidates the saved paths. Never
        // turn off a newly connected output to reproduce an old desktop.
        self.paths.len() == current.paths.len()
            && self
                .paths
                .iter()
                .all(|saved| current.has_target(displays::target_of(saved)))
            && !self.matches(current)
    }

    pub(super) fn restore_after_release(&self) -> Result<()> {
        if self.needs_restore(&query()?) {
            restore(self)?;
        }
        Ok(())
    }

    fn source(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<DISPLAYCONFIG_SOURCE_MODE> {
        let index = unsafe { path.sourceInfo.Anonymous.modeInfoIdx } as usize;
        self.modes
            .get(index)
            .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
            .map(|m| unsafe { m.Anonymous.sourceMode })
    }

    fn matches(&self, current: &Layout) -> bool {
        self.paths.len() == current.paths.len()
            && self.paths.iter().all(|saved| {
                current.paths.iter().any(|path| {
                    displays::target_of(path) == displays::target_of(saved)
                        && path.targetInfo.rotation == saved.targetInfo.rotation
                        && path.targetInfo.refreshRate == saved.targetInfo.refreshRate
                        && self.paths.iter().all(|other| {
                            current
                                .paths
                                .iter()
                                .find(|candidate| {
                                    displays::target_of(candidate) == displays::target_of(other)
                                })
                                .is_some_and(|candidate| {
                                    (source_of(saved) == source_of(other))
                                        == (source_of(path) == source_of(candidate))
                                })
                        })
                        && self
                            .source(saved)
                            .zip(current.source(path))
                            .is_some_and(|(a, b)| {
                                a.width == b.width
                                    && a.height == b.height
                                    && a.position == b.position
                            })
                })
            })
    }
}

/// Re-query the active paths. A successful SetDisplayConfig may have allowed
/// the driver to choose a different layout, or the output may still be dark.
pub fn restore(saved: &Layout) -> Result<()> {
    apply_layout(saved)?;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if query().is_ok_and(|current| saved.matches(&current)) {
            return Ok(());
        }
        ensure!(Instant::now() < end, "屏幕布局尚未恢复到原有位置和模式");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn real_output_active(all: &[Display]) -> bool {
    all.iter().any(|d| !d.virt && !d.adapter_id.is_empty())
}

pub fn recover() -> Result<()> {
    if real_output_active(&displays::all()) {
        return Ok(());
    }
    let all = query_paths(QDC_ALL_PATHS)?;
    let mut physical = false;
    for path in all
        .paths
        .iter()
        .filter(|p| p.targetInfo.targetAvailable.as_bool())
    {
        let id = unsafe { displays::adapter_of(path.targetInfo.adapterId) };
        ensure!(!id.is_empty(), "读取显示适配器身份失败");
        if !vdisplay::is_driver_of(&id) {
            physical = true;
            break;
        }
    }
    if !physical {
        return Ok(());
    }
    restore_kept()?;
    if wait_for(Duration::from_secs(3), real_output_active).is_none() {
        apply(None, SDC_APPLY | SDC_TOPOLOGY_EXTEND)?;
        wait_for(Duration::from_secs(3), real_output_active).context("实体屏尚未恢复")?;
    }
    Ok(())
}

pub fn restore_kept() -> Result<()> {
    apply(None, SDC_APPLY | SDC_USE_DATABASE_CURRENT)
        .or_else(|_| apply(None, SDC_APPLY | SDC_TOPOLOGY_EXTEND))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> Layout {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.targetInfo.id = 42;
        path.targetInfo.rotation = DISPLAYCONFIG_ROTATION_IDENTITY;
        path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        path.sourceInfo.Anonymous.modeInfoIdx = 0;
        let mut mode = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            ..Default::default()
        };
        mode.Anonymous.sourceMode.width = 1920;
        mode.Anonymous.sourceMode.height = 1080;
        mode.Anonymous.sourceMode.pixelFormat = DISPLAYCONFIG_PIXELFORMAT_32BPP;
        Layout {
            paths: vec![path],
            modes: vec![mode],
        }
    }

    #[test]
    fn exclusive_restore_distinguishes_inactive_paths_from_hotplug() {
        let saved = layout();
        let mut all = layout();
        all.paths[0].targetInfo.targetAvailable = true.into();
        assert!(!saved.targets_changed(&all));
        let mut other = all.paths[0];
        other.targetInfo.adapterId.LowPart += 1;
        all.paths.push(other);
        assert!(!saved.targets_changed(&all));
        all.paths[1].flags = DISPLAYCONFIG_PATH_ACTIVE;
        assert!(saved.targets_changed(&all));
        all.paths.remove(1);
        all.paths[0].flags = DISPLAYCONFIG_PATH_ACTIVE;
        all.paths[0].targetInfo.targetAvailable = false.into();
        assert!(saved.targets_changed(&all));
        all.paths.clear();
        assert!(saved.targets_changed(&all));
    }

    #[test]
    fn restore_checks_output_identity_and_desktop_geometry() {
        let saved = layout();
        assert!(saved.matches(&layout()));
        assert!(!saved.needs_restore(&layout()));
        let mut moved = layout();
        moved.modes[0].Anonymous.sourceMode.position = POINTL { x: 1920, y: 0 };
        assert!(!saved.matches(&moved));
        assert!(saved.needs_restore(&moved));
        let mut swapped = layout();
        swapped.paths[0].targetInfo.id = 7;
        assert!(!saved.matches(&swapped));
        assert!(!saved.needs_restore(&swapped));
        let mut extended = layout();
        extended.paths.push(swapped.paths[0]);
        assert!(!saved.needs_restore(&extended));
        assert!(!extended.needs_restore(&saved));
        let mut inactive = layout();
        inactive.paths[0].sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
        assert!(!saved.matches(&inactive));
    }

    #[test]
    fn durable_layout_restores_temporary_modes_after_source_reassignment() {
        let mut original = layout();
        original.modes[0].Anonymous.sourceMode.width = 1024;
        original.modes[0].Anonymous.sourceMode.height = 768;
        original.modes[0].Anonymous.sourceMode.position = POINTL { x: -1024, y: 0 };
        let mut second = original.paths[0];
        second.targetInfo.id += 1;
        second.targetInfo.rotation = DISPLAYCONFIG_ROTATION_ROTATE90;
        second.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: 60_000,
            Denominator: 1001,
        };
        second.sourceInfo.id = 1;
        second.sourceInfo.Anonymous.modeInfoIdx = 1;
        let mut mode = original.modes[0];
        mode.id = 1;
        mode.Anonymous.sourceMode.width = 1600;
        mode.Anonymous.sourceMode.height = 900;
        mode.Anonymous.sourceMode.position = POINTL { x: 0, y: 0 };
        original.paths.push(second);
        original.modes.push(mode);
        let record = serde_json::to_string(&SavedLayout::capture(&original).unwrap()).unwrap();
        let saved: SavedLayout = serde_json::from_str(&record).unwrap();
        let mut current = original.clone();
        for path in &mut current.paths {
            path.sourceInfo.id += 7;
        }
        current.paths.reverse();
        current.modes.clear();
        let restored = saved.rebuild(current).unwrap().unwrap();
        assert!(original.matches(&restored));
        for path in &restored.paths {
            let before = original
                .paths
                .iter()
                .find(|before| displays::target_of(before) == displays::target_of(path))
                .unwrap();
            assert_eq!(source_of(before), source_of(path));
            assert_eq!(
                unsafe { path.targetInfo.Anonymous.modeInfoIdx },
                DISPLAYCONFIG_PATH_MODE_IDX_INVALID
            );
        }
    }

    #[test]
    fn durable_layout_preserves_shared_sources_for_mirrored_outputs() {
        let mut original = layout();
        let mut other = original.paths[0];
        other.targetInfo.id += 1;
        original.paths.push(other);
        let saved = SavedLayout::capture(&original).unwrap();
        let mut current = original.clone();
        current.paths[1].sourceInfo.id += 1;
        current.paths[1].sourceInfo.Anonymous.modeInfoIdx = 1;
        let mut second = current.modes[0];
        second.id = current.paths[1].sourceInfo.id;
        current.modes.push(second);
        assert!(!original.matches(&current));
        let restored = saved.rebuild(current).unwrap().unwrap();
        assert_eq!(restored.modes.len(), 1);
        assert_eq!(source_of(&restored.paths[0]), source_of(&restored.paths[1]));
        assert!(original.matches(&restored));
    }

    #[test]
    fn durable_layout_never_replaces_a_changed_output_set() {
        let original = layout();
        let saved = SavedLayout::capture(&original).unwrap();
        let mut changed = original.clone();
        changed.paths[0].targetInfo.adapterId.LowPart += 1;
        assert!(saved.rebuild(changed).unwrap().is_none());
        let mut changed = original.clone();
        changed.paths[0].targetInfo.id += 1;
        assert!(saved.rebuild(changed).unwrap().is_none());
        let mut changed = original.clone();
        changed.paths.clear();
        assert!(saved.rebuild(changed).unwrap().is_none());
        let mut changed = original.clone();
        changed.paths.push(changed.paths[0]);
        changed.paths[1].targetInfo.id += 1;
        assert!(saved.rebuild(changed).unwrap().is_none());
        let mut changed = original;
        changed.paths[0].sourceInfo.adapterId.LowPart += 1;
        assert!(saved.rebuild(changed).unwrap().is_none());
    }

    #[test]
    fn durable_layout_rejects_unknown_or_inconsistent_records() {
        let original = layout();
        let mut saved = SavedLayout::capture(&original).unwrap();
        saved.version = 2;
        assert!(saved.rebuild(original.clone()).is_err());
        saved.version = 1;
        saved.outputs[0].width = 0;
        assert!(saved.rebuild(original.clone()).is_err());
        saved.outputs[0].width = 1920;
        saved.outputs[0].refresh[1] = 0;
        assert!(saved.rebuild(original.clone()).is_err());
        saved.outputs[0].refresh[1] = 1;
        saved.outputs[0].pixel_format = 0;
        assert!(saved.rebuild(original.clone()).is_err());
        saved.outputs[0].pixel_format = DISPLAYCONFIG_PIXELFORMAT_32BPP.0;
        let mut other = original.paths[0];
        other.targetInfo.id += 1;
        let mut mirrored = original.clone();
        mirrored.paths.push(other);
        let mut saved = SavedLayout::capture(&mirrored).unwrap();
        saved.outputs[1].position[0] += 1;
        assert!(saved.rebuild(mirrored).is_err());
    }
}

//! Per-source Windows scaling. Windows remembers the scale after unplugging a
//! monitor, so the agent must restore it before releasing the virtual adapter.
use super::{display_off, displays, vdisplay};
use anyhow::{ensure, Context, Result};
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::*;

const PREVIOUS: &str = "VddScaleBefore";
// The steps from 100% through 200% are 100, 125, 150, 175, 200.
const DOUBLE: i32 = 4;

// These two DisplayConfig packets are private to Windows. Probe the GET
// packet and its bounds first. Each offset is relative to the recommended
// scale, which can change when the resolution changes.
#[repr(C)]
#[derive(Default)]
struct Scale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min: i32,
    current: i32,
    max: i32,
}

#[repr(C)]
struct SetScale {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    relative: i32,
}

fn source(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    target: displays::Target,
) -> Result<DISPLAYCONFIG_PATH_SOURCE_INFO> {
    let path = paths
        .iter()
        .find(|p| displays::target_of(p) == target)
        .context("虚拟屏已离开当前显示布局")?;
    let src = path.sourceInfo;
    ensure!(path.targetInfo.targetAvailable.as_bool(), "虚拟屏已断开");
    ensure!(
        paths
            .iter()
            .filter(|p| p.sourceInfo.adapterId == src.adapterId && p.sourceInfo.id == src.id)
            .count()
            == 1,
        "镜像屏共享同一显示源，无法独立调整 DPI"
    );
    Ok(src)
}

impl Scale {
    fn read(display: &displays::Display) -> Result<Self> {
        let layout = display_off::query()?;
        let src = source(&layout.paths, display.target)?;
        ensure!(
            display.virt
                && vdisplay::is_driver_of(&display.adapter_id)
                && unsafe { displays::adapter_of(src.adapterId) } == display.adapter_id,
            "虚拟屏适配器已变化"
        );
        let mut scale = Self {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-3),
                size: std::mem::size_of::<Self>() as u32,
                adapterId: src.adapterId,
                id: src.id,
            },
            ..Self::default()
        };
        let status = unsafe { DisplayConfigGetDeviceInfo(&mut scale.header) };
        ensure!(status == 0, "Windows 无法读取虚拟屏 DPI，错误码 {status}");
        ensure!(
            (-11..=0).contains(&scale.min)
                && (0..=11).contains(&scale.max)
                && (scale.min..=scale.max).contains(&scale.current),
            "虚拟屏使用了不支持的自定义 DPI"
        );
        Ok(scale)
    }

    fn index(&self) -> i32 {
        self.current - self.min
    }

    fn relative(&self, index: i32) -> Result<i32> {
        ensure!(
            (0..=self.max - self.min).contains(&index),
            "当前虚拟屏分辨率不支持请求的 DPI 缩放"
        );
        Ok(self.min + index)
    }

    fn set(&self, display: &displays::Display, index: i32) -> Result<()> {
        if self.index() == index {
            return Ok(());
        }
        let packet = SetScale {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-4),
                size: std::mem::size_of::<SetScale>() as u32,
                ..self.header
            },
            relative: self.relative(index)?,
        };
        let status = unsafe { DisplayConfigSetDeviceInfo(&packet.header) };
        ensure!(status == 0, "Windows 无法设置虚拟屏 DPI，错误码 {status}");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Self::read(display)?.index() != index {
            ensure!(Instant::now() < deadline, "Windows 未应用虚拟屏 DPI 缩放");
            std::thread::sleep(Duration::from_millis(80));
        }
        Ok(())
    }
}

pub(super) fn configure(display: &displays::Display, high: bool) -> Result<bool> {
    // A hot unplug can make the previous scale inaccessible until reattachment.
    restore(&display.adapter_id)?;
    if !high {
        return Ok(Scale::read(display).is_ok_and(|scale| scale.index() == DOUBLE));
    }
    let scale = Scale::read(display)?;
    if scale.index() != DOUBLE {
        scale
            .relative(DOUBLE)
            .context("虚拟屏不支持 200% 缩放，请提高分辨率或关闭 HiDPI")?;
        ensure!(
            vdisplay::read_record(PREVIOUS)?.is_none(),
            "还有待恢复的虚拟屏 DPI 设置"
        );
        let saved = format!(
            "{} {} {}",
            display.adapter_id,
            display.target.1,
            scale.index()
        );
        vdisplay::write_record(PREVIOUS, Some(&saved))?;
        scale.set(display, DOUBLE)?;
    }
    Ok(true)
}

pub(super) fn restore(adapter: &str) -> Result<()> {
    let Some(record) = vdisplay::read_record(PREVIOUS)? else {
        return Ok(());
    };
    let mut fields = record.rsplitn(3, ' ');
    let index: i32 = fields.next().context("缺少虚拟屏 DPI")?.parse()?;
    let target: u32 = fields.next().context("缺少虚拟屏目标")?.parse()?;
    if fields.next().context("缺少虚拟屏设备")? != adapter {
        return Ok(());
    }
    let Some(display) = displays::all()
        .into_iter()
        .find(|m| m.adapter_id == adapter && m.target.1 == target)
    else {
        return Ok(());
    };
    Scale::read(&display)?.set(&display, index)?;
    vdisplay::write_record(PREVIOUS, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_offsets_follow_recommendation_and_check_both_limits() {
        let mut scale = Scale {
            min: -2,
            current: -1,
            max: 2,
            ..Default::default()
        };
        assert_eq!(scale.index(), 1);
        assert_eq!(scale.relative(DOUBLE).unwrap(), 2);
        assert_eq!(scale.relative(0).unwrap(), -2);
        assert!(scale.relative(-1).is_err());
        scale.max = 1;
        assert!(scale.relative(DOUBLE).is_err());
    }

    #[test]
    fn reject_cloned_or_detached_source_before_setting_dpi() {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.targetInfo.id = 1;
        path.sourceInfo.id = 3;
        assert!(source(&[path], (0, 1)).is_err());
        path.targetInfo.targetAvailable = true.into();
        assert_eq!(source(&[path], (0, 1)).unwrap().id, 3);
        let mut clone = path;
        clone.targetInfo.id = 2;
        assert!(source(&[path, clone], (0, 1)).is_err());
        clone.sourceInfo.adapterId.LowPart = 1;
        assert!(source(&[path, clone], (0, 1)).is_ok());
    }
}

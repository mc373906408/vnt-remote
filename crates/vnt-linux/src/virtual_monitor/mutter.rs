//! Mutter accepts only the current serial. Retain original connector identities and mode IDs.
use anyhow::{ensure, Context, Result};
use ashpd::{
    zbus::{Connection, Proxy},
    zvariant::OwnedValue,
};
use std::collections::HashMap;
type Props = HashMap<String, OwnedValue>;
type Identity = (String, String, String, String);
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Props);
type Monitor = (Identity, Vec<Mode>, Props);
type Logical = (i32, i32, f64, u32, bool, Vec<Identity>, Props);
type Group = (i32, i32, f64, u32, bool, Vec<(String, String, Props)>);
type Reply = (u32, Vec<Monitor>, Vec<Logical>, Props);
const BUS: &str = "org.gnome.Mutter.DisplayConfig";

fn virtual_connector((name, vendor, product, _): &Identity) -> bool {
    // Mutter 46 names both headless outputs and Portal monitors Meta-N.
    name.to_ascii_uppercase().starts_with("VIRTUAL")
        || (name.starts_with("Meta-")
            && vendor == "MetaVendor"
            && product == "Virtual remote monitor")
}

async fn proxy(connection: &Connection) -> Result<Proxy<'_>> {
    Ok(Proxy::new(connection, BUS, "/org/gnome/Mutter/DisplayConfig", BUS).await?)
}
pub(super) struct State {
    serial: u32,
    monitors: Vec<Monitor>,
    groups: Vec<Logical>,
}
fn active(mode: &&Mode) -> bool {
    mode.6
        .get("is-current")
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}
impl State {
    pub async fn read() -> Result<Self> {
        let bus = Connection::session().await?;
        let (serial, monitors, groups, _): Reply =
            proxy(&bus).await?.call("GetCurrentState", &()).await?;
        Ok(Self {
            serial,
            monitors,
            groups,
        })
    }
    fn layout(&self) -> Result<Vec<Group>> {
        let mut layout = Vec::new();
        for (x, y, scale, rotation, primary, monitors, _) in &self.groups {
            let mut configs = Vec::new();
            for id in monitors {
                let monitor = self
                    .monitors
                    .iter()
                    .find(|m| m.0 == *id)
                    .context("显示器已移除")?;
                let mode = monitor
                    .1
                    .iter()
                    .find(active)
                    .context("无法读取原始显示模式")?;
                configs.push((id.0.clone(), mode.0.clone(), Props::new()));
            }
            layout.push((*x, *y, *scale, *rotation, *primary, configs));
        }
        Ok(layout)
    }
    async fn apply(&self, layout: &[Group]) -> Result<()> {
        let bus = Connection::session().await?;
        let config = proxy(&bus).await?;
        config
            .call::<_, _, ()>(
                "ApplyMonitorsConfig",
                &(self.serial, 1u32, layout, Props::new()),
            )
            .await?;
        Ok(())
    }
}
pub(super) struct Layout {
    extended: Vec<Group>,
    original_ids: Vec<Identity>,
    virtual_id: Identity,
}
impl Layout {
    pub async fn restore(self) -> Result<()> {
        let now = State::read().await?;
        if !now.monitors.iter().any(|m| m.0 == self.virtual_id) {
            return Ok(());
        }
        ensure!(
            now.monitors.len() == self.original_ids.len() + 1
                && self
                    .original_ids
                    .iter()
                    .all(|id| now.monitors.iter().any(|m| m.0 == *id)),
            "显示器已热插拔，由 Mutter 重新选择布局"
        );
        // Keep the Portal stream attached while the original outputs come back.
        // Removing an active stream in ApplyMonitorsConfig crashes Mutter 46.2.
        now.apply(&self.extended)
            .await
            .context("恢复 GNOME 显示布局失败")
    }
}
pub(super) async fn configure(
    before: State,
    width: u32,
    height: u32,
    hz: u32,
    exclusive: bool,
    hi_dpi: bool,
) -> Result<(Option<Layout>, u32)> {
    let current = State::read().await?;
    let added: Vec<_> = current
        .monitors
        .iter()
        .filter(|m| !before.monitors.iter().any(|old| old.0 == m.0))
        .collect();
    ensure!(
        added.len() == 1 && current.monitors.len() == before.monitors.len() + 1,
        "无法唯一确定 Portal 创建的输出"
    );
    let monitor = added[0];
    let connector = &monitor.0 .0;
    ensure!(
        virtual_connector(&monitor.0),
        "新增显示器未被 Mutter 标记为虚拟输出"
    );
    let mode = monitor
        .1
        .iter()
        .find(|m| m.1 == width as i32 && m.2 == height as i32 && m.3.round() as u32 == hz)
        .or_else(|| monitor.1.iter().find(active))
        .context("Mutter 没有可用显示模式")?;
    let scale = if hi_dpi { 2.0 } else { 1.0 };
    ensure!(mode.5.contains(&scale), "Mutter 当前虚拟屏不支持所选缩放");
    let mut layout = current.layout()?;
    let mut original = before.layout()?;
    let virtual_group = layout
        .iter()
        .position(|g| g.5.iter().any(|m| &m.0 == connector))
        .context("无法定位虚拟屏")?;
    ensure!(layout[virtual_group].5.len() == 1, "当前虚拟屏处于镜像组");
    let mut attached = layout[virtual_group].clone();
    if exclusive {
        layout = vec![(
            0,
            0,
            scale,
            0,
            true,
            vec![(connector.clone(), mode.0.clone(), Props::new())],
        )];
    } else {
        let group = &mut layout[virtual_group];
        if group.5[0].1 == mode.0 && group.2 == scale {
            return Ok((None, mode.3.round() as u32));
        }
        group.5[0].1 = mode.0.clone();
        group.2 = scale;
    }
    attached.4 = original.is_empty();
    original.push(attached);
    let saved = Layout {
        extended: original,
        original_ids: before.monitors.into_iter().map(|m| m.0).collect(),
        virtual_id: monitor.0.clone(),
    };
    current
        .apply(&layout)
        .await
        .context("Mutter 拒绝临时切换显示布局")?;
    Ok((Some(saved), mode.3.round() as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_monitor_is_distinct_from_mutters_headless_output() {
        let mut id = (
            "Meta-1".into(),
            "MetaVendor".into(),
            "Virtual remote monitor".into(),
            "0x000001".into(),
        );
        assert!(virtual_connector(&id));
        id.2 = "MetaVirtualMonitor".into();
        assert!(!virtual_connector(&id));
        id.0 = "DP-1".into();
        assert!(!virtual_connector(&id));
        id.0 = "VIRTUAL-1".into();
        assert!(virtual_connector(&id));
    }
}

//! The grant or XRandR output stays owned until the host drops the display lease.
use crate::{portal, wayland, Monitor, ScreenGrabber};
use anyhow::{ensure, Context, Result};
use std::process::Command;
mod mutter;

pub struct VirtualMonitor {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    // Restore outputs before releasing the PipeWire grant.
    layout: Option<mutter::Layout>,
    grant: Option<portal::SessionGrant>,
    handoff: Option<portal::Handoff>,
    x11: Option<XOutput>,
}
impl VirtualMonitor {
    pub async fn new(
        width: u32,
        height: u32,
        hz: u32,
        exclusive: bool,
        hi_dpi: bool,
    ) -> Result<Self> {
        if !wayland() {
            ensure!(!hi_dpi, "X11 无法为虚拟屏独立设置 HiDPI，请使用桌面缩放");
            return tokio::task::spawn_blocking(move || {
                let output = XOutput::open(width, height, hz, exclusive)?;
                Ok(Self {
                    name: output.name.clone(),
                    width,
                    height,
                    hz,
                    layout: None,
                    grant: None,
                    handoff: None,
                    x11: Some(output),
                })
            })
            .await?;
        }
        let before = mutter::State::read().await.ok();
        ensure!(
            !(exclusive || hi_dpi) || before.is_some(),
            "独占模式和 HiDPI 需要 GNOME Mutter DisplayConfig"
        );
        let (grant, name) = portal::virtual_source(width, height, hz).await?;
        let mut screen = Self {
            name,
            width,
            height,
            hz: 0,
            layout: None,
            grant: Some(grant),
            handoff: None,
            x11: None,
        };
        if exclusive {
            screen.handoff = portal::Handoff::begin(screen.grant.as_ref().unwrap()).await?;
        }
        if let Some(before) = before {
            let (layout, refresh) =
                mutter::configure(before, width, height, hz, exclusive, hi_dpi).await?;
            screen.layout = layout;
            screen.hz = refresh;
        }
        let monitor = Monitor::named(&screen.name)?;
        (screen.width, screen.height) = monitor.size()?;
        Ok(screen)
    }
    pub async fn close(mut self) -> Result<()> {
        if let Some(layout) = self.layout.take() {
            if let Err(error) = layout.restore().await {
                self.handoff.take();
                self.grant.take();
                return Err(error);
            }
        }
        if let Some(handoff) = self.handoff.take() {
            return handoff
                .resume(self.grant.take().context("虚拟屏会话已结束")?)
                .await;
        }
        self.grant.take();
        if let Some(mut output) = self.x11.take() {
            tokio::task::spawn_blocking(move || output.restore()).await??;
        }
        Ok(())
    }
}
impl Drop for VirtualMonitor {
    fn drop(&mut self) {
        if self.layout.is_some() || self.handoff.is_some() {
            let layout = self.layout.take();
            let grant = self.grant.take();
            let handoff = self.handoff.take();
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    if let Some(layout) = layout {
                        if layout.restore().await.is_err() {
                            return;
                        }
                    }
                    if let (Some(handoff), Some(grant)) = (handoff, grant) {
                        let _ = handoff.resume(grant).await;
                    }
                });
            }
        }
    }
}

fn command(tool: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(tool)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .with_context(|| format!("请安装 {tool}"))?;
    ensure!(
        output.status.success(),
        "{tool} 失败，{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}
#[derive(Clone, Default)]
struct Output {
    name: String,
    position: String,
    rotation: String,
    primary: bool,
    mode: String,
    rate: String,
    modes: Vec<(String, u32)>,
}
fn outputs(query: &str) -> Vec<Output> {
    let mut list = Vec::new();
    for line in query.lines() {
        let mut words = line.split_whitespace();
        let Some(name) = words.next() else { continue };
        if !line.starts_with(char::is_whitespace) {
            if !matches!(words.next(), Some("connected" | "disconnected")) {
                continue;
            }
            let mut output = Output {
                name: name.into(),
                rotation: "normal".into(),
                ..Default::default()
            };
            for field in words.take_while(|s| !s.starts_with('(')) {
                match field {
                    "primary" => output.primary = true,
                    "left" | "right" | "inverted" | "normal" => output.rotation = field.into(),
                    _ => {
                        if let Some((_, pos)) = field.split_once('+') {
                            output.position = pos.replace('+', "x");
                        }
                    }
                }
            }
            list.push(output);
        } else if let Some(output) = list.last_mut() {
            for field in words {
                let rate = field.trim_end_matches(['*', '+']);
                let Ok(number) = rate.parse::<f32>() else {
                    continue;
                };
                if field.contains('*') {
                    output.mode = name.into();
                    output.rate = rate.into();
                }
                output.modes.push((name.to_owned(), number.round() as u32));
            }
        }
    }
    list
}
fn available(output: &Output) -> bool {
    let name = output.name.to_ascii_uppercase();
    output.mode.is_empty()
        && output.position.is_empty()
        && (name.starts_with("VIRTUAL") || name.starts_with("DUMMY"))
}
struct XOutput {
    name: String,
    created: Option<String>,
    active: bool,
    original: Vec<Output>,
}
impl XOutput {
    fn open(width: u32, height: u32, hz: u32, exclusive: bool) -> Result<Self> {
        let list = outputs(&command("xrandr", &["--query"])?);
        let output = list
            .iter()
            .find(|o| available(o))
            .context("XRandR 没有空闲的 VIRTUAL 或 DUMMY 输出")?;
        let physical: Vec<_> = list
            .iter()
            .filter(|o| !o.mode.is_empty())
            .cloned()
            .collect();
        let mut lease = Self {
            name: output.name.clone(),
            created: None,
            active: false,
            original: Vec::new(),
        };
        let mut mode = format!("{width}x{height}");
        if !output.modes.contains(&(mode.clone(), hz)) {
            let modeline = command(
                "cvt",
                &[&width.to_string(), &height.to_string(), &hz.to_string()],
            )?;
            let line = modeline
                .lines()
                .find(|line| line.starts_with("Modeline "))
                .context("无法生成 XRandR 显示模式")?;
            mode = format!("VNT-{}-{width}x{height}-{hz}", std::process::id());
            let mut args = vec!["--newmode", &mode];
            args.extend(line.split_whitespace().skip(2));
            command("xrandr", &args)?;
            lease.created = Some(mode.clone());
            command("xrandr", &["--addmode", &lease.name, &mode])?;
        }
        let rate = hz.to_string();
        let mut args = vec!["--output", &lease.name, "--mode", &mode, "--rate", &rate];
        if let Some(right) = physical.iter().max_by_key(|o| {
            let x = o
                .position
                .split('x')
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            x + o
                .mode
                .split('x')
                .next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0)
        }) {
            args.extend(["--right-of", &right.name]);
        }
        lease.active = true;
        command("xrandr", &args)?;
        let monitor = Monitor::named(&lease.name).context("XRandR 虚拟屏创建后未出现")?;
        let (w, h) = monitor.size()?;
        ensure!((w, h) == (width, height), "XRandR 未应用请求的尺寸");
        if exclusive && !physical.is_empty() {
            let mut capture = ScreenGrabber::new(&monitor)?;
            capture
                .read(&mut vec![0; (width * height * 4) as usize])
                .context("虚拟屏出图失败")?;
            lease.original = physical;
            let mut args = vec!["--output", &lease.name, "--primary", "--pos", "0x0"];
            for old in &lease.original {
                args.extend(["--output", &old.name, "--off"]);
            }
            command("xrandr", &args).context("XRandR 无法独占显示")?;
        }
        Ok(lease)
    }
    fn restore(&mut self) -> Result<()> {
        if self.active {
            let connected = outputs(&command("xrandr", &["--query"])?);
            let mut args = vec!["--output", &self.name, "--off"];
            for old in &self.original {
                if !connected
                    .iter()
                    .any(|o| o.name == old.name && !o.modes.is_empty())
                {
                    continue;
                }
                args.extend([
                    "--output",
                    &old.name,
                    "--mode",
                    &old.mode,
                    "--rate",
                    &old.rate,
                    "--rotate",
                    &old.rotation,
                    "--pos",
                    &old.position,
                ]);
                if old.primary {
                    args.push("--primary");
                }
            }
            command("xrandr", &args).context("还原 X11 布局失败")?;
            self.active = false;
        }
        if let Some(mode) = self.created.take() {
            let _ = command("xrandr", &["--delmode", &self.name, &mode]);
            command("xrandr", &["--rmmode", &mode])?;
        }
        Ok(())
    }
}
impl Drop for XOutput {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_rotation_and_rejects_an_occupied_virtual_connector() {
        let list=outputs("DP-1 connected primary 1080x1920+0+0 left (normal left)\n   1920x1080 60.00*+ 59.94\nVIRTUAL1 connected 1280x720+1080+0 (normal)\n   1280x720 59.94*\nVIRTUAL2 disconnected (normal)\n");
        assert_eq!(
            (&*list[0].position, &*list[0].rotation, &*list[0].rate),
            ("0x0", "left", "60.00")
        );
        assert_eq!(list.iter().find(|o| available(o)).unwrap().name, "VIRTUAL2");
    }
}

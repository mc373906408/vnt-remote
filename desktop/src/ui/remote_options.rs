use super::{Bitmap, Desktop, Ui};
use cpui::{Key, KeyCode, Shortcut};
use vnt_client::keymap::{Config, Rule};

#[derive(Default)]
pub(super) struct Editor {
    recording: Option<(usize, bool)>,
}
fn shortcut(s: Shortcut) -> Option<String> {
    let mut parts = Vec::new();
    for (held, name) in [
        (s.mods.ctrl, "Ctrl"),
        (s.mods.alt, "Alt"),
        (s.mods.shift, "Shift"),
        (s.mods.cmd, "Win"),
    ] {
        if held {
            parts.push(name.to_owned());
        }
    }
    let key = match s.key {
        KeyCode::Char(ch) => match ch {
            ' ' => "Space".into(),
            '-' => "Minus".into(),
            '=' => "Equal".into(),
            ',' => "Comma".into(),
            '.' => "Period".into(),
            '/' => "Slash".into(),
            ';' => "Semicolon".into(),
            '[' => "BracketLeft".into(),
            ']' => "BracketRight".into(),
            c => c.to_ascii_uppercase().to_string(),
        },
        KeyCode::Named(k @ (Key::Left | Key::Up | Key::Right | Key::Down)) => format!("Arrow{k:?}"),
        KeyCode::Named(k) => format!("{k:?}"),
    };
    parts.push(vnt_client::keymap::name(vnt_client::keymap::code(&key)?));
    Some(parts.join("+"))
}
impl Editor {
    pub(super) fn draw(&mut self, ui: &mut Ui<'_>, map: &mut Config) {
        ui.row().items_center().gap(10).children(|ui| {
            ui.text("预设");
            ui.select(
                &mut map.preset,
                &[
                    (String::new(), "原始键位"),
                    ("auto".into(), "跨系统自动"),
                    ("macToPc".into(), "Mac → Windows / Linux"),
                    ("pcToMac".into(), "Windows / Linux → Mac"),
                ],
            )
            .w(210);
            if ui
                .button("添加规则")
                .disabled(map.rules.len() >= 128)
                .clicked()
            {
                map.rules.push(Rule {
                    from: String::new(),
                    to: String::new(),
                    enabled: true,
                })
            }
            if ui.button("恢复默认").ghost().clicked() {
                *map = Config::default();
                self.recording = None;
            }
        });
        if !map.rules.is_empty() {
            ui.text("点录制后按组合键，也可输入键名，例如 RightCtrl+Space。")
                .muted();
        }
        let mut remove = None;
        for (index, rule) in map.rules.iter_mut().enumerate() {
            ui.key(index, |ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.checkbox(&mut rule.enabled, "启用");
                    for (target, field) in [(false, &mut rule.from), (true, &mut rule.to)] {
                        let id = (index, target);
                        if target {
                            ui.text("→");
                        }
                        let recording = self.recording == Some(id);
                        if recording {
                            if let Some(value) =
                                ui.input().shortcuts.iter().copied().find_map(shortcut)
                            {
                                *field = value;
                                self.recording = None;
                            }
                        }
                        ui.text_input(field)
                            .placeholder(if target { "Esc" } else { "CapsLock" })
                            .w(162);
                        if ui.button(if recording { "取消" } else { "录制" }).clicked() {
                            self.recording = (!recording).then_some(id);
                        }
                    }
                    if ui.button("删除").ghost().clicked() {
                        remove = Some(index);
                    }
                })
            });
        }
        if let Some(i) = remove {
            map.rules.remove(i);
            self.recording = None;
        }
    }
}
fn qr_bitmap(link: &str) -> Option<Bitmap> {
    let qr = qrcodegen::QrCode::encode_text(link, qrcodegen::QrCodeEcc::Medium).ok()?;
    let scale = (232 / (qr.size() + 8)).max(1);
    let length = (qr.size() + 8) * scale;
    let mut rgba = Vec::with_capacity((length * length * 4) as usize);
    for y in 0..length {
        for x in 0..length {
            let color = if qr.get_module(x / scale - 4, y / scale - 4) {
                0
            } else {
                255
            };
            rgba.extend_from_slice(&[color, color, color, 255]);
        }
    }
    Bitmap::from_rgba(length as u32, length as u32, rgba)
}
impl Desktop {
    pub(super) fn keymap_settings(&mut self, ui: &mut Ui<'_>) {
        ui.card().gap(10).children(|ui| {
            ui.heading("全局键盘映射");
            self.global_editor.draw(ui, &mut self.global_keymap);
            if ui.button("保存全局映射").primary().clicked() {
                if let Err(reason) = self.global_keymap.compile("", "") {
                    self.message = reason;
                    return;
                }
                let mut next = self.prefs.clone();
                next.keymap = self.global_keymap.clone();
                if self.save(next) {
                    self.apply_maps();
                }
            }
        });
    }
    pub(super) fn apply_maps(&mut self) {
        for (label, connection) in self.app.state.client.lock().unwrap().iter() {
            let Some(handle) = &connection.handle else {
                continue;
            };
            let Some(id) = self.active_devices.get(label) else {
                continue;
            };
            let config = self
                .prefs
                .devices
                .iter()
                .find(|d| &d.id == id)
                .and_then(|d| d.keymap.as_ref())
                .unwrap_or(&self.prefs.keymap);
            if let Err(e) = handle.set_keymap(config.clone()) {
                self.message = e;
            }
        }
    }
    pub(super) fn device_options(&mut self, ui: &mut Ui<'_>) {
        ui.card().gap(10).children(|ui| {
            ui.heading("键盘映射");
            let mut custom = self.device.keymap.is_some();
            if ui.checkbox(&mut custom, "此设备使用独立映射").changed() {
                self.device.keymap = custom.then(|| self.prefs.keymap.clone());
                self.device_editor = Editor::default();
            }
            if let Some(map) = &mut self.device.keymap {
                self.device_editor.draw(ui, map);
            } else {
                ui.text("跟随全局设置").muted();
            }
            ui.separator();
            ui.heading("虚拟屏");
            let mut custom = self.device.virtual_display.is_some();
            if ui.checkbox(&mut custom, "自定义连接时的显示模式").changed() {
                self.device.virtual_display = custom.then(|| vnt_proto::pb::VirtualDisplay {
                    mode: "auto".into(),
                    width: 1920,
                    height: 1080,
                    hz: 60,
                    hi_dpi: false,
                });
            }
            if let Some(spec) = &mut self.device.virtual_display {
                ui.row().gap(10).items_center().children(|ui| {
                    ui.select(
                        &mut spec.mode,
                        &[
                            ("auto".into(), "无头自动创建"),
                            ("extend".into(), "扩展"),
                            ("exclusive".into(), "独占"),
                            ("off".into(), "关闭"),
                        ],
                    )
                    .w(150);
                    ui.number_input(&mut spec.width, 240..=8192).w(94);
                    ui.text("×");
                    ui.number_input(&mut spec.height, 240..=8192).w(94);
                    ui.select(
                        &mut spec.hz,
                        &[
                            (60, "60 Hz"),
                            (90, "90 Hz"),
                            (120, "120 Hz"),
                            (144, "144 Hz"),
                        ],
                    )
                    .w(102);
                    ui.checkbox(&mut spec.hi_dpi, "HiDPI");
                    if ui.button("旋转").clicked() {
                        std::mem::swap(&mut spec.width, &mut spec.height);
                    }
                });
            }
            if ui.button("保存设备设置").disabled(self.pending).clicked() {
                self.save_device();
            }
        });
    }
    pub(super) fn browser_options(&mut self, ui: &mut Ui<'_>) {
        ui.card().gap(10).children(|ui| {
            ui.heading("网页访问");
            let mut save = false;
            let access = &mut self.cfg.web;
            ui.row().items_center().gap(12).children(|ui| {
                if ui.checkbox(&mut access.enabled, "启用网页访问").changed() {
                    if access.enabled && access.key.is_empty() {
                        if let Err(e) = access.rotate() {
                            self.message = e.to_string();
                        }
                    }
                    if !access.enabled {
                        access.invite.clear();
                    }
                }
                ui.text_input(&mut access.url)
                    .placeholder("https://远控服务域名")
                    .w(300);
                if ui.button("保存").disabled(self.pending).clicked() {
                    save = true;
                }
            });
            if access.enabled {
                ui.row().items_center().gap(12).children(|ui| {
                    ui.text(format!("设备码  {}", access.code()));
                    if ui.button("复制").clicked() {
                        ui.copy_text(access.code());
                    }
                    if ui.button("重置设备码").disabled(self.pending).clicked() {
                        match access.rotate() {
                            Ok(()) => save = true,
                            Err(e) => self.message = e.to_string(),
                        }
                    }
                    if ui.button("解绑").disabled(self.pending).clicked() {
                        *access = Default::default();
                        save = true;
                    }
                    if ui.button("断开网页连接").disabled(self.pending).clicked() {
                        access.disconnect = access.disconnect.wrapping_add(1);
                        save = true;
                    }
                });
                if !self.cfg.password_configured {
                    ui.text("使用设备码连接需要设置访问密码。").muted();
                }
                ui.row().items_center().gap(12).children(|ui| {
                    let issued = access.link().is_some();
                    ui.checkbox(&mut access.view_only, "邀请仅观看")
                        .disabled(issued);
                    if ui
                        .button("生成 10 分钟邀请")
                        .disabled(self.pending)
                        .clicked()
                    {
                        match access.create_invite() {
                            Ok(()) => save = true,
                            Err(e) => self.message = e.to_string(),
                        }
                    }
                    if let Some(link) = access.link() {
                        if ui.button("复制链接").clicked() {
                            ui.copy_text(&link);
                        }
                        if ui.button("撤销").disabled(self.pending).clicked() {
                            access.invite.clear();
                            save = true;
                        }
                    }
                });
                if let Some(link) = access.link() {
                    if self.qr.as_ref().is_none_or(|(key, _)| key != &link) {
                        self.qr = qr_bitmap(&link).map(|image| (link, image));
                    }
                    if let Some((_, image)) = &self.qr {
                        ui.image(image);
                    }
                } else {
                    self.qr = None;
                }
            }
            if save {
                self.save_host(false);
            }
        });
    }
}

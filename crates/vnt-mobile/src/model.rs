//! Application state shared by native adapters and the Dioxus UI. This module
//! has no platform, network or runtime dependency and also builds for WASM.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A display mode follows the controller's pixels independently of the video bitrate and size.
pub fn controller_size([width, height]: [u32; 2]) -> [u32; 2] {
    let pixels = [width, height].map(|n| n.saturating_add(1) & !1);
    if pixels.iter().all(|n| (240..=8192).contains(n)) && pixels[0] * pixels[1] <= 33_177_600 {
        pixels
    } else {
        [1920, 1080]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Idle,
    Probing,
    Connecting,
    Connected,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputTarget {
    pub stream_id: u32,
    pub generation: u32,
    pub revision: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppState {
    #[serde(default)]
    pub active_keymap_scope: String,
    pub epoch: u64,
    pub phase: Phase,
    pub foreground: bool,
    pub control_online: bool,
    pub switching: bool,
    pub status: String,
    pub error: String,
    pub info: Option<Value>,
    pub screens: Vec<Value>,
    pub active_stream: u32,
    pub revision: u64,
    pub stats: Value,
    pub render_stats: Value,
    pub decoder: String,
    pub networks: Vec<Value>,
    pub clipboard_text: Option<String>,
    #[serde(default)]
    received_screens: bool,
    #[serde(default)]
    received_control: bool,
}
impl Default for AppState {
    fn default() -> Self {
        Self {
            active_keymap_scope: String::new(),
            epoch: 0,
            phase: Phase::Idle,
            foreground: false,
            control_online: false,
            switching: false,
            status: "准备连接".into(),
            error: String::new(),
            info: None,
            screens: vec![],
            active_stream: 0,
            revision: 0,
            stats: json!({}),
            render_stats: json!({}),
            decoder: String::new(),
            networks: vec![],
            clipboard_text: None,
            received_screens: false,
            received_control: false,
        }
    }
}
impl AppState {
    pub fn begin_probe(&mut self) {
        let epoch = self.epoch;
        let foreground = self.foreground;
        let networks = std::mem::take(&mut self.networks);
        *self = Self {
            epoch,
            foreground,
            networks,
            phase: Phase::Probing,
            status: "正在检测解码能力…".into(),
            ..Self::default()
        };
    }
    pub fn screen(&self) -> Option<&Value> {
        self.screens
            .iter()
            .find(|s| s["streamId"].as_u64() == Some(self.active_stream as u64))
    }
    pub fn view_only(&self) -> bool {
        self.info
            .as_ref()
            .and_then(|v| v["viewOnly"].as_bool())
            .unwrap_or(true)
    }
    pub fn can_input(&self) -> bool {
        self.phase == Phase::Connected
            && self.foreground
            && self.control_online
            && !self.switching
            && !self.view_only()
    }
    pub fn input_target(&self) -> Option<InputTarget> {
        if !self.can_input() {
            return None;
        }
        let screen = self.screen()?;
        if screen["available"].as_bool() != Some(true) {
            return None;
        }
        Some(InputTarget {
            stream_id: self.active_stream,
            generation: u32::try_from(screen["generation"].as_u64()?).ok()?,
            revision: self.revision,
        })
    }
    pub fn command(&self, op: &str) -> Value {
        json!({"op": op, "epoch": self.epoch})
    }
    fn matches_screen(&self, value: &Value) -> bool {
        self.screen().is_some_and(|s| {
            value["streamId"] == s["streamId"] && value["generation"] == s["generation"]
        })
    }
    fn connection_status(&mut self) {
        self.status = if !self.control_online {
            "连接恢复中…"
        } else if self.view_only() {
            "仅观看"
        } else {
            "已连接"
        }
        .into();
    }
    /// Returns false for a stale event. Early media state is authoritative over
    /// the handshake snapshot, including control loss before connected.
    pub fn apply_event(&mut self, event: &str, payload: &str) -> Result<bool, String> {
        let value: Value = serde_json::from_str(payload).map_err(|e| e.to_string())?;
        if event == "client://networks" {
            self.networks = value.as_array().ok_or("网络列表格式无效")?.clone();
            return Ok(true);
        }
        if event == "client://closed" && self.phase == Phase::Probing {
            return Ok(false);
        }
        if !value.is_object() {
            return Err("会话事件格式无效".into());
        }
        let epoch = value["epoch"].as_u64();
        if event == "client://connecting" {
            let epoch = epoch.ok_or("会话缺少代次")?;
            if epoch < self.epoch {
                return Ok(false);
            }
            self.begin_probe();
            self.epoch = epoch;
            self.phase = Phase::Connecting;
            self.active_keymap_scope = value["keymapScope"]
                .as_str()
                .unwrap_or("default")
                .to_string();
            self.status = "正在连接…".into();
            return Ok(true);
        }
        if let Some(epoch) = epoch {
            if epoch != self.epoch {
                if matches!(self.phase, Phase::Probing | Phase::Connecting)
                    && epoch > self.epoch
                    && matches!(event, "client://closed" | "client://error")
                {
                    self.epoch = epoch;
                } else {
                    return Ok(false);
                }
            }
        }
        match event {
            "client://connected" => {
                if !self.received_screens {
                    self.screens = value["screens"].as_array().ok_or("连接缺少屏幕")?.clone();
                    self.active_stream = self
                        .screens
                        .iter()
                        .find(|s| s["available"].as_bool() == Some(true))
                        .and_then(|s| s["streamId"].as_u64())
                        .unwrap_or(0) as u32;
                }
                if !self.received_control {
                    self.control_online = true;
                }
                self.info = Some(value);
                self.phase = Phase::Connected;
                self.connection_status();
            }
            "client://closed" => {
                self.active_keymap_scope.clear();
                self.phase = Phase::Closed;
                self.info = None;
                self.screens.clear();
                self.active_stream = 0;
                self.revision = 0;
                self.control_online = false;
                self.switching = false;
                self.clipboard_text = None;
                self.status = value["reason"].as_str().unwrap_or("连接已结束").into();
            }
            "client://error" => {
                self.switching = false;
                self.error = value["reason"].as_str().unwrap_or("操作失败").into();
                if self.info.is_none() && matches!(self.phase, Phase::Connecting | Phase::Probing) {
                    self.phase = Phase::Closed;
                }
            }
            "client://stats" if self.matches_screen(&value) => self.stats = value,
            "client://renderStats" => self.render_stats = value,
            "client://decoder" => self.decoder = value["name"].as_str().unwrap_or("").into(),
            "client://clipboard" => self.clipboard_text = value["text"].as_str().map(str::to_owned),
            "client://paste" if value["success"].as_bool() == Some(false) => {
                self.error = value["reason"].as_str().unwrap_or("远端粘贴失败").into()
            }
            "client://fallback" => self.status = "正在切换硬件解码器…".into(),
            "client://media" => match value["type"].as_str().unwrap_or("") {
                "screensState" => {
                    self.screens = value["screens"]
                        .as_array()
                        .ok_or("屏幕列表格式无效")?
                        .clone();
                    self.active_stream = value["activeStreamId"].as_u64().unwrap_or(0) as u32;
                    self.revision = value["revision"].as_u64().unwrap_or(0);
                    self.received_screens = true;
                    self.switching = false;
                    if let Some(error) = value["displayError"].as_str().filter(|s| !s.is_empty()) {
                        self.error = error.into();
                    }
                    if !self.matches_screen(&self.stats) {
                        self.stats = json!({});
                    }
                }
                "streamInfo" => {
                    if let Some(screen) = self
                        .screens
                        .iter_mut()
                        .find(|s| s["streamId"] == value["streamId"])
                    {
                        if value["generation"].as_u64() >= screen["generation"].as_u64() {
                            for key in [
                                "generation",
                                "width",
                                "height",
                                "codec",
                                "fps",
                                "hardware",
                                "videoFormat",
                                "videoFormatReason",
                            ] {
                                if let Some(field) = value.get(key) {
                                    screen[key] = field.clone();
                                }
                            }
                        }
                    }
                    if !self.matches_screen(&self.stats) {
                        self.stats = json!({});
                    }
                }
                "transportState" if value["kind"].as_u64() == Some(0) => {
                    self.received_control = true;
                    self.control_online = value["available"].as_bool().unwrap_or(false);
                    self.connection_status();
                }
                _ => {}
            },
            _ => {}
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_pixels_preserve_orientation_and_use_a_safe_fallback() {
        assert_eq!(controller_size([1179, 2556]), [1180, 2556]);
        assert_eq!(controller_size([5120, 1440]), [5120, 1440]);
        for size in [[0, 0], [120, 1920], [8192, 8192], [u32::MAX, 1080]] {
            assert_eq!(controller_size(size), [1920, 1080]);
        }
    }

    fn apply(s: &mut AppState, event: &str, value: Value) -> bool {
        s.apply_event(event, &value.to_string()).unwrap()
    }
    fn screens(epoch: u64) -> Value {
        json!({"epoch":epoch,"type":"screensState","activeStreamId":7,"revision":9,"screens":[{"streamId":7,"generation":3,"available":true}]})
    }
    #[test]
    fn early_media_and_control_loss_survive_handshake() {
        let mut s = AppState {
            foreground: true,
            ..Default::default()
        };
        apply(&mut s, "client://connecting", json!({"epoch":2}));
        apply(&mut s, "client://media", screens(2));
        apply(
            &mut s,
            "client://media",
            json!({"epoch":2,"type":"transportState","kind":0,"available":false}),
        );
        apply(
            &mut s,
            "client://connected",
            json!({"epoch":2,"viewOnly":false,"screens":[{"streamId":1,"generation":1,"available":true}]}),
        );
        assert_eq!(s.active_stream, 7);
        assert!(!s.can_input());
        apply(
            &mut s,
            "client://media",
            json!({"epoch":2,"type":"transportState","kind":0,"available":true}),
        );
        assert_eq!(
            s.input_target(),
            Some(InputTarget {
                stream_id: 7,
                generation: 3,
                revision: 9
            })
        );
        s.foreground = false;
        assert!(s.input_target().is_none());
    }
    #[test]
    fn fallback_rejects_queued_old_session_and_clears_input_route() {
        let mut s = AppState::default();
        apply(&mut s, "client://connecting", json!({"epoch":2}));
        apply(&mut s, "client://media", screens(2));
        apply(&mut s, "client://connecting", json!({"epoch":4}));
        assert!(s.screens.is_empty());
        assert_eq!(s.revision, 0);
        assert!(!apply(&mut s, "client://closed", json!({"epoch":2})));
        assert!(!apply(&mut s, "client://connecting", json!({"epoch":2})));
        assert_eq!(s.phase, Phase::Connecting);
    }
    #[test]
    fn disconnect_during_probe_does_not_end_new_attempt() {
        let mut s = AppState::default();
        s.begin_probe();
        assert!(!apply(&mut s, "client://closed", json!({"epoch":0})));
        apply(
            &mut s,
            "client://error",
            json!({"epoch":1,"reason":"解码器不可用"}),
        );
        assert_eq!(s.phase, Phase::Closed);
        assert_eq!(s.error, "解码器不可用");
    }
    #[test]
    fn snapshot_restores_early_media_authority_before_handshake() {
        let mut state = AppState::default();
        apply(&mut state, "client://connecting", json!({"epoch":2}));
        apply(&mut state, "client://media", screens(2));
        let mut restored: AppState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        apply(
            &mut restored,
            "client://connected",
            json!({"epoch":2,"viewOnly":false,"screens":[]}),
        );
        assert_eq!(restored.active_stream, 7);
        assert_eq!(restored.revision, 9);
    }
}

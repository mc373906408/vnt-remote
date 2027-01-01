//! Portable workspace policy. Platforms persist the resulting JSON through
//! their secure store; passwords never go into the native session snapshot.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Workspace {
    pub connections: Vec<Value>,
    pub profiles: Vec<Value>,
    pub settings: Map<String, Value>,
    pub keymaps: BTreeMap<String, vnt_keymap::Config>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Action {
    SaveDevice {
        device: Value,
    },
    DeleteDevice {
        id: String,
    },
    SaveProfile {
        profile: Value,
    },
    DeleteProfile {
        id: String,
    },
    SaveSettings {
        settings: Map<String, Value>,
    },
    SaveKeymap {
        scope: String,
        options: Option<vnt_keymap::Config>,
    },
}

pub fn device_scope(device: &Value) -> String {
    if let Some(id) = device["id"].as_str().filter(|id| !id.is_empty()) {
        format!("device/{id}")
    } else {
        format!(
            "device/{}/{}/{}/{}",
            device["host"].as_str().unwrap_or(""),
            device["port"].as_u64().unwrap_or(29875),
            device["serverConfigId"].as_str().unwrap_or(""),
            device["serverNodeId"].as_str().unwrap_or("")
        )
    }
}
fn clean_quality(value: &mut Map<String, Value>) {
    value.remove("transport");
    value.remove("fec");
    value.remove("hardwareDecode");
}
fn validate_quality(value: &Map<String, Value>) -> Result<(), String> {
    for (key, allowed) in [
        ("codec", &["auto", "h264", "hevc", "av1"][..]),
        ("encoderMode", &["auto", "hardware", "software"][..]),
        ("resolutionMode", &["none", "scale", "change"][..]),
    ] {
        if let Some(v) = value.get(key) {
            if !v.as_str().is_some_and(|v| allowed.contains(&v)) {
                return Err(format!("无效的 {key} 设置"));
            }
        }
    }
    for (key, min, max) in [
        ("fps", 1, 240),
        ("bitrate", 128, 200000),
        ("width", 1, 16384),
        ("height", 1, 16384),
    ] {
        if let Some(v) = value.get(key) {
            if !v.as_u64().is_some_and(|v| (min..=max).contains(&v)) {
                return Err(format!("{key} 须在 {min}–{max} 之间"));
            }
        }
    }
    if value
        .get("colorDepth")
        .is_some_and(|v| !v.as_u64().is_some_and(|v| [15, 16, 24, 32].contains(&v)))
    {
        return Err("颜色深度须为 15、16、24 或 32 位".into());
    }
    for key in ["audio", "clipboard", "showWallpaper", "dragFullWindows"] {
        if value.get(key).is_some_and(|v| !v.is_boolean()) {
            return Err(format!("{key} 必须是开关值"));
        }
    }
    Ok(())
}
fn validate_device(device: &Value) -> Result<(), String> {
    if !device.is_object() {
        return Err("设备配置无效".into());
    }
    if device["serverNodeId"].as_str().is_none_or(str::is_empty) {
        let host = device["host"].as_str().unwrap_or("");
        if host.is_empty()
            || host.len() > 253
            || host
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '/' | '\\' | '\0'))
        {
            return Err("请输入有效的电脑地址".into());
        }
    } else if device["serverConfigId"].as_str().is_none_or(str::is_empty) {
        return Err("请选择设备所属的 VNT 网络".into());
    }
    if !device
        .get("port")
        .map_or(Some(29875), Value::as_u64)
        .is_some_and(|p| (1..=65535).contains(&p))
    {
        return Err("端口须为 1–65535".into());
    }
    if let Some(q) = device.get("quality") {
        validate_quality(q.as_object().ok_or("设备画质设置无效")?)?;
    }
    Ok(())
}
fn upsert(items: &mut Vec<Value>, value: Value) -> Result<(), String> {
    let id = value["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("配置缺少标识")?;
    if let Some(old) = items.iter_mut().find(|v| v["id"].as_str() == Some(id)) {
        *old = value;
    } else {
        items.push(value);
    }
    Ok(())
}
impl Workspace {
    pub fn from_value(value: Value) -> Result<Self, String> {
        let mut workspace: Self =
            serde_json::from_value(value).map_err(|e| format!("配置格式无效: {e}"))?;
        workspace.settings.remove("hardwareDecode");
        for device in &mut workspace.connections {
            if let Some(quality) = device.get_mut("quality").and_then(Value::as_object_mut) {
                quality.remove("hardwareDecode");
            }
        }
        workspace.validate()?;
        Ok(workspace)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.connections.len() > 256 || self.profiles.len() > 32 || self.keymaps.len() > 257 {
            return Err("设备、网络或映射配置过多".into());
        }
        validate_quality(&self.settings)?;
        for items in [&self.connections, &self.profiles] {
            let mut seen = HashSet::new();
            for item in items {
                if !item.is_object() {
                    return Err("配置项必须是对象".into());
                }
                if let Some(id) = item["id"].as_str().filter(|id| !id.is_empty()) {
                    if id.len() > 128 || !seen.insert(id) {
                        return Err("配置标识重复或过长".into());
                    }
                }
                if item["name"]
                    .as_str()
                    .is_some_and(|s| s.chars().count() > 64)
                {
                    return Err("名称最多 64 个字符".into());
                }
            }
        }
        for device in &self.connections {
            validate_device(device)?;
        }
        for config in self.keymaps.values() {
            config.compile("", "")?;
        }
        if serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
            return Err("配置超过 4 MiB".into());
        }
        Ok(())
    }
    pub fn apply(&mut self, action: Action) -> Result<(), String> {
        let mut next = self.clone();
        match action {
            Action::SaveDevice { mut device } => {
                let value = device.as_object_mut().ok_or("设备配置无效")?;
                value.remove("transport");
                if let Some(q) = value.get_mut("quality").and_then(Value::as_object_mut) {
                    clean_quality(q);
                }
                if let Some(draft) = value.remove("keymapDraft") {
                    let scope = device_scope(&device);
                    if draft.is_null() {
                        next.keymaps.remove(&scope);
                    } else {
                        let config: vnt_keymap::Config =
                            serde_json::from_value(draft).map_err(|e| e.to_string())?;
                        config.compile("", "")?;
                        next.keymaps.insert(scope, config);
                    }
                }
                upsert(&mut next.connections, device)?;
            }
            Action::DeleteDevice { id } => {
                if let Some(device) = next
                    .connections
                    .iter()
                    .find(|v| v["id"].as_str() == Some(&id))
                {
                    next.keymaps.remove(&device_scope(device));
                }
                next.connections.retain(|v| v["id"].as_str() != Some(&id));
            }
            Action::SaveProfile { profile } => upsert(&mut next.profiles, profile)?,
            Action::DeleteProfile { id } => next.profiles.retain(|v| v["id"].as_str() != Some(&id)),
            Action::SaveSettings { mut settings } => {
                clean_quality(&mut settings);
                next.settings = settings;
            }
            Action::SaveKeymap { scope, options } => {
                if scope != "default" && !scope.starts_with("device/") {
                    return Err("映射配置范围无效".into());
                }
                if let Some(options) = options {
                    options.compile("", "")?;
                    next.keymaps.insert(scope, options);
                } else {
                    next.keymaps.remove(&scope);
                }
            }
        }
        next.validate()?;
        *self = next;
        Ok(())
    }
    pub fn keymap(&self, device: Option<&Value>) -> vnt_keymap::Config {
        device
            .and_then(|d| self.keymaps.get(&device_scope(d)))
            .or_else(|| self.keymaps.get("default"))
            .cloned()
            .unwrap_or_default()
    }
    pub fn effective_quality(&self, device: &Value) -> Map<String, Value> {
        let mut quality = self.settings.clone();
        if let Some(overrides) = device["quality"].as_object() {
            quality.extend(overrides.clone());
        }
        quality
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn updates_are_atomic_and_preserve_platform_preferences() {
        let mut w = Workspace::from_value(
            json!({"theme":"dark","settings":{"hardwareDecode":false},"connections":[
                {"id":"one","host":"localhost","port":29875,"quality":{"hardwareDecode":false,"encoderMode":"software"}}
            ]}),
        )
        .unwrap();
        assert!(!w.settings.contains_key("hardwareDecode"));
        assert!(w.connections[0]["quality"].get("hardwareDecode").is_none());
        assert_eq!(w.connections[0]["quality"]["encoderMode"], "software");
        let old = w.clone();
        assert!(w
            .apply(Action::SaveDevice {
                device: json!({"id":"one","host":"bad/host"})
            })
            .is_err());
        assert_eq!(w, old);
        w.apply(Action::SaveDevice{device:json!({"id":"one","host":"192.168.1.10","transport":"tcp","quality":{"codec":"h264","fec":true}})}).unwrap();
        assert_eq!(w.extra["theme"], "dark");
        assert!(w.connections[0].get("transport").is_none());
        assert!(w.connections[0]["quality"].get("fec").is_none());
    }
    #[test]
    fn device_quality_and_mapping_override_global_and_delete_restores_inheritance() {
        let mut w = Workspace::from_value(
            json!({"settings":{"fps":60,"audio":true},"keymaps":{"default":{"preset":"pcToMac"}}}),
        )
        .unwrap();
        let device = json!({"id":"one","host":"localhost","quality":{"fps":30},"keymapDraft":{"preset":"raw"}});
        w.apply(Action::SaveDevice { device }).unwrap();
        let d = &w.connections[0];
        assert_eq!(w.effective_quality(d)["fps"], 30);
        assert_eq!(w.effective_quality(d)["audio"], true);
        assert_eq!(w.keymap(Some(d)).preset, "raw");
        w.apply(Action::SaveKeymap {
            scope: "device/one".into(),
            options: None,
        })
        .unwrap();
        assert_eq!(w.keymap(Some(&w.connections[0])).preset, "pcToMac");
        w.apply(Action::DeleteDevice { id: "one".into() }).unwrap();
        assert!(w.connections.is_empty());
    }
    #[test]
    fn invalid_keymap_or_settings_cannot_replace_saved_configuration() {
        let mut w = Workspace::default();
        let old = w.clone();
        assert!(w
            .apply(Action::SaveKeymap {
                scope: "default".into(),
                options: Some(vnt_keymap::Config {
                    preset: "raw".into(),
                    rules: vec![vnt_keymap::Rule {
                        from: "Ctrl+Ctrl".into(),
                        to: "Esc".into(),
                        enabled: true
                    }]
                })
            })
            .is_err());
        assert!(w
            .apply(Action::SaveSettings {
                settings: json!({"fps":0}).as_object().unwrap().clone()
            })
            .is_err());
        assert_eq!(w, old);
    }
}

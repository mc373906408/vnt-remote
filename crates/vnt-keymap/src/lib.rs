//! Keys use Set-1 make codes. Bit 8 distinguishes an E0 key.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub type Key = u16;
pub type Stroke = (Key, bool);
const KEYS: &[(Key, &str)] = &[
    (1, "Esc"),
    (12, "Minus"),
    (13, "Equal"),
    (14, "Backspace"),
    (15, "Tab"),
    (26, "BracketLeft"),
    (27, "BracketRight"),
    (28, "Enter"),
    (29, "Ctrl"),
    (39, "Semicolon"),
    (40, "Quote"),
    (41, "Backquote"),
    (42, "Shift"),
    (43, "Backslash"),
    (51, "Comma"),
    (52, "Period"),
    (53, "Slash"),
    (54, "RightShift"),
    (55, "NumpadMultiply"),
    (56, "Alt"),
    (57, "Space"),
    (58, "CapsLock"),
    (69, "NumLock"),
    (70, "ScrollLock"),
    (74, "NumpadSubtract"),
    (78, "NumpadAdd"),
    (83, "NumpadDecimal"),
    (86, "IntlBackslash"),
    (0x11c, "NumpadEnter"),
    (0x11d, "RightCtrl"),
    (0x135, "NumpadDivide"),
    (0x137, "PrintScreen"),
    (0x138, "RightAlt"),
    (0x147, "Home"),
    (0x148, "ArrowUp"),
    (0x149, "PageUp"),
    (0x14b, "ArrowLeft"),
    (0x14d, "ArrowRight"),
    (0x14f, "End"),
    (0x150, "ArrowDown"),
    (0x151, "PageDown"),
    (0x152, "Insert"),
    (0x153, "Delete"),
    (0x15b, "Win"),
    (0x15c, "RightWin"),
    (0x15d, "ContextMenu"),
];
pub fn name(key: Key) -> String {
    for (start, row) in [
        (2, "1234567890"),
        (16, "QWERTYUIOP"),
        (30, "ASDFGHJKL"),
        (44, "ZXCVBNM"),
    ] {
        if let Some(c) = row.as_bytes().get(key.wrapping_sub(start) as usize) {
            return (*c as char).to_string();
        }
    }
    if let Some(n) = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73]
        .iter()
        .position(|n| *n == key)
    {
        return format!("Numpad{n}");
    }
    match key {
        59..=68 => format!("F{}", key - 58),
        87 | 88 => format!("F{}", key - 76),
        _ => KEYS
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, s)| s.to_string())
            .unwrap_or_else(|| format!("Scan{key}")),
    }
}
pub fn code(raw: &str) -> Option<Key> {
    let text = raw.trim().to_ascii_lowercase();
    // Android records native Set-1 values, including keys that also have a display name.
    if let Some(value) = text.strip_prefix("scan") {
        let key = value.parse::<Key>().ok()?;
        return (key <= 0x1ff && key & 0xff != 0).then_some(key);
    }
    let id = match text.as_str() {
        "cmd" | "command" | "meta" | "metaleft" | "leftwin" | "⌘" => "win",
        "metaright" | "rightcmd" => "rightwin",
        "ctrlleft" | "leftctrl" | "controlleft" | "control" => "ctrl",
        "controlright" => "rightctrl",
        "shiftleft" => "shift",
        "shiftright" => "rightshift",
        "altleft" | "option" => "alt",
        "altright" => "rightalt",
        "escape" => "esc",
        s if s.len() == 4 && s.starts_with("key") => &s[3..],
        s if s.len() == 6 && s.starts_with("digit") => &s[5..],
        s => s,
    };
    (1..=511).find(|k| *k != 256 && name(*k).eq_ignore_ascii_case(id))
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub from: String,
    pub to: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
}
fn enabled() -> bool {
    true
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub preset: String,
    pub rules: Vec<Rule>,
}

fn chord(s: &str) -> Result<Vec<Key>, String> {
    let mut keys = vec![];
    for token in s.split('+') {
        let key = code(token).ok_or_else(|| format!("未知键位 {token}"))?;
        if keys.len() == 8 || keys.contains(&key) {
            return Err("组合键重复或超过 8 键".into());
        }
        keys.push(key);
    }
    Ok(keys)
}
#[derive(Default, Clone)]
pub struct Mapper {
    rules: Vec<(Vec<Key>, Vec<Key>)>,
    held: Vec<Key>,
    // None means the input is still a possible prefix. An empty output is consumed.
    outputs: HashMap<Key, Vec<Key>>,
    refs: HashMap<Key, usize>,
}
impl Config {
    pub fn compile(&self, local: &str, remote: &str) -> Result<Mapper, String> {
        if self.rules.len() > 128 {
            return Err("最多 128 条按键映射".into());
        }
        let mut m = Mapper::default();
        for rule in self.rules.iter().filter(|r| r.enabled) {
            m.rules.push((chord(&rule.from)?, chord(&rule.to)?));
        }
        let direction = match self.preset.as_str() {
            "" | "raw" => return Ok(m),
            "macToPc" => true,
            "pcToMac" => false,
            "auto" if (local == "macos") == (remote == "macos") => return Ok(m),
            "auto" => local == "macos",
            _ => return Err("未知键盘预设".into()),
        };
        for (win, ctrl, alt) in [(0x15b, 29, 56), (0x15c, 0x11d, 0x138)] {
            for key in [46, 47, 45, 30, 44, 21, 31, 33, 49, 20, 17] {
                let (src, dst) = if direction { (win, ctrl) } else { (ctrl, win) };
                m.rules.push((vec![src, key], vec![dst, key]));
            }
            let (src, dst) = if direction { (win, alt) } else { (alt, win) };
            m.rules.push((vec![src, 15], vec![dst, 15]));
        }
        Ok(m)
    }
}
impl Mapper {
    pub fn clear(&mut self) {
        self.held.clear();
        self.refs.clear();
        self.outputs.clear();
    }
    fn press(&mut self, source: Key, targets: Vec<Key>, events: &mut Vec<Stroke>) {
        for &key in &targets {
            let count = self.refs.entry(key).or_default();
            if *count == 0 {
                events.push((key, true))
            }
            *count += 1;
        }
        self.outputs.insert(source, targets);
    }
    fn release(&mut self, source: Key, events: &mut Vec<Stroke>) {
        for key in self
            .outputs
            .remove(&source)
            .unwrap_or_default()
            .into_iter()
            .rev()
        {
            if let Some(count) = self.refs.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    self.refs.remove(&key);
                    events.push((key, false));
                }
            }
        }
    }
    pub fn flush(&mut self) -> Vec<Stroke> {
        let mut events = vec![];
        for key in self.held.clone() {
            if self.outputs.contains_key(&key) {
                continue;
            }
            let target = self
                .rules
                .iter()
                .find(|(from, _)| from == &[key])
                .map_or_else(|| vec![key], |(_, to)| to.clone());
            self.press(key, target, &mut events);
        }
        events
    }
    pub fn event(&mut self, key: Key, down: bool) -> Vec<Stroke> {
        if self.rules.is_empty() {
            return vec![(key, down)];
        }
        let mut events = vec![];
        if !down {
            if !self.held.contains(&key) {
                return events;
            }
            if !self.outputs.contains_key(&key) {
                events = self.flush();
            }
            self.held.retain(|&k| k != key);
            self.release(key, &mut events);
            return events;
        }
        if self.held.contains(&key) {
            if let Some(&repeat) = self.outputs.get(&key).and_then(|keys| keys.last()) {
                events.push((repeat, true));
            }
            return events;
        }
        self.held.push(key);
        let exact = self.rules.iter().find(|(src, _)| {
            src.len() > 1
                && src.len() == self.held.len()
                && src.last() == Some(&key)
                && src.iter().all(|k| self.held.contains(k))
        });
        if let Some((_, out)) = exact {
            let target = out.clone();
            for k in self.held.clone().into_iter().rev().skip(1) {
                self.release(k, &mut events);
                self.outputs.insert(k, vec![]);
            }
            self.press(key, target, &mut events);
        } else if !self.rules.iter().any(|(src, _)| {
            src.len() > self.held.len()
                && self.held.iter().all(|k| src[..src.len() - 1].contains(k))
        }) {
            // A held prefix can start another shortcut or resume its original role.
            self.outputs.retain(|_, keys| !keys.is_empty());
            events = self.flush();
        }
        events
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;
    use wasm_bindgen::prelude::*;
    #[wasm_bindgen]
    pub struct Keyboard(Mapper);
    #[wasm_bindgen]
    impl Keyboard {
        #[wasm_bindgen(constructor)]
        pub fn new(json: &str, local: &str, remote: &str) -> Result<Keyboard, String> {
            let cfg: Config = serde_json::from_str(json).map_err(|e| e.to_string())?;
            Ok(Self(cfg.compile(local, remote)?))
        }
        pub fn event(&mut self, id: &str, down: bool) -> String {
            let events = if id.is_empty() {
                self.0.flush()
            } else {
                code(id).map(|k| self.0.event(k, down)).unwrap_or_default()
            };
            serde_json::to_string(&events).unwrap()
        }
        pub fn clear(&mut self) {
            self.0.clear()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_recordings_use_the_same_codes_as_named_keys() {
        let cfg: Config =
            serde_json::from_str(r#"{"rules":[{"from":"Ctrl+Scan46","to":"Scan285+Scan47"}]}"#)
                .unwrap();
        let mut mapper = cfg.compile("android", "windows").unwrap();
        assert!(mapper.event(29, true).is_empty());
        assert_eq!(mapper.event(46, true), [(0x11d, true), (47, true)]);
        assert_eq!(mapper.event(46, false), [(47, false), (0x11d, false)]);
        assert!(mapper.event(29, false).is_empty());
        for invalid in ["Scan0", "Scan256", "Scan512", "Scan-1"] {
            assert_eq!(code(invalid), None);
        }
    }
    #[test]
    fn chords_and_repeats() {
        let mut m = Config {
            preset: "auto".into(),
            rules: vec![],
        }
        .compile("macos", "windows")
        .unwrap();
        assert!(m.event(0x15b, true).is_empty());
        assert_eq!(m.event(46, true), [(29, true), (46, true)]);
        assert_eq!(m.event(46, true), [(46, true)]);
        assert!(m.event(0x15b, false).is_empty());
        assert_eq!(m.event(46, false), [(46, false), (29, false)]);
        m.clear();
        assert!(m.event(46, false).is_empty());
    }
    #[test]
    fn overlapping_targets_and_nonrecursive_rules() {
        let cfg: Config = serde_json::from_str(
            r#"{"rules":[{"from":"F8","to":"Ctrl+Shift+Esc"},{"from":"Esc","to":"CapsLock"}]}"#,
        )
        .unwrap();
        let mut m = cfg.compile("windows", "macos").unwrap();
        assert_eq!(m.event(29, true), [(29, true)]);
        assert_eq!(m.event(66, true), [(42, true), (1, true)]);
        assert_eq!(m.event(66, false), [(1, false), (42, false)]);
        assert_eq!(m.event(29, false), [(29, false)]);
        assert_eq!(code("ControlRight"), Some(0x11d));
    }
}

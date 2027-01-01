//! Import the application's own local storage once, leaving the old profile usable.
use super::*;
use std::collections::BTreeMap;

#[cfg(any(windows, target_os = "macos"))]
const KEYS: &[&str] = &[
    "devices",
    "theme",
    "automaticUpdates",
    "videoTargets",
    "hwDecode",
    "clipboardSync",
    "showWallpaper",
    "dragFullWindows",
    "chromaSampling",
    "hdr",
    "mouseMode",
    "resolutionMode",
    "colorDepth",
    "targetResolution",
    "audioPlaybackDevice",
];

#[cfg(windows)]
pub(super) fn load() -> Result<Preferences> {
    let root = dirs::data_local_dir()
        .context("应用数据目录不存在")?
        .join(crate::APP_ID);
    load_webview(&root.join("EBWebView/Default/Local Storage/leveldb"))
}

#[cfg(windows)]
fn load_webview(dir: &Path) -> Result<Preferences> {
    use rusty_leveldb::{Options, DB};
    if !dir.join("CURRENT").try_exists()? {
        return Ok(Default::default());
    }
    // LevelDB replays logs and writes a new manifest on open. Give it a private copy.
    let snapshot = tempfile::tempdir()?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.file_name() != "LOCK" {
            std::fs::copy(entry.path(), snapshot.path().join(entry.file_name()))?;
        }
    }
    let options = Options {
        create_if_missing: false,
        paranoid_checks: true,
        ..Options::default()
    };
    let mut db = DB::open(snapshot.path(), options)
        .map_err(|e| anyhow::anyhow!("打开旧版设备列表失败 {e}"))?;
    let view = db.get_snapshot();
    let mut values = BTreeMap::new();
    for &key in KEYS {
        for origin in ["http://tauri.localhost", "https://tauri.localhost"] {
            let name = format!("_{origin}\0\x01vnt.{key}");
            if let Some(bytes) = db
                .get_at(&view, name.as_bytes())
                .map_err(|e| anyhow::anyhow!("读取旧版设置失败 {e}"))?
            {
                let text = match bytes.split_first() {
                    Some((1, raw)) => raw.iter().copied().map(char::from).collect(),
                    Some((0, raw)) => utf16(raw)?,
                    _ => anyhow::bail!("旧版偏好编码无效"),
                };
                values.insert(key.to_owned(), text);
                break;
            }
        }
    }
    parse(values)
}

#[cfg(target_os = "macos")]
pub(super) fn load() -> Result<Preferences> {
    use rusqlite::{types::ValueRef, Connection, OpenFlags};
    let base = dirs::home_dir()
        .context("用户目录不存在")?
        .join("Library/WebKit")
        .join(crate::APP_ID)
        .join("WebsiteData");
    let mut files = vec![base.join("LocalStorage/tauri_localhost_0.localstorage")];
    let root = base.join("Default");
    if root.try_exists()? {
        for first in std::fs::read_dir(root)? {
            let first = first?;
            if !first.file_type()?.is_dir() {
                continue;
            }
            for second in std::fs::read_dir(first.path())? {
                let second = second?;
                if !second.file_type()?.is_dir() {
                    continue;
                }
                let db = second.path().join("LocalStorage/localstorage.sqlite3");
                if db.try_exists()? {
                    files.push(db);
                }
            }
        }
    }
    files.retain(|p| p.is_file());
    files.sort_by_key(|p| p.metadata().and_then(|s| s.modified()).ok());
    let mut values = BTreeMap::new();
    for path in files {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = db.prepare("SELECT value FROM ItemTable WHERE key=?1")?;
        for &key in KEYS {
            let mut rows = stmt.query([format!("vnt.{key}")])?;
            if let Some(row) = rows.next()? {
                let value = match row.get_ref(0)? {
                    ValueRef::Blob(b) => utf16(b)?,
                    ValueRef::Text(b) => std::str::from_utf8(b)?.to_owned(),
                    _ => anyhow::bail!("旧版偏好编码无效"),
                };
                values.insert(key.to_owned(), value);
            }
        }
    }
    parse(values)
}

#[cfg(target_os = "linux")]
pub(super) fn load() -> Result<Preferences> {
    Ok(Default::default())
}

#[cfg(any(windows, target_os = "macos"))]
fn utf16(bytes: &[u8]) -> Result<String> {
    let (pairs, tail) = bytes.as_chunks::<2>();
    ensure!(tail.is_empty(), "旧版 UTF-16 数据截断");
    let units = pairs
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect::<Vec<_>>();
    Ok(String::from_utf16(&units)?)
}

fn parse(values: BTreeMap<String, String>) -> Result<Preferences> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct List {
        format_version: u32,
        devices: Vec<Device>,
    }
    let devices = match values.get("devices") {
        None => Vec::new(),
        Some(raw) => {
            let list: List = serde_json::from_str(raw)?;
            ensure!(list.format_version == 1, "旧版设备列表格式无效");
            for device in &list.devices {
                device.connect(&[]).map_err(anyhow::Error::msg)?;
            }
            list.devices
        }
    };
    let get = |name: &str| values.get(name).map(String::as_str).unwrap_or_default();
    let targets: serde_json::Value = serde_json::from_str(get("videoTargets")).unwrap_or_default();
    let mut defaults = Video::default();
    if let Some(fps) = targets["fps"]
        .as_u64()
        .filter(|n| matches!(n, 30 | 60 | 90 | 120 | 144))
    {
        defaults.fps = fps as u32;
    }
    if let Some(kbps) = targets["bitrateKbps"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| vnt_proto::validation::valid_target_bitrate(*n))
    {
        defaults.bitrate_kbps = kbps;
    }
    defaults.hw_decode = !vnt_render::SOFTWARE_DECODE_SUPPORTED || get("hwDecode") != "0";
    defaults.clipboard_sync = get("clipboardSync") != "0";
    defaults.show_wallpaper = get("showWallpaper") != "0";
    defaults.drag_full_windows = get("dragFullWindows") == "1";
    defaults.hdr = get("hdr") == "1";
    if get("chromaSampling") == "444" {
        defaults.chroma_sampling = "444".into();
    }
    if get("mouseMode") == "relative" {
        defaults.mouse_mode = "relative".into();
    }
    if matches!(get("resolutionMode"), "scale" | "change") {
        defaults.resolution_mode = get("resolutionMode").into();
    }
    if let Some(target) = values.get("targetResolution") {
        defaults.target_resolution = target.clone();
    }
    if let Ok(depth @ (15 | 16 | 24 | 32)) = get("colorDepth").parse() {
        defaults.color_depth = depth;
    }
    defaults.audio_playback_device = values
        .get("audioPlaybackDevice")
        .filter(|id| !id.is_empty())
        .cloned();
    Ok(Preferences {
        keymap: Default::default(),
        devices,
        defaults,
        theme: get("theme").into(),
        automatic_updates: get("automaticUpdates") == "1",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const LIST: &str = r#"{"formatVersion":1,"devices":[{"id":"device-1","name":"工作站","addr":"desk:29990","password":"fixture","protocol":"hevc","colorDepth":32,"hwDecode":false,"fps":30,"bitrateKbps":14000,"transport":"tcp"}]}"#;
    #[test]
    fn old_destinations_and_global_defaults_are_independent() {
        let prefs = parse(BTreeMap::from([
            ("devices".into(), LIST.into()),
            ("automaticUpdates".into(), "1".into()),
            ("clipboardSync".into(), "0".into()),
        ]))
        .unwrap();
        assert!(prefs.automatic_updates && !prefs.defaults.clipboard_sync);
        let conn = prefs.devices[0].connect(&[]).unwrap();
        assert_eq!(conn.port, 29990);
        assert_eq!(conn.codecs, ["hevc"]);
        if vnt_render::SOFTWARE_DECODE_SUPPORTED {
            assert!(conn.hardware_codecs.is_empty());
        } else {
            assert_eq!(conn.hardware_codecs, conn.codecs);
        }
        assert_eq!(conn.fps, 30);
        assert_eq!(prefs.defaults.fps, 60);
    }
    #[cfg(windows)]
    #[test]
    fn imports_utf16_from_a_copy_of_a_real_leveldb() {
        let temp = tempfile::tempdir().unwrap();
        let mut db = rusty_leveldb::DB::open(temp.path(), Default::default()).unwrap();
        let mut data = vec![0];
        data.extend(LIST.encode_utf16().flat_map(u16::to_le_bytes));
        db.put(b"_http://tauri.localhost\0\x01vnt.devices", &data)
            .unwrap();
        db.flush().unwrap();
        let prefs = load_webview(temp.path()).unwrap();
        assert_eq!(prefs.devices[0].name, "工作站");
        assert_eq!(prefs.devices[0].password, "fixture");
    }
}

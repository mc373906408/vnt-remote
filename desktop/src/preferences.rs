//! Device identities, per-device options and application-wide defaults.
use crate::client::ConnectParams;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub addr: String,
    pub password: String,
    pub server_config_id: Option<String>,
    pub server_node_id: Option<String>,
    pub server_network_code: Option<String>,
    pub last_used: u64,
    pub keymap: Option<vnt_client::keymap::Config>,
    pub virtual_display: Option<vnt_proto::pb::VirtualDisplay>,
    #[serde(flatten)]
    pub video: Video,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Video {
    pub encoder_mode: String,
    pub protocol: String,
    #[cfg_attr(target_os = "macos", serde(skip))]
    pub hw_decode: bool,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub chroma_sampling: String,
    pub hdr: bool,
    pub mouse_mode: String,
    pub color_depth: u32,
    pub resolution_mode: String,
    pub target_resolution: String,
    pub show_wallpaper: bool,
    pub drag_full_windows: bool,
    pub clipboard_sync: bool,
    pub audio_playback_device: Option<String>,
}
impl Default for Video {
    fn default() -> Self {
        Self {
            encoder_mode: "auto".into(),
            protocol: "auto".into(),
            hw_decode: true,
            fps: 60,
            bitrate_kbps: 30000,
            chroma_sampling: "420".into(),
            hdr: false,
            mouse_mode: "absolute".into(),
            color_depth: 24,
            resolution_mode: "none".into(),
            target_resolution: "screen".into(),
            show_wallpaper: true,
            drag_full_windows: false,
            clipboard_sync: true,
            audio_playback_device: None,
        }
    }
}
impl Device {
    pub fn connect(&self, audio: &[vnt_audio::PlaybackDevice]) -> Result<ConnectParams, String> {
        let addr = self.addr.trim();
        let (host, port) = if self.server_node_id.is_some() {
            if self.server_config_id.is_none() {
                return Err("设备缺少组网配置".into());
            }
            (addr.to_owned(), 29875)
        } else {
            split_address(addr)?
        };
        let video = &self.video;
        let (width, height) =
            if video.target_resolution == "screen" || video.resolution_mode == "none" {
                (0, 0)
            } else {
                let (width, height) = video
                    .target_resolution
                    .split_once('x')
                    .ok_or("分辨率格式应为 1920x1080")?;
                let size = |n: &str| {
                    n.parse::<u32>()
                        .ok()
                        .filter(|n| (2..=16384).contains(n))
                        .ok_or("分辨率超出范围")
                };
                (size(width)?, size(height)?)
            };
        let codecs = match video.protocol.as_str() {
            "auto" => vec!["h264", "hevc", "av1"],
            codec => vec![codec],
        };
        let playback = match video.audio_playback_device.as_deref() {
            Some("off") => None,
            Some(id) => audio.iter().find(|d| d.id == id),
            None => audio.iter().find(|d| d.is_default).or(audio.first()),
        };
        vnt_engine::connection_params(serde_json::json!({
            "host":host,"port":port,"password":self.password,
            "keymap":self.keymap.clone().unwrap_or_default(), "virtualDisplay":self.virtual_display,
            "serverNodeId":self.server_node_id,"serverConfigId":self.server_config_id,"serverNetworkCode":self.server_network_code,
            "encoderMode":video.encoder_mode,"codecs":codecs,"hardwareCodecs":if video.hw_decode || !vnt_render::SOFTWARE_DECODE_SUPPORTED {codecs.as_slice()}else{&[]},
            "fps":video.fps,"bitrateKbps":video.bitrate_kbps,"colorDepth":video.color_depth,"hdr":video.hdr,
            "chromaSampling":video.chroma_sampling,"mouseMode":video.mouse_mode,"resolutionMode":video.resolution_mode,
            "targetWidth":width,"targetHeight":height,"showWallpaper":video.show_wallpaper,"dragFullWindows":video.drag_full_windows,
            "clipboardEnabled":video.clipboard_sync,"audioEnabled":playback.is_some(),"audioDeviceId":playback.map(|d|&d.id),
        }))
    }
}
fn split_address(value: &str) -> Result<(String, u16), String> {
    if let Ok(socket) = value.parse::<std::net::SocketAddr>() {
        return Ok((socket.ip().to_string(), socket.port()));
    }
    if let Ok(ip) = value.parse::<std::net::IpAddr>() {
        return Ok((ip.to_string(), 29875));
    }
    if let Some(ip) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip
            .parse::<std::net::Ipv6Addr>()
            .map(|ip| (ip.to_string(), 29875))
            .map_err(|_| "IPv6 地址无效".into());
    }
    if let Some((name, port)) = value.split_once(':') {
        return Ok((
            name.into(),
            port.parse().map_err(|_| "端口应在 1–65535 之间")?,
        ));
    }
    Ok((value.into(), 29875))
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub devices: Vec<Device>,
    pub defaults: Video,
    pub keymap: vnt_client::keymap::Config,
    pub theme: String,
    pub automatic_updates: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    format_version: u32,
    preferences: Preferences,
    protected: String,
}

pub fn new_id() -> Result<String, String> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|e| e.to_string())?;
    Ok(u128::from_be_bytes(id).to_string())
}

pub struct Store {
    path: PathBuf,
}
impl Store {
    pub fn new(data: &Path) -> Self {
        Self {
            path: data.join("desktop.json"),
        }
    }
    pub fn load(&self) -> Result<Preferences> {
        if !self.path.try_exists()? {
            let mut prefs = legacy::load()?;
            if prefs.theme.is_empty() {
                prefs.theme = "system".into();
            }
            self.save(&prefs)?;
            return Ok(prefs);
        }
        let mut stored: Stored = serde_json::from_slice(&std::fs::read(&self.path)?)?;
        ensure!(stored.format_version == 1, "设备配置版本无效");
        let mut passwords: BTreeMap<String, String> = if stored.protected.is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_slice(&unprotect(&stored.protected)?)?
        };
        for device in &mut stored.preferences.devices {
            ensure!(device.password.is_empty(), "设备文件包含明文密码");
            device.password = passwords.remove(&device.id).unwrap_or_default();
        }
        ensure!(passwords.is_empty(), "设备密码与列表不匹配");
        Ok(stored.preferences)
    }
    pub fn save(&self, prefs: &Preferences) -> Result<()> {
        let mut public = prefs.clone();
        let mut passwords = BTreeMap::new();
        let mut ids = std::collections::HashSet::new();
        for device in &mut public.devices {
            ensure!(
                !device.id.is_empty() && ids.insert(device.id.clone()),
                "设备标识无效或重复"
            );
            if !device.password.is_empty() {
                passwords.insert(device.id.clone(), std::mem::take(&mut device.password));
            }
        }
        let parent = self.path.parent().context("设备配置路径无效")?;
        std::fs::create_dir_all(parent)?;
        let old = if self.path.try_exists()? {
            let previous: Stored = serde_json::from_slice(&std::fs::read(&self.path)?)?;
            ensure!(previous.format_version == 1, "设备配置版本无效");
            previous.protected
        } else {
            String::new()
        };
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        let protected = if passwords.is_empty() {
            String::new()
        } else {
            protect(&serde_json::to_string(&passwords)?)?
        };
        let stored = Stored {
            format_version: 1,
            preferences: public,
            protected,
        };
        let written = (|| -> Result<()> {
            tmp.write_all(&serde_json::to_vec_pretty(&stored)?)?;
            tmp.as_file().sync_all()?;
            tmp.persist(&self.path)?;
            Ok(())
        })();
        #[cfg(unix)]
        {
            let obsolete = if written.is_ok() {
                &old
            } else {
                &stored.protected
            };
            if obsolete.starts_with("devices-") {
                let _ = vnt_host::store::remove_device_passwords(obsolete);
            }
        }
        #[cfg(windows)]
        let _ = old;
        written
    }
}

#[cfg(windows)]
fn protect(json: &str) -> Result<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    Ok(STANDARD.encode(vnt_host::store::protect_user(json.as_bytes())?))
}
#[cfg(windows)]
fn unprotect(data: &str) -> Result<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    vnt_host::store::unprotect_user(&STANDARD.decode(data)?)
}
#[cfg(unix)]
fn protect(json: &str) -> Result<String> {
    let account = format!("devices-{}", new_id().map_err(anyhow::Error::msg)?);
    vnt_host::store::save_device_passwords(&account, json).map_err(anyhow::Error::msg)?;
    Ok(account)
}
#[cfg(unix)]
fn unprotect(account: &str) -> Result<Vec<u8>> {
    ensure!(account.starts_with("devices-"), "无效的密码引用");
    Ok(vnt_host::store::device_passwords(account)
        .map_err(anyhow::Error::msg)?
        .into_bytes())
}

#[cfg(any(windows, target_os = "macos", test))]
mod legacy;
#[cfg(target_os = "linux")]
#[cfg(not(test))]
mod legacy {
    pub(super) fn load() -> anyhow::Result<super::Preferences> {
        Ok(Default::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn destinations_keep_address_and_options() {
        for (address, host, port) in [
            ("[2001:db8::7]:456", "2001:db8::7", 456),
            ("2001:db8::7", "2001:db8::7", 29875),
            ("desk.lan:44", "desk.lan", 44),
        ] {
            let device = Device {
                addr: address.into(),
                ..Default::default()
            };
            let p = device.connect(&[]).unwrap();
            assert_eq!((p.host.as_str(), p.port), (host, port));
            assert!(!p.audio_enabled);
        }
    }
    #[cfg(windows)]
    #[test]
    fn saved_passwords_are_protected_and_conflicting_ids_keep_previous_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let mut prefs = Preferences::default();
        prefs.devices.push(Device {
            id: "one".into(),
            addr: "localhost".into(),
            password: "fixture-secret".into(),
            ..Default::default()
        });
        store.save(&prefs).unwrap();
        assert!(!std::fs::read_to_string(&store.path)
            .unwrap()
            .contains("fixture-secret"));
        prefs.devices.push(prefs.devices[0].clone());
        assert!(store.save(&prefs).is_err());
        let loaded = store.load().unwrap();
        assert_eq!(loaded.devices.len(), 1);
        assert_eq!(loaded.devices[0].password, "fixture-secret");
    }
}

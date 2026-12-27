//! One worker owns both manual and automatic updates, even when settings is hidden.
use crate::{commands, AppHandle, UiEvent};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use std::{collections::HashMap, time::Duration};
use tokio::sync::{mpsc, watch};

const RELEASES: &str = "https://github.com/vnt-dev/vnt-remote/releases";
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);
const RETRY: Duration = Duration::from_secs(1800);
const WAIT_IDLE: Duration = Duration::from_secs(60);
const MAX_DOWNLOAD: usize = 512 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Action {
    #[default]
    Check,
    Download,
    Install,
}

#[derive(Default)]
pub(super) struct Status {
    pub action: Action,
    pub message: String,
    pub busy: bool,
}

pub(super) struct Updater {
    pub status: Status,
    requests: mpsc::Sender<Action>,
    automatic: watch::Sender<bool>,
}
impl Updater {
    pub fn start(app: AppHandle, enabled: bool) -> Option<Self> {
        if !crate::config::INSTALLED && !cfg!(target_os = "macos") {
            return None;
        }
        let (requests, rx) = mpsc::channel(1);
        let (automatic, settings) = watch::channel(enabled && crate::config::INSTALLED);
        tokio::spawn(worker(app, rx, settings));
        Some(Self {
            status: Status::default(),
            requests,
            automatic,
        })
    }
    pub fn set_automatic(&self, enabled: bool) {
        self.automatic.send_replace(enabled);
    }
    pub fn request(&mut self) {
        if self.requests.try_send(self.status.action).is_ok() {
            self.status.busy = true;
        }
    }
}

#[derive(serde::Deserialize)]
struct Manifest {
    version: String,
    platforms: HashMap<String, Asset>,
}
#[derive(serde::Deserialize)]
struct Asset {
    signature: String,
    url: String,
}
struct Release {
    version: Version,
    name: String,
    url: String,
    signature: Signature,
}
impl Release {
    fn newer(mut manifest: Manifest, current: &Version) -> Result<Option<Self>> {
        let version = Version::parse(manifest.version.trim_start_matches('v'))?;
        if !version.pre.is_empty() || version.cmp_precedence(current).is_le() {
            return Ok(None);
        }
        let (platform, suffix) = if cfg!(target_os = "macos") {
            ("darwin-aarch64", "macos-arm64.app.tar.gz")
        } else {
            ("windows-x86_64", "windows-x64-setup.exe")
        };
        let asset = manifest
            .platforms
            .remove(platform)
            .context("更新清单缺少当前平台")?;
        let name = format!("vnt-remote-{version}-{suffix}");
        let url = format!("{RELEASES}/download/v{version}/{name}");
        ensure!(asset.url == url, "更新地址与发布版本不匹配");
        let signature = Signature::decode(&String::from_utf8(
            STANDARD.decode(asset.signature.trim())?,
        )?)?;
        Ok(Some(Self {
            version,
            name,
            url,
            signature,
        }))
    }
    fn verify(&self, bytes: &[u8]) -> Result<()> {
        let key = PublicKey::from_base64(include_str!("../updater.pub").trim())?;
        key.verify(bytes, &self.signature, false)
            .context("更新包签名无效")?;
        let comment = self.signature.trusted_comment();
        let file = format!("file:{}", self.name);
        let version = format!("version:{}", self.version);
        ensure!(
            comment.split('\t').any(|s| s == file) && comment.split('\t').any(|s| s == version),
            "更新包签名与平台或版本不匹配"
        );
        Ok(())
    }
}

#[derive(Default)]
struct Pending {
    release: Option<Release>,
    verified: Option<Vec<u8>>,
}
impl Pending {
    fn next(&self) -> Action {
        if self.verified.is_some() {
            Action::Install
        } else if self.release.is_some() {
            Action::Download
        } else {
            Action::Check
        }
    }
    fn report(&self, app: &AppHandle, message: String, busy: bool) {
        app.post(UiEvent::Update(Status {
            action: self.next(),
            message,
            busy,
        }));
    }
    async fn check(&mut self, app: &AppHandle) -> Result<()> {
        self.report(app, "正在检查更新…".into(), true);
        let url = format!("{RELEASES}/latest/download/latest.json");
        let bytes = fetch(&url, 256 * 1024, Duration::from_secs(30), |_, _| {}).await?;
        let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
        self.release = Release::newer(serde_json::from_slice(&bytes)?, &current)?;
        Ok(())
    }
    async fn download(&mut self, app: &AppHandle) -> Result<()> {
        let release = self.release.as_ref().context("请先检查更新")?;
        self.report(app, format!("正在下载 {}…", release.version), true);
        let mut last = 0;
        let bytes = fetch(
            &release.url,
            MAX_DOWNLOAD,
            Duration::from_secs(1800),
            |size, total| {
                if size - last < 256 * 1024 {
                    return;
                }
                last = size;
                let progress = match total {
                    Some(n) if n > 0 => format!("{}%", size as u64 * 100 / n),
                    _ => format!("{} KiB", size / 1024),
                };
                self.report(
                    app,
                    format!("正在下载 {}  {progress}", release.version),
                    true,
                );
            },
        )
        .await?;
        self.report(app, "正在验证更新签名…".into(), true);
        release.verify(&bytes)?;
        self.verified = Some(bytes);
        Ok(())
    }
    async fn cycle(
        &mut self,
        app: &AppHandle,
        auto: Option<&watch::Receiver<bool>>,
    ) -> Result<Duration> {
        let enabled = || {
            auto.is_none_or(|setting| !setting.has_changed().unwrap_or(true) && *setting.borrow())
        };
        if auto.is_some() && !idle(app).await? {
            return Ok(WAIT_IDLE);
        }
        if self.release.is_none() {
            self.check(app).await?;
            let Some(release) = &self.release else {
                self.report(app, "已是最新稳定版".into(), false);
                return Ok(CHECK_INTERVAL);
            };
            if auto.is_none() || !enabled() {
                self.report(app, format!("发现新版本 {}", release.version), false);
                return Ok(CHECK_INTERVAL);
            }
        }
        if self.verified.is_none() {
            self.download(app).await?;
            if auto.is_none() || !enabled() {
                self.report(app, "更新包签名验证通过".into(), false);
                return Ok(CHECK_INTERVAL);
            }
        }
        if !idle(app).await? || !enabled() {
            self.report(app, "更新已就绪，请在空闲时安装".into(), false);
            return Ok(WAIT_IDLE);
        }
        self.report(app, "正在准备安装…".into(), true);
        let result = async {
            commands::desktop_update_handoff(app, true)
                .await
                .map_err(anyhow::Error::msg)?;
            if !idle(app).await? || !enabled() {
                return Ok(false);
            }
            let bytes = self.verified.as_deref().context("缺少已验签的更新包")?;
            install(bytes)?;
            Ok::<_, anyhow::Error>(true)
        }
        .await;
        if !matches!(result, Ok(true)) {
            commands::desktop_update_handoff(app, false)
                .await
                .map_err(anyhow::Error::msg)?;
        }
        if result? {
            app.post(UiEvent::Exit);
            return Ok(CHECK_INTERVAL);
        }
        self.report(app, "已取消安装，可稍后重试".into(), false);
        Ok(WAIT_IDLE)
    }
}

async fn idle(app: &AppHandle) -> Result<bool> {
    if cfg!(target_os = "macos") {
        let status = commands::host_status(app)
            .await
            .map_err(anyhow::Error::msg)?;
        return Ok(status.sessions.is_empty() && app.state.client.lock().unwrap().is_empty());
    }
    commands::desktop_update_idle(app)
        .await
        .map_err(anyhow::Error::msg)
}

async fn worker(
    app: AppHandle,
    mut requests: mpsc::Receiver<Action>,
    mut settings: watch::Receiver<bool>,
) {
    let mut pending = Pending::default();
    let mut delay = Duration::ZERO;
    loop {
        let enabled = *settings.borrow_and_update();
        let auto = tokio::select! {
            result=settings.changed()=>{
                if result.is_err(){break;}
                delay=Duration::ZERO;
                continue;
            }
            request=requests.recv()=>{
                let Some(action)=request else {break;};
                if action!=pending.next(){continue;}
                None
            }
            _=tokio::time::sleep(delay), if enabled=>Some(&settings),
        };
        delay = match pending.cycle(&app, auto).await {
            Ok(wait) => wait,
            Err(error) => {
                pending.report(&app, format!("更新失败，{error:#}"), false);
                if pending.verified.is_some() {
                    CHECK_INTERVAL
                } else {
                    RETRY
                }
            }
        };
        if settings.has_changed().unwrap_or(false) {
            delay = Duration::ZERO;
        }
    }
}

async fn fetch(
    url: &str,
    limit: usize,
    timeout: Duration,
    mut progress: impl FnMut(usize, Option<u64>),
) -> Result<Vec<u8>> {
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .timeout(timeout)
        .user_agent(concat!("VNT-Remote/", env!("CARGO_PKG_VERSION")))
        .build()?
        .get(url)
        .send()
        .await?
        .error_for_status()?;
    let length = response.content_length();
    ensure!(length.unwrap_or(0) <= limit as u64, "更新文件过大");
    let mut bytes = Vec::with_capacity(length.unwrap_or(0) as usize);
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= limit - bytes.len(), "更新文件过大");
        bytes.extend_from_slice(&chunk);
        progress(bytes.len(), length);
    }
    Ok(bytes)
}

#[cfg(windows)]
fn install(bytes: &[u8]) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use vnt_host::windows::native::wide;
    use windows::{
        core::PCWSTR,
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    let dir = tempfile::Builder::new().prefix("vnt-update-").tempdir()?;
    let setup = dir.path().join("setup.exe");
    std::fs::write(&setup, bytes)?;
    let path: Vec<u16> = setup.as_os_str().encode_wide().chain(Some(0)).collect();
    let verb = wide("open");
    let args = wide("/UPDATE /R /SP- /SILENT /SUPPRESSMSGBOXES /NORESTART");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result.0 as isize > 32,
        "无法运行安装程序，Windows 错误 {}",
        result.0 as isize
    );
    // Setup needs its original source file after this process exits.
    let _ = dir.keep();
    Ok(())
}

#[cfg(target_os = "macos")]
fn install(bytes: &[u8]) -> Result<()> {
    use std::{fs, process::Command};
    let executable = std::env::current_exe()?;
    let bundle = executable
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|s| s == "app"))
        .context("请从应用程序目录启动应用包")?;
    let dir = tempfile::tempdir_in(bundle.parent().context("应用包目录不可用")?)?;
    let archive = dir.path().join("update.tar.gz");
    fs::write(&archive, bytes)?;
    ensure!(
        Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(dir.path())
            .status()?
            .success(),
        "无法解压更新包"
    );
    let next = dir.path().join("vnt-remote.app");
    ensure!(
        next.join("Contents/MacOS/vnt-remote").is_file()
            && Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(&next)
                .status()?
                .success(),
        "更新应用签名无效"
    );
    let old = dir.path().join("previous.app");
    fs::rename(bundle, &old)?;
    let replace = || -> std::io::Result<()> {
        fs::rename(&next, bundle)?;
        Command::new("/bin/sh")
            .args([
                "-c",
                r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open "$2""#,
                "restart",
            ])
            .arg(std::process::id().to_string())
            .arg(bundle)
            .spawn()?;
        Ok(())
    };
    if let Err(error) = replace() {
        let recovery = dir.keep();
        if bundle.exists() {
            fs::rename(bundle, &next)?;
        }
        fs::rename(&old, bundle)
            .with_context(|| format!("恢复应用失败，备份位于 {}", recovery.display()))?;
        return Err(error.into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn install(_: &[u8]) -> Result<()> {
    Err(anyhow::anyhow!("请通过系统软件包管理器更新"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_updates_require_a_new_stable_version_and_matching_platform() {
        let current = Version::new(0, 3, 0);
        for version in ["v0.2.0", "0.3.0", "v0.3.0+2", "v0.4.0-beta.1"] {
            let manifest = Manifest {
                version: version.into(),
                platforms: HashMap::new(),
            };
            assert!(Release::newer(manifest, &current).unwrap().is_none());
        }
        let manifest = Manifest {
            version: "v0.4.0".into(),
            platforms: HashMap::new(),
        };
        assert!(Release::newer(manifest, &current).is_err());
        PublicKey::from_base64(include_str!("../updater.pub").trim()).unwrap();
    }
}

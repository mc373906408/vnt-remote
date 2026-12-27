use serde::Serialize;
#[cfg(target_os = "macos")]
static PERMISSIONS: std::sync::Mutex<Option<(bool, bool)>> = std::sync::Mutex::new(None);
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    platform: &'static str,
    file_clipboard: bool,
    physical_resolution: bool,
    screen_recording: bool,
    accessibility: bool,
}
pub fn platform_info() -> Result<PlatformInfo, String> {
    #[cfg(target_os = "macos")]
    {
        // Check once at startup. Only an explicit permission action refreshes
        // this snapshot; media, focus and host-start events reuse it.
        let mut cached = PERMISSIONS.lock().unwrap();
        let (screen_recording, accessibility) = match *cached {
            Some(value) => value,
            None => {
                let permission = vnt_macos::query(1)?;
                let value = (
                    permission["screenRecording"] == true,
                    permission["accessibility"] == true,
                );
                *cached = Some(value);
                value
            }
        };
        Ok(PlatformInfo {
            platform: "macos",
            file_clipboard: true,
            physical_resolution: false,
            screen_recording,
            accessibility,
        })
    }
    #[cfg(target_os = "linux")]
    {
        Ok(PlatformInfo {
            platform: "linux",
            file_clipboard: false,
            physical_resolution: false,
            screen_recording: !vnt_linux::wayland(),
            accessibility: !vnt_linux::wayland(),
        })
    }
    #[cfg(windows)]
    {
        Ok(PlatformInfo {
            platform: "windows",
            file_clipboard: true,
            physical_resolution: true,
            screen_recording: true,
            accessibility: true,
        })
    }
}
pub fn check_host_permissions(control: bool) -> Result<(), String> {
    // Wayland authorization is scoped to the server and acquired by start_portable.
    #[cfg(target_os = "linux")]
    if vnt_linux::wayland() {
        return Ok(());
    }
    let info = platform_info()?;
    validate_host_permissions(info.screen_recording, info.accessibility, control)
}
fn validate_host_permissions(
    screen: bool,
    accessibility: bool,
    control: bool,
) -> Result<(), String> {
    if !screen {
        return Err("请在系统设置 → 隐私与安全性中授予屏幕录制权限，然后重新打开应用".into());
    }
    if control && !accessibility {
        return Err("请授予辅助功能权限，或关闭「允许控制」以观看模式启动".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub async fn request_platform_permission(permission: String, settings: bool) -> Result<(), String> {
    if !matches!(permission.as_str(), "screenRecording" | "accessibility") {
        return Err("未知权限".into());
    }
    #[cfg(target_os = "macos")]
    {
        // Permission prompts may wait for the user. Keep the UI event loop running.
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            if settings {
                let pane = if permission == "screenRecording" {
                    "ScreenCapture"
                } else {
                    "Accessibility"
                };
                vnt_macos::json(
                    3,
                    &serde_json::json!(format!(
                        "x-apple.systempreferences:com.apple.preference.security?Privacy_{pane}"
                    )),
                )?;
            } else {
                vnt_macos::json(2, &serde_json::json!(permission))?;
            }
            *PERMISSIONS.lock().unwrap() = None;
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())??;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = settings;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_permissions_fail_closed_and_allow_explicit_view_only() {
        assert!(validate_host_permissions(false, true, false).is_err());
        assert!(validate_host_permissions(false, false, true).is_err());
        assert!(validate_host_permissions(true, false, true).is_err());
        assert!(validate_host_permissions(true, false, false).is_ok());
        assert!(validate_host_permissions(true, true, true).is_ok());
    }
}

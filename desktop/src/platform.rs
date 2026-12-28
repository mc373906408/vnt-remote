use serde::Serialize;
#[cfg(target_os = "macos")]
static PERMISSIONS: std::sync::Mutex<Option<Result<PlatformInfo, String>>> =
    std::sync::Mutex::new(None);
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    platform: &'static str,
    file_clipboard: bool,
    physical_resolution: bool,
    pub(super) screen_recording: bool,
    pub(super) accessibility: bool,
    #[cfg(target_os = "macos")]
    accessibility_limited: bool,
    #[cfg(target_os = "macos")]
    pub(super) accessibility_scopes: bool,
}
pub fn platform_info() -> Result<PlatformInfo, String> {
    #[cfg(target_os = "macos")]
    {
        // Checking screen access can take a frame. Only setup or a user-initiated
        // permission action reads the OS. Media and host start reuse the snapshot.
        PERMISSIONS
            .lock()
            .unwrap()
            .get_or_insert_with(read_permissions)
            .clone()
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
        return Err("请在「访问本机」中点「授权屏幕录制」。如系统提示，请重新打开应用。".into());
    }
    if control && !accessibility {
        return Err(
            "请在系统设置中允许 VNT Remote 控制键鼠，或关闭「允许键鼠控制」以观看模式启动。".into(),
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn read_permissions() -> Result<PlatformInfo, String> {
    let permission = vnt_macos::query(1)?;
    Ok(PlatformInfo {
        platform: "macos",
        file_clipboard: true,
        physical_resolution: false,
        screen_recording: permission["screenRecording"] == true,
        accessibility: permission["accessibility"] == true,
        accessibility_limited: permission["accessibilityLimited"] == true,
        accessibility_scopes: permission["accessibilityScopes"] == true,
    })
}

#[cfg(target_os = "macos")]
pub(super) fn refresh_permissions() -> Result<PlatformInfo, String> {
    let snapshot = read_permissions();
    *PERMISSIONS.lock().unwrap() = Some(snapshot.clone());
    snapshot
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Permission {
    ScreenRecording,
    Accessibility,
}

#[cfg(target_os = "macos")]
impl Permission {
    fn granted(self, info: &PlatformInfo) -> bool {
        match self {
            Self::ScreenRecording => info.screen_recording,
            Self::Accessibility => info.accessibility,
        }
    }

    pub(super) fn status(self, info: Option<&PlatformInfo>) -> &'static str {
        match info {
            None => "状态未知",
            Some(info) if self.granted(info) => "已授权",
            Some(info) if matches!(self, Self::Accessibility) && info.accessibility_limited => {
                "仅部分 App"
            }
            Some(_) => "未授权",
        }
    }

    pub(super) fn request_label(self, info: Option<&PlatformInfo>) -> Option<&'static str> {
        let info = info?;
        if self.granted(info) {
            return None;
        }
        match self {
            Self::ScreenRecording => Some("授权屏幕录制"),
            // macOS 27.3 accepts the AX request but suppresses its prompt for
            // ordinary apps. Users grant access in System Settings instead.
            Self::Accessibility if info.accessibility_scopes => None,
            Self::Accessibility => Some("授权键鼠控制"),
        }
    }

    pub(super) async fn request(self) -> Result<String, String> {
        // ScreenCaptureKit can wait for the system prompt. Leave the main loop
        // and the permission snapshot available while the user decides.
        tokio::task::spawn_blocking(move || {
            let key = match self {
                Self::ScreenRecording => "screenRecording",
                Self::Accessibility => "accessibility",
            };
            let result = vnt_macos::json(2, &serde_json::json!(key))?;
            let info = refresh_permissions()?;
            if self.granted(&info) && result["pending"] != true {
                return Ok("权限已生效".into());
            }
            if self == Self::ScreenRecording {
                self.open_settings()?;
                return Ok("请在系统设置中开启 VNT Remote。如系统提示，请重新打开应用。".into());
            }
            // AX displays its prompt asynchronously. Opening System Settings here
            // can cover the prompt before the user can respond to it.
            Ok("请确认系统的键鼠控制请求。若没有弹窗，请点「打开系统设置」。".into())
        })
        .await
        .map_err(|error| error.to_string())?
    }

    pub(super) fn open_settings(self) -> Result<(), String> {
        let pane = match self {
            Self::ScreenRecording => "ScreenCapture",
            Self::Accessibility => "Accessibility",
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?Privacy_{pane}");
        vnt_macos::json(3, &serde_json::json!(url)).map(|_| ())
    }

    pub(super) fn check_after_return(self) -> Result<String, String> {
        let info = refresh_permissions()?;
        if self.granted(&info) {
            return Ok("权限已生效".into());
        }
        Ok(match self {
            Self::ScreenRecording => "屏幕录制尚未生效。若已开启，请退出并重新打开 VNT Remote。",
            Self::Accessibility if info.accessibility_scopes => {
                "请在「系统与 App 保护覆盖」的主列表中添加 vnt-remote，整机控制需在添加时选择「覆盖系统保护」。"
            }
            Self::Accessibility => "请在「隐私与安全性」的「辅助功能」中开启 VNT Remote。",
        }
        .into())
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) enum PermissionCheck {
    #[default]
    Idle,
    Requested(Permission),
    Away(Permission),
}

#[cfg(target_os = "macos")]
impl PermissionCheck {
    // Consume one return from the prompt or Settings. Ordinary window activation
    // never triggers a permission query.
    pub(super) fn on_focus(&mut self, focused: bool, pending: bool) -> Option<Permission> {
        match *self {
            Self::Requested(permission) if !focused => *self = Self::Away(permission),
            Self::Away(permission) if focused && !pending => {
                *self = Self::Idle;
                return Some(permission);
            }
            _ => {}
        }
        None
    }
}

#[cfg(target_os = "macos")]
pub(super) fn reveal_app() -> Result<(), String> {
    vnt_macos::query(12).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn scoped_accessibility_uses_settings_even_with_an_empty_app_list() {
        let mut info = PlatformInfo {
            platform: "macos",
            file_clipboard: true,
            physical_resolution: false,
            screen_recording: true,
            accessibility: false,
            accessibility_limited: false,
            accessibility_scopes: true,
        };
        let control = Permission::Accessibility;
        assert_eq!(control.status(Some(&info)), "未授权");
        assert_eq!(control.request_label(Some(&info)), None);
        info.accessibility_limited = true;
        assert_eq!(control.status(Some(&info)), "仅部分 App");
        assert_eq!(control.request_label(Some(&info)), None);
        info.accessibility_limited = false;
        info.accessibility = true;
        assert_eq!(control.status(Some(&info)), "已授权");
        assert_eq!(control.request_label(Some(&info)), None);
        info.accessibility = false;
        info.accessibility_scopes = false;
        assert!(control.request_label(Some(&info)).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn permission_prompt_rechecks_once_after_return_and_completion() {
        let mut check = PermissionCheck::default();
        assert_eq!(check.on_focus(false, false), None);
        assert_eq!(check.on_focus(true, false), None);
        check = PermissionCheck::Requested(Permission::Accessibility);
        assert_eq!(check.on_focus(true, false), None);
        assert_eq!(check.on_focus(false, true), None);
        assert_eq!(check.on_focus(true, true), None);
        assert_eq!(check.on_focus(true, false), Some(Permission::Accessibility));
        assert_eq!(check.on_focus(false, false), None);
        assert_eq!(check.on_focus(true, false), None);
    }

    #[test]
    fn host_permissions_fail_closed_and_allow_explicit_view_only() {
        assert!(validate_host_permissions(false, true, false).is_err());
        assert!(validate_host_permissions(false, false, true).is_err());
        assert!(validate_host_permissions(true, false, true).is_err());
        assert!(validate_host_permissions(true, false, false).is_ok());
        assert!(validate_host_permissions(true, true, true).is_ok());
    }
}

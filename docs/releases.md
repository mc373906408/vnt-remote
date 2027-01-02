# Release

公开发布仓库和默认目标为 `vnt-dev/vnt-remote`。PR 运行 Checks，iOS 相关变更还运行 iOS packages。推送 `v*` 标签或手动运行 Release 会构建 Windows x64 Inno Setup 安装包、macOS arm64 DMG、Ubuntu 24.04 x64 DEB、三端 C SDK，以及 iOS 未签名设备 IPA 和 Apple Silicon 模拟器 ZIP。iOS 安装与签名要求见 [iOS 客户端](../mobile/ios/README.md)。

## 发布配置

在运行工作流的 GitHub 仓库 Settings → Secrets and variables → Actions 中配置发布目标。

- Secret `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 沿用原有更新签名密钥和密码。工作流把它们传给 `tools/update-signer`，客户端使用 `desktop/updater.pub` 验签。
- 可选 Variable `RELEASE_REPOSITORY` 指定发布仓库，默认 `vnt-dev/vnt-remote`。
- 可选 Variable `ANDROID_RELEASE_REPOSITORY` 指定安卓发布仓库，默认 `vnt-dev/vnt-remote-app`。生成下载表格时查询与桌面端相同的版本标签，仅在对应 Release 已发布且包含 `arm64-v8a` 或 `x86_64` Release APK 时加入下载链接。找不到 Release、仍为草稿或没有 APK 时跳过安卓附件。查询遇到其他错误会让发布流程失败。
- 从私有源码仓库发布到其他仓库时，配置 Secret `RELEASE_TOKEN`，授予目标仓库 Contents 读写权限。在公开仓库自身发布可使用 `GITHUB_TOKEN`。
- 跨仓库发布时，安装包从源码仓库的版本标签构建。发布仓库可以在发布时创建同名标签。目标分支默认使用源码仓库的默认分支名，两边分支不同时用 Variable `RELEASE_COMMITISH` 指定目标仓库已有的分支或提交。

## 发布步骤

1. 将 `package.json` 和 `Cargo.toml` 的 workspace 版本设置为同一个值，并同步 npm 与 Cargo 锁文件中的本项目版本。
2. 提交后创建并推送相同版本标签。手动运行 Release 时填写源码仓库中已有的版本标签。直接在源码仓库发布时，创建草稿前会用 `--verify-tag` 检查远端标签。
3. 工作流验证版本后创建 Draft Release。SemVer 预发布版本会设置 prerelease 和 `latest=false`。Windows 作业上传 `*-windows-x64-setup.exe` 及其签名，macOS 作业上传 `*-macos-arm64.dmg` 和签名的 `*.app.tar.gz` 更新载荷。
4. 桌面和 iOS 附件上传成功后，工作流从 Windows 安装程序和 macOS `.app.tar.gz` 的签名生成 `latest.json`，再在 Release notes 末尾写入安装包、SDK 和 iOS 附件的系统版本、架构、类型和下载链接。iOS 设备 IPA 明确标记为需要自行签名。安卓同标签 Release 已发布并包含目标 APK 时也会加入链接。重跑会替换已有下载表格，并保留表格之外的说明。
5. 检查产物和说明后，在 GitHub 发布草稿。稳定版成为最新发布版本，预发布版本不会取代稳定版本。

## 本地构建

Windows x64 用 `npm run build:installed` 构建 Inno Setup 安装程序，交互安装与应用内静默升级使用同一文件。macOS arm64 用 `npm run build:macos-dmg` 构建 DMG 和更新归档。两个平台在 Release 构建后运行 `npm run package:sdk`。Ubuntu 24.04 x64 用 `bash scripts/package-linux.sh` 构建 DEB 和 SDK。SDK 打包时编译示例并核对实际加载的动态库版本。[macOS 授权](macos.md) · [SDK 集成](../sdk/README.md)

## 升级应用

Windows 安装版可在设置的关于页面启用“空闲时自动安装稳定版更新”。开关默认关闭，选择保存在当前用户的本机偏好中。开启后在主窗口初始化和每隔六小时时检查稳定版。存在主控窗口或被控会话时推迟一分钟。下载后先验签，再检查会话并交给 Windows 安装程序。Windows 可能要求确认管理员授权。关闭开关后，已验签的下载仍可手动安装。

更新源使用发布仓库最新稳定版的 `latest.json`。开发机新编译的安装程序和预发布标签需要单独分发。检查或下载失败后等待三十分钟再试，安装启动失败时保留手动重试入口。

Windows 安装版和 macOS 可在设置页检查、下载并安装更新。Windows updater 静默启动同一个 Inno Setup 安装程序；macOS updater 验签后替换当前 `.app`。从[发布页](https://github.com/vnt-dev/vnt-remote/releases)也可手动下载 Windows 安装包或 macOS DMG。主控端与被控端都应升级到同一版本。

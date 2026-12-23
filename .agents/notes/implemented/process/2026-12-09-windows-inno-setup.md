# Agent Note: Windows 安装包切换到 Inno Setup

Status: implemented

## Problem

Windows 安装包由 Tauri 的 NSIS bundler 生成，服务停止、安装、卸载和自定义路径风险提示都写在 NSIS hooks 中。直接更换安装器会丢失这些服务生命周期边界；Tauri 更新器还会把 `.exe` 更新包按 NSIS 参数启动，因此普通 Inno 安装器不能直接替代已有签名更新包。

## Decision

Windows 安装构建使用 `tauri build --no-bundle` 编译应用，再由 `scripts/package-inno.mjs` 暂存主程序、`vnt-service.exe`、原生 DLL 和许可证，并用 `src-tauri/installer/vnt-remote.iss` 编译两个 Inno Setup 包：供用户下载的交互式安装包，以及供应用内更新使用的静默更新包。两者使用相同的 per-machine 目录和服务生命周期代码；交互式安装保留 Program Files 外目录风险确认，静默更新沿用登记的安装目录。安装器升级旧 NSIS 版时读取原安装目录，安装成功后移除旧 NSIS 卸载程序和注册项。

应用二进制保留 Tauri 的通用 bundle 标记，发布清单仅使用 `windows-x86_64`。Tauri 更新器对 `.exe` 固定采用 NSIS 启动参数；静默 Inno 包接受这些额外参数，并在收到 `/R` 时以原用户身份重启应用。已安装的旧 NSIS 版会先查找 `windows-x86_64-nsis`，找不到时回退通用 Windows 目标，因此可以从此清单迁移到 Inno 包。更新包由 `tauri signer sign --app-version` 签名，`scripts/generate-updater-manifest.mjs` 写入签名和下载 URL。

签名更新包先以调用用户身份启动。兼容旧 Tauri 参数的入口用 Inno 的 `/ALLUSERS /VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 启动同一程序，并传递 `/UPDATE` 和 `/R`。安装只在管理员安装模式与静默模式同时满足时继续，提权发生在执行安装的进程。Inno 的 `[Setup]` 不提供 `SilentInstall` 指令。Checks 和 Release 使用 runner 自带的 ISCC，缺失时安装固定版本 6.4.3。旧客户端参数见[Tauri 更新器源码](https://github.com/tauri-apps/plugins-workspace/blob/v2/plugins/updater/src/updater.rs)。

## 关联笔记审计

- [自有仓库手动 Checks](2026-12-07-manual-checks.md)：部分重叠。该笔记持有 Checks 的触发方式和验证身份；本篇增加 Inno 脚本的 Windows 编译检查，不改变其触发规则。
- [Windows SDK 工具顺序](../bug-fix/2026-12-07-windows-sdk-tool-order.md)：部分重叠。该笔记持有 MSVC 与 MSYS2 工具搜索顺序；本篇只增加安装器编译和打包流程。
- [Windows 媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)：部分重叠。该笔记持有运行库与许可证必须进入安装包的要求；本篇沿用这一文件集合并更换打包器。
- [Windows 原生包历史验证](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)和 `docs/low-latency.md`：保留历史 NSIS 包的哈希及解包记录，不将旧测试结果改写成 Inno 验收。
- [Release 仅发布安装包和 DMG](2026-12-22-release-installers-only.md)：部分取代本篇双 Inno 包、签名清单和应用内更新决定；交互式安装、服务生命周期和旧 NSIS 迁移事实仍适用。
- [Windows 与 macOS 应用内签名更新](2026-12-22-signed-in-app-updates.md)：部分取代双安装器决定，单个 setup.exe 同时支持交互安装与 updater 静默安装。
- 其余活跃笔记没有 Windows 安装器或更新包格式决策；本篇不取代其他运行时行为记录。

## Alternatives considered

- **保留 Tauri NSIS 包** — 现有服务 hooks 和 Tauri 更新路径已经配套，改动量最小；用户要求直接替换 NSIS，因此不保留该格式。
- **改用 Tauri WiX MSI** — Tauri 更新器原生识别 MSI，可沿用其更新安装参数；它不满足指定的 Inno Setup 格式，服务安装和升级 hooks 也需要迁移到 WiX 自定义动作。
- **关闭 Windows 应用内更新** — 只发布交互式 Inno 安装包即可避免更新器格式适配；这会移除已文档化的安装版检查、下载和安装更新流程，因此采用签名静默 Inno 更新包。
- 在新版客户端中配置 Inno 静默参数可以省去更新入口的一次启动。此前发布的客户端已固化 NSIS 参数，签名更新包自身兼容这些客户端。

## Consequences

- **收益**：Windows 发布不再生成 NSIS 包；安装版仍通过签名更新包保留应用内更新，服务安装、升级、卸载和自定义目录提示集中在 Inno 脚本中。旧 NSIS 安装版可用通用清单目标升级并清除旧卸载登记。
- **代价与上限**：构建流程必须手动暂存 Tauri bundler 原先收集的 sidecar、DLL 和许可证，并编译交互与静默两个安装包。静默更新多一次进程启动，安装成功后的重启取决于 Tauri 是否传入 `/R`。Windows CI 编译两个脚本变体，安装、升级、卸载和服务恢复需实际 Windows 安装包验收。

## Verification

`scripts/package-inno.test.mjs` 验证暂存文件、服务改名、DLL 和各组许可证，并检查应用保留唯一通用 bundle 标记；`scripts/generate-updater-manifest.test.mjs` 验证清单目标、签名和 URL；发布说明测试确保下载表只选交互式 Inno 包。Windows Checks 用占位 payload 编译交互和静默两个 `.iss` 变体。104 测试机以独立的 Inno Setup 6.4.3 复现此编译步骤，两种 `0.2.0-beta.3` 文件均生成。安装、升级和卸载另需用真实应用 payload 验证。

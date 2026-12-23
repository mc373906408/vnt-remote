# Agent Note: Windows 与 macOS 应用内签名更新

Status: implemented

## Problem

Windows 应用内更新和 macOS 应用更新都需要客户端可验证的签名载荷。应用发布页使用 Windows Inno Setup 安装包和 macOS DMG；Tauri updater 在 Windows 以安装程序参数启动 `.exe`，在 macOS 以 `.app.tar.gz` 替换应用。把应用内更新关闭会丢失两端已有的设置页升级能力。

## Decision

Windows 发布只构建一个 `*-windows-x64-setup.exe`。Inno Setup 通过 `/UPDATE` 区分 Tauri updater 启动和交互安装。updater 启动时安装程序重新以管理员模式和静默选项运行，并转发 `/R`；普通启动显示安装向导。发布流程为同一个安装包签名，通用 Windows updater 清单指向这个安装包。

macOS Release 同时发布用户下载的 DMG 和 updater 使用的 `*-macos-arm64.app.tar.gz`。归档包含完成运行库暂存和代码签名的 `.app`，Tauri updater 私钥为归档签名，清单平台标识为 `darwin-aarch64`。设置页在 Windows 安装版和 macOS 中都提供检查、下载与安装流程，Mac 安装步骤替换当前应用包。

Release job 等 Windows 与 macOS 载荷都上传后，用两个签名生成 `latest.json`。下载表只列 Windows setup、macOS DMG 和 Android APK，updater 载荷与签名不作为安装类型展示。

## 关联笔记审计

- [Release 仅发布安装包和 DMG](2026-12-22-release-installers-only.md)：部分取代。本篇保留安装包和 DMG 作为用户下载项，恢复应用内更新所需的签名元数据和 macOS 归档。
- [Windows Inno 安装器原生管理员提权](../bug-fix/2026-12-23-windows-inno-elevation.md)：部分取代。本篇保留单一 setup、/UPDATE、/R 和签名清单决定，提权实现改由 Inno Setup 的管理员 manifest 完成，不再由安装器脚本重新启动自身。
- [Windows Inno Setup](2026-12-09-windows-inno-setup.md)：部分取代。本篇用一个双模式 setup 安装程序替代单独的静默 update.exe；服务升级、重启与旧 NSIS 迁移事实仍适用。
- [macOS 拖拽安装 DMG](2026-12-09-macos-dmg.md)：部分扩展。本篇保留 DMG 下载和签名流程，增加 updater 需要的 app 归档。
- [发布工作流与下载链接加固](2026-12-13-release-workflow-hardening.md)：部分重叠。该篇继续持有标签和规范下载 URL 规则，本篇将签名载荷写入 updater 清单，并保留安装包下载表的筛选范围。
- 其余活跃笔记没有跨平台 updater 载荷或双模式安装器决策。

## Alternatives considered

- 两个平台都只提供 DMG 或 setup 并让用户手动替换，可以取消签名 updater 载荷；这会移除已有应用内更新能力，因此保留签名更新。
- Windows 继续构建独立 update.exe，Tauri updater 可直接使用已有的静默 Inno 模式；这会为同一 Windows 版本维护两份安装器，因此 setup.exe 同时处理交互与 updater 启动。
- macOS 让 Tauri updater 下载 DMG，可以复用用户下载包；Tauri 的 macOS updater 解包格式是 `.app.tar.gz`，因此 Release 保留 DMG 并额外上传签名归档。

## Consequences

Windows 只有一个安装程序文件，手动安装和应用内更新共用同一载荷。macOS 用户可继续从 DMG 安装，也可在应用内更新。两端发布都依赖 Tauri updater 私钥和密码，Release 还要提供可公开下载的签名更新载荷与 `latest.json`。Windows 安装会触发 UAC 服务升级；macOS updater 会退出应用并替换 `.app`。

## Verification

updater manifest 单元测试覆盖 Windows setup 和 macOS app archive 两个平台、标签与仓库校验以及签名必填。应用更新单测覆盖 Windows 安装版、macOS app bundle、下载进度、签名失败和安装 handoff。Inno Setup 使用同一个脚本编译单一 setup 文件，实际编译需由 Windows Checks 执行。macOS 发布构建在配置 Tauri signing secrets 时生成并签名 `.app.tar.gz`，本机无发布私钥时只验证 DMG 打包。

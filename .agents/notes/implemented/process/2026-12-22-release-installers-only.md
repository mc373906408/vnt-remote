# Agent Note: Release 仅发布安装包和 DMG

Status: implemented

## Problem

桌面发布产物需要和应用中提供的升级入口保持一致。Windows 静默更新程序依赖签名附件和 `latest.json`，便携 ZIP 也依赖独立的打包流程；只停止上传会让应用更新入口继续查找旧清单和旧附件。

## Decision

Release workflow 只构建并上传 Windows 交互式 Inno Setup 安装包与 macOS arm64 DMG。Windows update.exe、签名文件、更新清单和 Windows/macOS 免安装 ZIP 都不进入发布构建。下载表只从 Windows 安装包、macOS DMG 和已发布的 Android APK 中生成链接。

Windows 应用不加载 Tauri updater 插件。设置页通过发布页链接提供手动升级入口，Windows 用户运行新版安装包，macOS 用户从新版 DMG 替换应用。非安装运行时代码继续支持开发模式和已存在的免安装应用。

Windows 安装包继续使用同一套 Inno Setup 服务安装与升级钩子。macOS 打包继续暂存运行库和许可证、签名应用并验证 DMG。

## 关联笔记审计

- [Windows Inno Setup](2026-12-09-windows-inno-setup.md)：部分取代。本篇替代双安装包和签名应用内更新决定，交互式安装、服务生命周期和 NSIS 迁移事实仍适用。
- [macOS 拖拽安装 DMG](2026-12-09-macos-dmg.md)：部分取代。本篇替代 ZIP 发布决定，DMG 签名、内容和错误清理约束仍适用。
- [自有仓库手动 Checks](2026-12-07-manual-checks.md)：部分重叠。该篇继续持有工作流触发和结果归属，本篇确定 macOS CI 与桌面 Release 的附件集合。
- [发布工作流与下载链接加固](2026-12-13-release-workflow-hardening.md)：部分重叠。该篇继续持有标签、仓库和规范下载 URL 规则，本篇限定参与 URL 生成的桌面附件。
- [Windows 与 macOS 应用内签名更新](2026-12-22-signed-in-app-updates.md)：部分取代。本篇保留 setup 和 DMG 用户下载项，应用内更新载荷、签名和清单由该篇恢复。
- 其余活跃笔记没有相同的桌面发布产物决策。

## Alternatives considered

- 保留静默更新程序和便携包构建、只从 Release 上传列表中删掉附件，可以少改脚本并继续在 CI 生成完整包；静默更新器会缺少对应签名附件和清单，且无用途的便携 ZIP 仍占用构建时间，因此不采用。
- 保留应用内更新界面并让它继续请求旧清单，可以少改客户端；新版本发布不会再更新该清单，界面可能显示旧版本或重复提供过期更新，因此设置页改为打开发布页。

## Consequences

Release 只保留 Windows 安装包和 macOS DMG，不需要 updater 签名密钥或生成更新清单。Windows 与 macOS 用户通过发布页手动升级，旧客户端无法通过新发布自动取得版本，仍可下载并运行新版 Windows 安装包完成升级。已有免安装客户端仍可运行，项目不再提供其新发布压缩包。

## Verification

`npm test` 的 155 项测试通过。`npm run build`、`npm run format:check`、修改文件的 ESLint、`cargo fmt --all -- --check`、`cargo check -p vnt-remote --locked` 和 `cargo test -p vnt-host --locked -- --test-threads=1` 通过。Apple Silicon 本机构建入口 `npm run build:macos-dmg` 生成并验证 `target/release/bundle/dmg/vnt-remote-0.2.0-beta.7-macos-arm64.dmg`。Windows Inno Setup 编译已改为单一安装包，尚未在本机 Windows runner 执行。全量 ESLint 受仓库现有 `.tmp` 多个 TypeScript 配置目录影响，修改文件的定向 ESLint 检查通过。

笔记树、笔记格式和归档校验通过。

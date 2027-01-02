# Agent Note: iOS 设备与模拟器的独立发布附件

Status: implemented

## Problem

0.4.0 已包含共享移动界面、iOS C ABI 和原生媒体适配，但桌面发布流程只上传三个桌面平台，iOS 工程还使用 QA 应用标识。用户在合并核心与 Android 正式 PR 后要求公开正式版并增加 iOS 端。现有 Mac 和 GitHub 没有 Apple 签名身份或设备描述文件，需要可追溯的 iOS 构建，同时让使用者知道安装条件。

## Decision

`package-ios.py` 在 Apple Silicon Mac 重新构建共享离线资源，再通过同一份 Xcode 工程的 Release 配置构建 arm64 设备与 arm64 模拟器。设备输出 `Payload/VNTRemote.app` 结构的未签名 IPA，模拟器输出带本地临时签名的应用 ZIP。设备附件名与下载表明确标记未签名及需要自行签名。源码提交、Xcode、应用版本、Mach-O 平台、签名状态和 SHA-256 与附件一同提供。

Release 使用 `com.rustvnt.remote` 和“VNT Remote”；Debug 保留 `com.rustvnt.remote.sharedqa` 和 QA 名称，沿用已有模拟器回归身份。Info.plist 的身份和版本由 Xcode 配置展开，`build-ios.sh` 也使用同一个 Xcode 构建入口，避免直接复制未展开的属性或生成缺失 Keychain 权限的模拟器包。

打包检查版本、应用标识、设备族、目标架构、Mach-O 平台和共享界面摘要，拒绝测试应用、测试插件和设备描述文件进入包；归档检查 CRC 与可执行权限。模拟器额外验证代码签名。`ios.yml` 为相关 PR 生成 Actions 附件，主 Release 调用同一流程上传 iOS 附件并生成下载表。构建设备 SDK 与模拟器不代表实体设备验收。

## 关联笔记审计

[共享移动架构](../architecture/2026-12-30-shared-mobile.md)部分重叠，继续持有 Rust 核心、Dioxus 离线界面及平台媒体边界，本篇持有 iOS 发布身份与附件契约。[应用内签名更新](2026-12-22-signed-in-app-updates.md)部分重叠，继续持有桌面安装包签名和更新清单，本篇不改变其验签边界。[发布流程加固](2026-12-13-release-workflow-hardening.md)部分重叠，继续持有版本校验与共享草稿；[默认发布目标](2026-12-12-release-target-default-branch.md)继续持有跨仓库发布规则。[跨平台验收](../testing/2026-12-28-cross-platform.md)继续保留模拟器、设备 SDK 和真机之间的证据边界。[UU 调研](../architecture/2026-12-08-uulan-research.md)涉及媒体路线，与本次 iOS 发布附件无关。活跃提案中没有同一 iOS 附件决定，仓库没有 rejected 目录。

## Alternatives considered

- 直接使用 App Store / TestFlight：它提供正式 Apple 分发与设备安装体验，但当前环境没有 Apple 发行身份与描述文件，不能把未签名设备构建描述为这种分发。后续配置这些外部条件后可以增加独立发行步骤。
- 只上传既有 QA 模拟器包：能复用历史构建，但没有设备目标与正式应用身份，且不能绑定本轮源码，不满足新增 iOS 下载的要求。

## Consequences

iOS 与桌面、Android 一起具有可下载且可核对来源的构建入口，Release 与 Debug 不会覆盖彼此的应用数据。CI 增加一个 Mac 构建作业。设备 IPA 需要使用者自行签名；Apple 正式发行和实体设备视频、触摸、键盘、恢复仍分别待完成，不能从打包通过推断。

## Verification

GitHub 的 `53149633073` 在 Xcode 26.6 完成 Rust Release 编译后，因 `lipo -verify_arch` 的参数顺序失败：该选项接收后续架构参数，末尾的静态库路径被识别为未知架构。`build-ios-core.sh` 将输入库放在选项之前，使用 `lipo <输入库> -verify_arch <架构列表>`；继续校验 Xcode 请求的架构，不放宽检查。Mac 上使用真实 `/usr/bin/xcrun` 对设备和模拟器 arm64 库分别验证：要求 arm64 均退出 0，要求缺失的 x86_64 均退出 1。回归和后续 CI 证据保存在 `target/verify040/release040/ci-fix/`。

Mac 的两个 Release 目标均构建成功。设备与模拟器归档检查及签名边界验证通过，传回后的独立离线核对也通过；`target/verify040/release040/ios544-result.json` 与 `ios-assets-verified.json` 保留完整结果。Linux 100 的下载表 13 项回归、定向 lint、格式、Shell 与 Python 静态检查通过。GitHub 首轮 Mac 托管作业因 arm64 runner 容量不足而未启动并取消，不能计入构建通过；实际产品验证来自本轮 Mac 构建机。两仓库末次笔记门禁结果保存在 `target/verify040/release040/notes-final.json`。

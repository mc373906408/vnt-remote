# Agent Note: 自有仓库可手动运行完整 Checks

Status: implemented

## Problem

上游 PR 的 fork 工作流需要维护者批准，`action_required` 状态没有启动任何检查任务。自有仓库已启用 Actions，但 Checks 只监听 `pull_request`，推送修复不能在那里直接启动同一套检查，导致 Windows 原生构建结果依赖上游审批。

## Decision

Checks 同时监听 `pull_request` 和 `workflow_dispatch`。PR 覆盖 Windows、macOS 与 Linux。手动入口可指定分支，按 `platform` 选择单个平台或全部。Apple Silicon 默认用 `macos-26`，手动检查也可指定 `macos_runner=macos-15`。两个镜像都检查 arm64，按 macOS 14 部署目标构建，并验证解包后的 SDK、签名和 C++ 示例版本。

[Release](../../../../.github/workflows/release.yml) 与 PR 默认使用同一版 Apple Silicon 镜像。旧标签的任务重跑时仍会使用原工作流。需更换镜像时，手动选择包含新工作流的分支，`tag` 填原有的版本标签。所有构建步骤从该标签检出源码。核验时分别记录工作流提交、标签对应的提交和实际运行器，重新核对草稿中的安装包、SDK 和[更新签名](2026-12-22-signed-in-app-updates.md)。

手动指定 `macos_runner=macos-15-intel` 时，在 Intel Mac 上运行原生会话测试，交叉编译 Apple Silicon 应用、依赖和 SDK。每个库和示例均须通过架构与代码签名检查，示例还须链接包内的动态库。Intel 机器无法运行这些 ARM64 目标文件，Rust 测试和示例加载版本的验收留给 ARM64 运行器。[macOS 打包](2026-12-09-macos-dmg.md)

```sh
gh workflow run check.yml --repo mc373906408/vnt-remote --ref master
```

每次运行以实际 `headSha` 标识待验证代码。手动运行检查、测试和 macOS DMG 构建，不调用 Release 工作流。自有仓库的结果用于验证同一提交；上游 PR 的检查仍由上游自己的事件与权限控制。

共享移动界面的 `crates/vnt-mobile-ui/assets/**/*.js` 在浏览器环境运行。ESLint 仅对这组文件声明实际使用的只读浏览器全局对象，Node 测试脚本继续使用独立的 Node 配置，`no-undef` 和 `no-unused-vars` 均保留。该作用域避免把 WebView 的 `window`、DOM 和观察器误判为未定义名称，同时继续检查错误拼写及未使用的测试变量。

## 关联笔记审计

- [Windows SDK 工具顺序](../bug-fix/2026-12-07-windows-sdk-tool-order.md)、[SVT 原生构建历史快照](../../archived/bug-fix/2026-12-07-svt-release-build.md)：部分重叠，保留各自构建失败证据；SVT 的当前移除边界见[AV1 软件编码移除](../simplification/2026-12-12-remove-av1-software-encoder.md)。本篇只持有 Checks 的触发与结果归属。
- [原生后端](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)：部分重叠，继续持有硬件测试与普通 CI 的边界；增加触发方式不增加设备验收范围。
- [macOS DMG 打包](2026-12-09-macos-dmg.md)记录 macOS DMG 封装流程；当前 Release 附件集合见[Release 仅发布安装包和 DMG](2026-12-22-release-installers-only.md)。
- 其余活跃笔记持有运行时行为，没有相同触发策略；没有相关 rejected 或 archived 记录。

## Alternatives considered

- 固定同一系统镜像便于复现工具链。托管 ARM64 容量不足时，任务可能在取得机器前终止。手动切换到另一版 Apple Silicon 镜像可以继续核对目标架构、系统部署版本和打包流程。两种镜像的测试记录需注明实际运行环境。

- 在自有仓库另开 PR：无需修改触发器，但为了验证当前默认分支需要额外维护分支和 PR，日后每次重复验证也增加操作。
- 每次 push 自动检查：省去手动启动，但完整原生依赖编译和双平台构建会在每次推送时运行；当前按需验证使用手动入口，已有 PR 自动检查继续有效。

## Testing

0.4.0 首次 [PR Checks 53138259044](https://github.com/vnt-dev/vnt-remote/actions/runs/53138259044) 的 macOS 作业在 lint 阶段报告 23 项错误：22 项来自共享移动脚本的浏览器全局对象，另 1 项为 Web 回归夹具未使用的解构变量。Linux 100 的隔离副本修正文件环境及移除该绑定，并按项目现有格式工具整理 17 个文件后，lint、Prettier 检查、38 项脚本测试和 cargo fmt 检查均通过；归档内容与封印未改动。后续上游检查仍按实际提交和工作流分别记录，原始失败不计作 Mac 新包运行结果。

2026-12-28，[PR 检查](https://github.com/vnt-dev/vnt-remote/actions/runs/52283950796/job/161690702445)和[标签发布](https://github.com/vnt-dev/vnt-remote/actions/runs/52280961047/job/161681035812)的 `macos-15` 作业均在等待 15 分钟后取消。两者都没有运行器名称或执行步骤，GitHub 注释显示 ARM64 容量不足。相同 PR 提交的[手动检查](https://github.com/mc373906408/vnt-remote/actions/runs/52284113269/job/161691264522)在 `macos-26` 获得机器并进入编译。运行器分配与测试结果分开核对。

手动执行后核对 `event`、`headSha`、运行器标签和所选平台的实际步骤。Windows 的[原位升级](2026-12-22-signed-in-app-updates.md)只在手动任务的干净托管环境执行。Linux 用打包后的 SDK 运行 X11 集成用例。macOS 的 [Checks 52162208555](https://github.com/mc373906408/vnt-remote/actions/runs/52162208555) 在 15 分钟内未获分配，运行器注释记录了 ARM64 容量不足。

首次手动运行 [Checks 47828314754](https://github.com/mc373906408/vnt-remote/actions/runs/47828314754) 对应提交 `8972d115552dd1c5363bd479ae0b5cdfe35d0023`，事件为 `workflow_dispatch`。Windows 执行到工作区测试，暴露的 [DLL 加载问题](../bug-fix/2026-12-07-windows-cargo-runtime.md)独立修复；macOS 未分配到 runner，15 分钟后取消，注释明确报告 arm64 容量不足。这些结果证明手动触发有效，不代表双平台已通过。

## Consequences

自有仓库可以先验证修复，减少对上游审批时间的依赖，并在同一个 Checks 入口查看日志和产物。代价是手动运行需要用户选择分支，且结果不会自动替代上游 PR 的检查；引用通过结果时必须保留仓库、运行链接与提交身份。

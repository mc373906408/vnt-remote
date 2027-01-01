# Agent Note: Wayland 独占切换交接原屏采集授权

Status: implemented

## Problem

统一被控先通过 Portal 授权原屏，再由已连接的 C SDK 请求独占虚拟屏。保留原屏采集并禁用对应输出时，Mutter 46.2 发生段错误。只创建虚拟源的直接平台探针没有覆盖两份授权同时存在的路径，不能证明完整被控会话可用。

`target/verify040/windows-clean34/wayland117-evidence/attempt113/` 保留首次通过原生授权后失败的结果。`attempt116/mutter.log` 在相同源码和 SDK 下再次复现，调试器记录 `SIGSEGV`，主线程位于 `meta_monitor_mode_foreach_crtc`，调用链包含 GLib 信号和 Clutter 回调。现场 `mutter`、`libmutter-14-0` 的版本为 `46.2-1ubuntu0.24.04.18`。此证据覆盖隔离的无头 Mutter，不能直接推定所有实体 GNOME 桌面均以同样方式崩溃。同批 `attempt117/` 的扩展模式通过，但未覆盖独占交接。

## Decision

由 `portal/primary.rs` 保持统一被控的授权对象稳定，内部原屏会话可替换。独占模式在改动原输出前完成资源交接，恢复原布局后重新取得有效的原屏采集。原屏会话的受控结束与用户真正撤销授权分别处理，因为继续保留原屏采集并禁用对应输出已在统一入口触发 Mutter 崩溃。

虚拟源实际出图后，`Handoff::begin` 将被控授权绑定到该源，再通过明确的关闭请求和回执结束原屏 Portal 会话；确认关闭后才变更布局。关闭回执最多等待 10 秒。布局恢复后先关闭虚拟源，再以原有控制和剪贴板请求参数恢复原屏，授权请求最多等待 60 秒。Portal 的 `Application` 级恢复凭证只保存在内存。

状态按 `Desktop → Virtual → Restoring → Desktop` 流转，每次替换递增代次。旧会话的迟到撤销通知不能关闭新会话。当前虚拟源失效、原屏关闭失败、恢复被拒绝、超时、任务取消或被控退出都终止共享；未完成交接对象的析构按失败处理。恢复仍由 Portal 决定，系统可以再次要求用户确认。

组合 RemoteDesktop 与 ScreenCast 授权时，持久化和恢复参数只传给 RemoteDesktop 的 `SelectDevices`；它所关联的 ScreenCast `SelectSources` 使用 `DoNot`。独立 ScreenCast 授权才在该接口请求 `Application`。GNOME Portal 拒绝组合会话同时向两个接口传持久化参数，初次失败回执保存在 `attempt118/first-attempt/`。虚拟源始终不请求持久化。

用户关闭共享、Portal 拒绝恢复、虚拟源被移除或授权失效时，终止对应共享并复位输入。`Session.Closed` 和源移除监听仍生效，只排除明确交接完成后旧代次的结束通知。恢复凭证只在实际授予的范围内使用，拒绝和再次确认继续经过原生 Portal。

## 关联笔记审计

[Linux 图形会话](../architecture/2026-12-27-linux-desktop.md)规定实际授权源撤销即停止共享，其安全理由继续适用；本文补充受控交接与真实撤销的区分，两篇互链。[虚拟屏架构](../architecture/2026-12-28-virtual-display.md)规定先出图、再切布局，以及恢复后释放虚拟源，本文补充统一入口持有原屏授权时的生命周期。[显示断线期限](2026-12-30-display-control-recovery-deadline.md)管理失联后的 15 秒窗口，与采集交接相互独立。[跨平台验证](../testing/2026-12-28-cross-platform.md)收录本次通过和失败证据。其余命中的 GPU 编码输入笔记无此授权状态约束，保持独立。

## Investigation

`vnt-linux::portal::wait_for_removed_source` 撤销失效源所属的授权，统一被控监听授权后停止服务。Mutter 官方 46.2 的 `meta-screen-cast-monitor-stream.c::on_monitors_changed` 在原输出不再具备逻辑显示器时关闭流。因此只暂停取帧不能证明交接成立，还必须覆盖 Portal 会话结束与被控监听的关系。该源码用于定位；现场发行版包含补丁，修复以原生复测为准。

完整 GNOME Shell 对照环境的 `attempt114/` 缺少系统 D-Bus，`attempt115/` 增加专用系统总线后仍因 `org.freedesktop.login1` 无法启动而在产品被控启动前退出。两组均不作为独占模式的产品通过或失败结果。

## Alternatives considered

继续保留原屏采集、直接禁用原输出，能沿用现有授权和恢复路径，但已在统一入口两次触发 Mutter 崩溃，不能把直接平台探针的成功用于放行。

只暂停 PipeWire 流，可能保留 Portal 授权并减少再次确认，但不能独立解决合成器关闭失活输出的流，以及被控随原授权结束而停止的问题。当前采用明确关闭回执与授权替换，不把暂停返回成功当成交接成立。

直接关闭原屏授权后重新请求，边界明确，但会触发原来的被控撤销监听，也可能出现新的 Portal 确认。现实现把关闭与稳定授权对象、代次、拒绝处理及恢复凭证结合，保留系统的再次确认。

关闭独占入口可以暂时避开崩溃，却没有完成计划中的独占切换与恢复，不能作为本项完成的替代。

## Testing

`target/verify040/windows-clean34/linux120-sdk-verify.log` 记录 Linux 模块 9 项通过、0 失败，包含 6 项交接回归：明确关闭回执、交接中的真实撤销、回执丢失、任务取消、普通撤销，以及被控退出后禁止恢复。完整 Linux 主机库串行回归在 `linux120-build.log` 中为 107 项通过、0 失败、6 项忽略。Rust 格式检查通过。

`wayland120-evidence/attempt118/` 与 `attempt119/` 保存首轮修复后的独占异常恢复及同连接往返结果。新交付 SDK 的 `attempt121/result.json` 在同一连接完成原屏 1280×720、独占屏 1920×1080、原屏 1280×720 的往返，流 1 的代次依次为 2、5、8；每段各有两张独立时间戳画面，帧租约归零，断开与引擎销毁均返回 0。原生拓扑逐项恢复，被控保持运行。

新 SDK 的 `attempt122/result.json` 先取得原屏和独占屏画面，原生查询确认仅虚拟屏承载桌面，Mutter 继续运行。客户端强退后，`timing.json` 分离出控制失联检测 9.974624 秒、重连窗口 15.001396 秒，以及窗口到期后 0.058108 秒内原生查询确认恢复的上界。122 次采样和原始日志可复核，上界计入查询耗时。这些结果覆盖无头 Mutter 46.2、真实 Portal 与 PipeWire，不构成持续帧率或物理呈现证据。

`linux120-build-result.json` 和 `linux120-artifacts.json` 确认 Release 构建、DEB 与 SDK 重打包成功，350 项源码输入在工作区与编译目录一致，包内主程序、SDK 动态库、头文件及示例均匹配。解包后 ABI 1、五个导出接口、公开 CMake 示例重编和 `sdk-x11` 通过。两项新原生复测的 SDK 哈希均匹配新包。

`wayland120-evidence/manifest.json` 的 73 份证据大小及 SHA-256 全部通过复核，`cleanup.json` 确认四组主运行器均终止且无残留测试进程。`delivery120-verified.json` 另核对三平台六份桌面交付物；本次相对上一批源码仅改变 Linux 条件依赖中的三个文件，Windows 与 macOS 保留其已核验的 105 批交付物和各自安装级验收边界。

## Consequences

统一被控可以在保留连接的同时替换采集授权，并保持实际撤销时停止共享的边界。代价是交接增加关闭回执、代次和取消处理，恢复原屏可能出现新的 Portal 确认；等待期间不能以失效缓存视为恢复成功。持久化令牌由 Portal 决定是否返回和接受，不能自动恢复已拒绝的权限。

当前结果覆盖隔离的无头 Mutter 46.2。完整 GNOME 登录会话、实体显示器呈现、休眠、热插拔及物理恢复耗时仍需分别验收；静态桌面产生的少量画面不构成持续帧率证据。

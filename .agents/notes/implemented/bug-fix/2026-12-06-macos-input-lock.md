# Agent Note: 输入归属检查在连接锁外查询 AppKit

Status: implemented

## Problem

完整 macOS 应用进入全屏后停止响应，解码继续但画面提交停止。输入命令的 `claim` 持有 `AppState.client` 时调用 `window.is_focused()`；后台调用会同步等待 AppKit。AppKit 同时处理 `video_viewport` 并等待同一连接锁，形成循环等待。只调用渲染器的窗口回归绕过了视口命令的连接校验，无法覆盖这个问题。

## Decision

输入命令在取得连接锁之前查询原生窗口焦点，再在锁内检查会话、控制通道、屏幕归属、代次及输入拥有者。需要异步交接屏幕时，继续在交接完成后重新检查焦点和当前会话。调用者仍持有原有输入 lane，保持同一连接的输入顺序。

同步等待 AppKit 的原生窗口查询不进入应用连接锁的临界区。焦点是查询时的快照，操作系统事件可能随后改变它；会话身份及屏幕归属仍在发送前复核，不用焦点快照代替这些校验。

## 关联笔记审计

按输入、焦点、连接锁、全屏和关闭检索活跃笔记：

- [输入与光标](../feature/2026-12-05-uu-input-cursor.md)：部分重叠，继续持有输入顺序、代次及租约契约，本篇补充 AppKit 与连接锁的线程边界。
- [窗口关闭生命周期](2026-12-06-macos-window-close.md)：部分重叠，同样要求 AppKit 继续响应；关闭后台清理与输入查询的锁循环是两条独立修复路径。
- [三张 drawable](2026-12-06-metal-drawable-pool.md)、[呈现通知](2026-12-06-metal-present-pacing.md)：与本次锁顺序无关，显示端资源和节流决定保持各自归属。
- [连接反馈](../architecture/2026-12-05-uu-network-control.md)：不改变反馈协议；无首个 Pong 时 RTT 可为空，相关并行测试按实际协议检查最终取得测量值。

## Alternatives considered

- 持有连接锁查询焦点：会话状态与查询调用看似处于同一个临界区，但焦点由 AppKit 管理，连接锁无法使其原子化，反而与主线程视口命令形成锁循环。
- 将视口命令整体搬到后台：可减少 AppKit 上的竞争，但其他同步命令仍需要连接锁，无法建立原生查询不持锁的通用约束。
- 在锁外查询，再校验当前会话和发送目标：保持现有命令与输入 lane，消除已复现的等待环，采用此方案。

## Testing

`macos_session_probe --input-only` 同时执行生产 `client_send_input_batch` 的 Heartbeat 路径和 AppKit 主线程上的 `video_viewport`，并进行全屏往返。主线程往返超过 1 秒失败，每轮要求至少 100 次输入调用和 20 次成功视口更新。初始协商变更导致旧代次视口被拒绝是正常行为，下一次使用最新代次重试，不放宽死锁时限。

相同回归对照旧实现时，在混合连接复现主线程等待连接锁、后台 `claim` 等待 `is_focused()` 的死锁；修复后的 TCP 与混合连接均通过。栈与运行日志保存在 `target/macos-lock-fix-20261206/input-before-hang-sample.txt`、`input-before.log` 和 `input-fixed.log`。完整便携包与固定窗口提交率由[macOS 验证记录](../../../../docs/macos-validation-20261206.md)持有。

## Consequences

全屏和视口命令不再与输入归属检查互相等待。代价是每次输入检查仍有原生焦点查询及其调度成本，快照也不保证发送时焦点不变。测试只生成本机合成视频与无副作用 Heartbeat，不注入真实键鼠、不访问系统剪贴板、不生成音频。

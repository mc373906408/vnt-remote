# Agent Note: macOS 关闭窗口时保持 AppKit 事件循环运行

Status: implemented

## Problem

最终便携包关闭混合会话时曾在 WebKit `ScrollingTree::takePendingScrollUpdates()` 崩溃，全屏往返另有长时间黑屏。崩溃栈只能说明现场，不能证明 WebKit 内部缺陷或某个原生指针是根因。

关闭代码有可独立确认的生命周期风险：`CloseRequested` 在 AppKit 主线程同步调用 `Session::detach`，等待展示线程退出；展示线程可能仍在 `nextDrawable` 或 GPU 完成等待内。此时主线程无法交付窗口、合成器及 WebKit 的后续事件。此前在主线程调用 Tauri `run_on_main_thread` 也会立即执行，不能据此保证移除视图发生在下一轮事件循环。

## Decision

macOS 远程窗口关闭先阻止默认销毁、记录 closing 状态并隐藏窗口；立即取消并取走原生绑定 token，后续 attach 和 viewport 不再接受该窗口。后台阻塞工作线程停止展示并等待 GPU/解码资源释放、移除会话，随后只把保留的原生视图句柄交回主线程。主线程移除视图，再通过 `destroy` 排队销毁窗口。

窗口和保留的原生视图必须存活到展示线程退出；AppKit 主线程不等待展示或解码线程。重复关闭只启动一次清理。意外的 `Destroyed` 事件也在后台清理残留绑定。Windows 继续使用原有关闭路径。

绑定安装与 closing 检查共用锁序，消除“先检查未关闭、关闭取走旧绑定、异步 attach 又插入新绑定”的窗口。token 取消规则保持不变，不允许旧完成关闭新绑定。

全屏期间输入归属检查与主线程视口命令的连接锁循环由[输入锁顺序修复](2026-12-06-macos-input-lock.md)持有；后台关闭本身不能消除该循环。

## 关联笔记审计

按窗口、关闭、销毁、生命周期、WebKit 检索活跃笔记：

- [媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)：部分重叠，继续遵循主线程创建移除、先停止展示和绑定 token；本篇明确 macOS 的线程与销毁顺序。
- [原生 Metal 清理](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)、[呈现通知修复](2026-12-06-metal-present-pacing.md)：部分重叠，保留原崩溃、全屏失败及其证据，通过相对链接引用本修复。
- 网络控制和输入光标：未改变其控制协议；断连与按键释放仍使用现有会话清理。

## Alternatives considered

- 主线程同步停止后立刻关闭：顺序直接、代码短，但把 drawable/GPU 等待带入 AppKit 事件处理。
- 先允许窗口销毁再停止展示：主线程返回快，却违反窗口和图层必须活到展示退出的资源约束。
- 后台停止并保留窗口，主线程最终销毁：增加异步关闭状态，但同时保持 UI 响应和资源顺序，采用此方案。

## Testing

`macos_session_probe` 调用生产 `client_connect`、`video_attach`、`request_close` 和 `destroyed`，使用不读取用户配置的 AppState 和静音本机合成服务。原生视频适配模块对示例公开，以复用真实路径，避免另写一套关闭实现。测试涵盖 TCP/混合连接、Retina 窗口、全屏往返、重复关闭以及绑定与关闭竞争；关闭期间通过主线程往返检测响应，超过 1 秒视为失败，窗口超过 10 秒未销毁视为失败。

完整验证结果和原崩溃的证明边界由[本机验证记录](../../../../docs/macos-validation-20261206.md)持有。有限次通过不能证明未知的 WebKit 崩溃在所有系统状态下绝不会发生。

包含输入锁顺序修复的完整 Vue/WebKit 便携包实际完成 10 次全屏往返和 12 次会话关闭，含 2 次全屏直接关闭；所有关闭返回首页，最后 Command+Q 正常退出。未观察到原崩溃，用户配置哈希不变；源包身份和清理结果保存在 `target/macos-lock-fix-20261206/`。

## Consequences

停止渲染期间 AppKit 继续响应，原生视图与窗口按资源顺序释放。代价是窗口隐藏后实际销毁有短暂延迟，并增加按窗口标记的关闭状态；关闭中的命令明确返回错误。系统 GPU 等待仍有原有超时，不能将后台清理视为无限等待的许可。

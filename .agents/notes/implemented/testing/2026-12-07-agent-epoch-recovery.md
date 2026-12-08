# Agent Note: 持久媒体会话按线上代次验证恢复

Status: implemented

真实 Windows 采集失效、码率重建及 viewport 异步竞争由[画面恢复修复](../bug-fix/2026-12-08-windows-stream-recovery.md)持有；本篇继续约束线上公告代次的恢复判定。

## Problem

自有仓库第三轮 [Checks 47843247269](https://github.com/mc373906408/vnt-remote/actions/runs/47843247269) 的 Windows 工作区测试有 153 项通过，`persistent_media_pipe_recovers_epochs_without_rehandshake` 在收到代次 1 的消息时，因实时采集快照已经是代次 2 而失败。主机延迟建立采集订阅，`DesktopCapture::attach` 会增加代次；此前发送的 Desktop 状态通知仍可以留在管道中。把通知的发布代次与接收时刻的可变状态比较，给合法的启动时序增加了不成立的同步要求。

该测试原来只在 Windows 模块编译，本机 macOS 无法运行相同的协议恢复断言。第三轮尚未执行独立吞吐步骤，macOS 因 arm64 runner 容量不足取消，不能将这些步骤记为通过。

## Decision

持久会话回归按收到的消息追踪 Desktop 公告代次，要求配置属于已公告代次，恢复视频属于同一代次且此前已取得配置。更高代次的公告清除旧配置，过期代次按接收端规则忽略。同代次重复状态通知不清除有效配置。Desktop 历史通知不再与实时采集快照比较；恢复成功的首帧仍必须属于当前采集代次，必须为关键帧且时间戳不倒退。

测试位于 `server::agent_tests`，Windows 继续创建真实命名管道、检查内核服务端 PID；其他平台用 64 KiB 有界 duplex 传输执行同一生产 AgentHost、认证、配置、视频和恢复路径。五轮普通／安全桌面切换、暂停期间 Ping/Pong、不重新握手、不中断会话及退出期限继续保留。不增加重试或放宽超时，不修改生产协议和捕获时序。

## 关联笔记审计

- [媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)：部分重叠，继续持有采集订阅与流代次契约；本篇持有异步通知的测试判定，互链保留。
- [独立吞吐回归](2026-12-07-keyframe-throughput.md)：相关但独立，继续持有性能测试隔离；第三轮工作区失败发生在独立步骤之前，不改变原有吞吐标准。
- [Cargo 运行库目录](../bug-fix/2026-12-07-windows-cargo-runtime.md)、[手动 Checks](../process/2026-12-07-manual-checks.md)：没有决定重叠，继续持有 Windows 运行库放置及自有仓库触发与上游审批边界。
- 其他活跃笔记没有相同恢复断言或测试传输决定，没有相关 rejected 或 archived 记录。

## Alternatives considered

- 等待采集 ready 后才允许读取通知：容易使实时快照一致，但会跳过导致失败的冷启动历史通知，且测试将依赖额外调度屏障；改为验证线上实际公告、配置与视频的因果顺序。
- 仅删除代次断言：可以消除误报，但错误代次的配置或首帧也可能通过；保留公告、配置和当前恢复首帧三者的对应检查。

## Testing

原始失败日志保存在 `target/fork-checks-20261207/third-run-failed.log`。移植后未修正断言的测试在本机独立执行通过，说明本机单次调度没有重现 Windows 的竞争，不能将其记为修复前失败证据。Windows 的线上失败是已确认的基线。

本机精确恢复回归通过；完整工作区复核 527 项通过、15 项既有平台／设备测试忽略，应用库 26 项通过。独立吞吐回归为基线 30.5 fps、重复关键帧请求 30 fps，通过原有门槛。全工作区全目标 Clippy、Rust 格式、8 项 SDK 脚本测试、macOS 原生状态回归、256 项前端测试、lint、Prettier 和前端构建通过，14 篇笔记的结构、格式和归档门禁通过。

完整工作区首轮的便携服务停止后 UDP 重绑断言曾失败；该测试独立复核及未改代码的完整复核通过，日志分别保留在 `fourth-local-workspace.log`、`portable-bind-isolated.log` 和 `fourth-local-workspace-recheck.log`，都位于上述日志目录。没有重试配置或针对该用例的跳过规则；当前证据不能证明其竞争原因已解决。

Windows 命名管道路径仍由修复提交对应的完整 Checks 验证，不能用本机 duplex 结果代替 Windows 原生管道验收。macOS 托管任务若仍因容量取消，则只能报告本机已执行范围。

## Consequences

恢复回归检验线上消息顺序，合法的历史状态通知不再造成跨线程快照误报；macOS 可以提前验证共享协议路径。代价是测试显式维护已公告与已配置代次，并在两个平台选择不同的传输边界。命名管道认证仍只有 Windows 能验证，合成源也不代表真实登录、锁屏或桌面切换的设备验收。

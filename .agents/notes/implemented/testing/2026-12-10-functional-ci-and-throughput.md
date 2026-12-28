# Agent Note: CI 检查媒体行为，固定机器测量吞吐

Status: implemented

## Problem

共享 macOS runner 曾在持续 UDP 基准中跳过第 60 号关键帧。同一提交在另一轮通过。随后隔离执行的 [macOS 主机吞吐基准](https://github.com/vnt-dev/vnt-remote/actions/runs/48545298727/job/149147729679) 在两个各两秒的窗口收到 57 帧和 45 帧，比 80% 的通过条件少一帧。两个用例的计数都受实际编码耗时和线程唤醒影响。

## Decision

日常 CI 用 TCP 合成会话验证连续关键帧请求之后仍能收到 `Pong`、新的关键帧和后续普通视频。超时用于捕获会话失活。关键帧闸门的单元测试用显式时间验证节流和合并，UDP 的分片、发包节奏、重组及恢复测试继续执行。

[UDP 分片测试](../../../../crates/vnt-net/src/udp.rs)用 Tokio 暂停时钟记录每个成功发送的分片，检查相邻发送间隔小于重组器的 20 ms 静默期限。恢复时钟后从回环套接字取回完整帧，逐字节核对内容和丢帧计数。200 kbps 的 3000 字节帧应切成 47 片，发送至少占用 120 ms。4000 kbps 的 100000 字节帧发送至少占用 180 ms。

[整帧重传测试](../../../../crates/vnt-host/src/server/managed_session_tests.rs)让编码器先交付关键帧，再等目标帧恢复。转发器按原始包的发送时间滚动统计最近 750 ms 的流量，给一秒重传预算留出 250 ms 余量。只挑首片按序到达、整帧线速上界能装入额度的非关键帧，丢弃该帧所有原片。检查收到的编码代次和帧号、一次整帧缺失、一次恢复、对应屏幕零丢帧和零关键帧请求。接收端从发现缺口开始执行 50 ms 的恢复期限。

持续 UDP 吞吐和两段真实收流帧率对照使用 `--ignored --exact --test-threads=1` 在固定机器上单独执行。两个基准保留原有负载和判定条件，命令在 `docs/performance.md` 中维护。

## 关联笔记审计

[关键帧吞吐回归隔离](2026-12-07-keyframe-throughput.md)继续记录冷进程时钟、独立执行的理由及 Windows 主机套件串行调度。它原有的 PR 吞吐门禁由本篇取代。[多屏码率断言](2026-12-10-multiscreen-throttle-stats.md)负责前台恢复时统计字段的契约。[连接级网络控制](../architecture/2026-12-05-uu-network-control.md)负责传输层节奏和预算。

## Alternatives considered

- 在 CI 中放宽帧数或吞吐比例。改动小，但共享 runner 的负载仍参与判定，调低阈值也会改变基准机上的验收水平。
- 保持 CI 独立执行两个真实吞吐用例。能移开同进程的并发测试，仍受 runner 调度和软件编码耗时影响，已有独立执行时失败的记录。
- 在接收端以虚拟时间统计分片间隔，能复用流量计数。Linux 上收包任务取决于内核就绪通知，虚拟时间却会在等待时自行推进，两个正常发送的样本测出了 22 和 28 ms 的假空档。实际发送时刻和套接字收包分别验证。
- 按固定整秒清空原始流量，便于计算剩余额度。编码启动或变码率帧跨过边界时，测试转发器会提前丢掉发送端仍可使用的额度。Windows 两次超时时整帧缺失与 NACK 均为零。滚动窗口和目标帧号让失败日志能区分选帧和实际重传。

## Testing

Ubuntu 24.04 在同一对测试程序上串行运行两项分片用例各 30 次、整帧重传 5 次，65 次全部通过。原始结果见本地 `target/verify030-resume/ub-net-pair-confirm.log`。用例分别为 `low_bitrate_shrinks_fragments_to_keep_the_partial_frame_alive`、`paced_large_frame_spans_batches_without_reassembly_expiry` 和 `managed_quic_retransmits_a_whole_lost_frame_through_authenticated_control`。

## Consequences

PR 的结果覆盖协议、媒体恢复及会话存活。评估实际 FPS 或持续 UDP 吞吐时，需要另外跑参考机器上的基准并保留结果。

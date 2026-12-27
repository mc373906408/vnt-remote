# Agent Note: Windows 画面恢复与有界转发唤醒

Status: implemented

另一台 Windows 的 8Mbps/30fps 录像触发了[服务预算与 MF 回读修复](2026-12-09-windows-media-budget.md)：它补足内部服务队列的控制活性和预算传递，本篇的 QSV、DXGI 和 viewport 决定继续有效。

## Problem

用户在持续操作 Windows 被控端时遇到短暂黑屏，界面同时出现“画面代次已变化”和“桌面切换中，正在恢复画面”，并报告混合 TCP+UDP 的帧率低于纯 TCP。

在 10.1.1.104 的已安装版本 `4ee3625` 上，1920×1080、HEVC 硬编、SDR 4:2:0、60fps/30Mbps 的本机收流诊断各持续 35 秒：TCP 收到 1579 帧，平均 45.11fps；混合模式收到 1045 帧，平均 29.86fps。混合模式第 18.193 秒出现 DXGI `ACCESS_LOST`，随后发生画面恢复；第 19.331、25.589、31.825 秒又公告新配置。静止帧采集等待、接口失效和自动码率重配都参与了该轮下降，不能把差值全部归因于 UDP 或物理网络。

转发层只检查有界发送队列的 `capacity()`，满队列恢复空间时没有注册唤醒，必须等无关控制消息或 100ms 定时器才继续消费。QSV 对每次调码率同时调整 HRD 缓冲区，旧驱动要求重建编码器；HEVC CBR 还要求关闭码流中的固定 HRD 并插入新关键帧。异步 viewport 请求落后于最新屏幕代次时，被当作可见故障报告，但这个错误本身不触发采集重启。

## Decision

每个屏幕的视频与文件转发使用 `PollSender` 预留有界队列容量，并由容量释放直接唤醒。许可保留在工作会话中，取消一次 `next_event` 不丢失等待；消费媒体前已取得发送额度。控制通道保持优先，一个屏幕阻塞时其他屏幕继续消费；不丢弃已编码的参考帧，不增加队列容量，也不修改 FEC/RTX 的联合预算。

DXGI 按[桌面视频策略](../architecture/2026-12-23-uulan-region-video.md)等待桌面更新，单次等待上限为 16 ms。没有变化时复用应用持有的不可变纹理。`ACCESS_LOST` 只清除当前 duplication 与缓存，并在下一次采集重新创建接口。新接口产生新帧前返回 WouldBlock，不发布失效接口的旧像素。真实桌面变化仍由 Windows DesktopCapture 的前后检查、代次和输入隔离处理。设备移除、显示器不可用等其他错误继续上报，长时间无法恢复仍受既有 watchdog 约束。

QSV 初始化关闭 NalHrdConformance 与 VuiNalHrdParameters。仅调码率时保留已分配缓冲区和 BRC 倍率。H.264 CBR 降码率及 VBR 重配先请求保留参考图像。驱动返回参数不兼容、无效或不支持时，再请求新序列。HEVC CBR 和 H.264 CBR 升档直接请求新序列。码流内的 IDR 属于当前配置，保留编码器、设备和传输 epoch。Reset 返回正数警告时仍回读实际码率、输入格式与低延迟参数。负数错误或有效参数回读不符时先恢复原参数，再走显式重建。尺寸、色度、HDR 改变仍须公告新配置。[Media SDK ResetCheck](https://github.com/Intel-Media-SDK/MediaSDK/blob/master/_studio/mfx_lib/encode_hw/hevc/agnostic/base/hevcehw_base_legacy.cpp) · [AcquireNextFrame](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-acquirenextframe)

H.264 CBR 降档前，`adjust_avc_cbr_target` 在参数及扩展缓冲区的副本上调用 `MFXVideoENCODE_Query`。仅当返回 `MFX_WRN_INCOMPATIBLE_VIDEO_PARAM`、编码格式、码控与倍率保持一致，且建议的目标和峰值相等、高于请求值并且不超过当前值时，采用驱动给出的下限。有效码率相同就复用当前序列，发生 Reset 后须同时核对修正的目标和峰值。该下限仅约束编码器，[连接预算](../architecture/2026-12-05-uu-network-control.md)仍按网络估计和实际字节计费。

viewport 命令先校验窗口所有权与会话，再将过期 revision/generation 的布局更新视为无副作用的过时工作。前端忽略已经落后于最新目标的异步失败，当前目标的真实错误继续显示。输入命令保持严格代次与 revision 校验，Windows 安全桌面的清屏行为不变；Mac 启动权限策略不受本次改动影响。

## 关联笔记审计

- [连接级网络控制](../architecture/2026-12-05-uu-network-control.md)：部分重叠，保留公平准入和联合预算，本篇补足队列恢复必须唤醒的执行约束，互链。
- [原生媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)：部分重叠，保留不可变帧、有界引用与配置先于视频，本篇补足 Windows 接口恢复和 QSV 码率更新，互链。
- [持久媒体代次测试](../testing/2026-12-07-agent-epoch-recovery.md)：部分重叠，继续持有线上公告与异步快照的判定，本篇持有真实驱动故障与 viewport 竞争，互链。
- [独立色度与 HDR](../architecture/2026-12-08-independent-chroma-hdr.md)、[v4 接入](../architecture/2026-12-08-uulan-v4-integration.md)：相关但独立，格式探测、降级与修复期限不变。
- [Mac 吞吐修复](2026-12-08-macos-host-throughput.md)、Metal 呈现、Mac 输入和原生清理提案：没有决定重叠，保留各自的平台与显示完成语义。活跃笔记中没有完全吸收的记录，也没有对应 rejected 提案。

## Alternatives considered

- 保持满队列轮询：实现简单且不新增等待状态，但新确定性测试证明，消费端恢复空间后不会唤醒转发；选择注册容量等待，保留原有队列上限。
- QSV 只保留缓冲区并要求不插入 IDR：可以保持参考链，却在 Intel Iris Plus 655 的 HEVC CBR Reset 返回 -14/-15；选择驱动支持的码流内 IDR，避免整条解码显示链重建。
- 按请求值精确回读能识别驱动忽略重配的情况。UHD 630 在多个低码率档位返回同一个下限，直接与请求值比较会反复重建。用重配前的独立查询约束允许的修正，避免写死某台设备的下限或接受任意偏差。
- 每次 DXGI 失效都公告桌面切换：能够统一重建路径，但 DWM/全屏内容变化也会使 duplication 失效，实际桌面没有变化时会产生无谓的暂停；选择在采集层重新打开接口，真正桌面变化仍走隔离与清屏流程。
- 仅忽略“画面代次已变化”：可以去掉提示，却不能修复采集错误、重配或队列停顿；过时 viewport 处理只负责异步布局竞争。

## Testing

UHD 630、1080p60、速度档，H.264 从 4,000 降至 872 kbps 曾返回 `Rebuilt`。使用 4,000 kbps 初始化时，对 872、1,372、2,058 kbps 的查询和重配后回读均为 2,148 kbps。恢复至 2,929、4,000 kbps 时，回读与请求一致。以 2,148 kbps 初始化的另一组只分配了 9 KB 缓冲，升档回读仍停在原值，这种情况继续重建。实测数据位于 `target/tail-20261225/verify-01a2ad11/` 的 `floor-red.log` 和 `forecast-after.log`。

运行 `cargo test --locked -p vnt-codec --lib qsv_rate_adaptation -- --ignored --nocapture --test-threads=1` 与 `cargo test --locked -p vnt-render --lib qsv_rate_changes -- --ignored --nocapture --test-threads=1`。两种编码各测试 30,000、8,000、14,000、21,000、30,000、4,000、872、1,372、2,058、2,929、4,000 kbps，每档 30 帧。每种编码保持同一个编码器，330 帧引用和时间戳检查通过。独立硬解测试的 330 帧均由同一个 D3D11VA 解码器完成解码和 GPU 导入。记录为 `floor-codec-final.log` 和 `floor-decode-final.log`。

原始安装版诊断保存为 `target/windows-stream-recovery-20261208/before/service-stream-baseline.log`。其中统计从采集、编码到接收桥，不包括解码或屏幕实际显示，也没有人为注入丢包。

新增确定性队列测试覆盖视频和文件容量释放的唤醒、控制优先及其他屏幕继续收流。恢复旧的 capacity 检查时，唤醒断言稳定失败；修复后通过。前端回归覆盖旧 viewport 失败晚于新代次快照、最新布局重提及当前目标错误保留。Intel 实机 H.264/HEVC 的 120 帧码率更新测试均返回 Applied，修复前均要求 Rebuilt。

更完整的 QSV 回归对两种 codec 各执行 30→8→14→21→30Mbps，检查同一编码器地址、150 帧输出时间戳、可解析参考关系、每次调码率后的独立关键帧和不变传输 epoch。独立硬解回归将每种 codec 的 150 帧送入同一个 D3D11VA 解码器，并逐帧验证硬件标记与 GPU 导入；两项均在 Intel Iris Plus 655 上通过。Windows 6 项路由单测与持久命名管道的五轮代次恢复测试通过；Mac 75 项主机、26 项应用库、263 项前端测试、类型构建、ESLint、全目标 Clippy 和格式检查通过。

Windows 的 codec、render、host、应用四个 package 的全目标 Clippy 以 `-D warnings` 通过。隔离 Rust 工具链最初缺少 clippy，安装该工具链的组件后执行；不修改系统 PATH。19 篇笔记的目录、格式与归档门禁通过，临时任务、主机监听和防火墙规则均清理，安装服务仍为原进程 11420 并保持 Running。

修复后的独立交互桌面主机使用真实 1920×1080 持续运动、HEVC 硬编、SDR 4:2:0、60fps/30Mbps、FEC 关闭。每种传输连接 35 秒，预热 3 秒后：Windows 本机 TCP 57.03fps、混合 58.31fps；Windows→Mac 局域网 TCP 57.09fps、混合 56.19fps。四轮预热后均为零新配置、零采集暂停；混合局域网在本轮低约 1.6%，没有重复采样来证明差异的统计显著性，也不承诺 UDP 必定更快。混合模式实际码率从 30Mbps 适配到约 22.9Mbps，未引起新代次。原始日志、命令脚本与摘要保存在 `target/windows-stream-recovery-20261208/`。初次跨机测试超过临时主机的固定生存期，第二种传输连接被拒绝；完整复测单独启动主机并在期限内完成，不将前一轮记为通过。

修复后的主机测试共用生产 DesktopCapture、编码与屏幕路由，但没有替换已安装的服务或绕过服务代理认证，不能当作新安装包的最终 GUI 验收。DXGI 独立重建验收已编译；该轮环境在普通用户及绑定输入桌面的 SYSTEM 测试进程中均于初次 DuplicateOutput 返回 E_ACCESSDENIED，未执行到五次重建断言。生产兼容采集入口的真实收流测试通过，但不能用其后备路径替代这项 DXGI 专项验收。

## Consequences

接口短暂失效和纯码率更新不再无条件传播成整条显示链重建，有界转发能够及时继续。代价是转发工作会话持有预留许可，DXGI 管理可重新创建的接口，QSV 多维护一份 Reset 扩展与固定缓冲区约束。关闭 HRD 并由码流内 IDR 重置码控会改变短时码率与关键帧开销；发送预算仍约束实际传输，不能据此宣称所有 Intel 驱动都支持无重建更新。

真实锁屏、安全桌面、显示模式或视频格式变化仍可以引发必要的暂停和新代次。诊断入口需显式启用，交互桌面的独立主机有固定退出期限、临时端口与密码，禁止输入、音频和剪贴板，不安装服务或保存配置。已有 UU 和 VNT 服务持续运行；测试窗口与进程只属于本次诊断。

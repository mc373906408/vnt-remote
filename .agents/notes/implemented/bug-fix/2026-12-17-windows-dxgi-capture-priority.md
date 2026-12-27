# Agent Note: DXGI 可用时保持原生采集路径

Status: implemented

## Problem

beta6 的 Windows 采集循环在收到首个 `cursor_embedded` 帧后，会主动放弃已创建的 DXGI 采集器，普通桌面切到 WGC（不可用时转 GDI），安全桌面切到 GDI。光标是否嵌入像素不代表 DXGI 驱动不支持采集。回退会失去 DXGI 原生纹理直连编码器的路径，可能增加抓屏耗时并触发拥塞反馈，进一步降低发送帧率和编码码率。用户截图显示抓屏 P50 约 83 ms、编码约 69 ms、目标已降至 46 fps/100 kbps；截图未记录实际采集后端，因此不能单凭截图证明当时已发生后端切换。

## Decision

Windows 在会话准入和启动采集时都验证首张可读画面。普通桌面按 DXGI、WGC、GDI 依次尝试，安全桌面只尝试 DXGI 和 GDI。DXGI 每次最多等 16 ms，首次没有桌面图像时可在 250 ms 窗口内继续读取。WGC 自身已有 250 ms 等待。原生池尚无缓存且等待耗尽时切到下一后端。GDI 通过实际 BGRA 读取验证。日志记录选中的后端与此前的失败原因。

取得有效图像后保持当前后端。Duplication 的指针更新可能先于首张桌面画面，此时 `LastPresentTime` 为零。采集器更新光标嵌入标记，释放该次帧租约并继续等待。桌面静止时可复用已取得的有效图像。光标嵌入标记只控制远端光标叠加。

## 关联笔记审计

- [绝对坐标单光标](2026-12-10-absolute-cursor-source.md)继续约束帧光标标记和呈现端不重复叠加；本篇只替代其因嵌入光标而切换采集后端的取舍。
- [原生媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)继续约束 DXGI 优先及启动时的能力回退；本篇明确运行期不因光标状态降级。
- beta6 分支的 Windows 虚拟机采集竞争提案与本篇现象部分重叠，但其实际后端和高负载归因尚未确认；本篇只修复可重复的后端切换，不吸收该提案的 CPU 竞争假设。

## Alternatives considered

- 将首次 `WouldBlock` 视为可用能缩短启动探测，但持续无帧的输出会在 10 秒恢复周期里反复选中同一个 DXGI 采集器。第一次无帧就回退又会丢掉仅需等待下一次刷新的正常设备。显式读取首帧把这个等待限定在启动阶段。

- 按光标嵌入状态切至 WGC/GDI，可以保证远端系统指针独立于视频帧，便于单独呈现和控制；但会放弃可用 DXGI 的原生纹理采集路径。保留嵌入帧并使用现有帧标记可避免重复指针，同时保留高性能采集路径。
- 不改行为、只增加后端日志，能先确认现场是否经过回退；但现有逻辑会在已知条件满足时确定性切换，日志无法消除此降级。

## Testing

2026-12-26，Iris Plus 655 驱动 TCL 实体屏，3840×2160、59 Hz。全屏滚动文字程序 77.337 秒提交 4,580 张画面，DXGI 轮询 1,220 次时仍无一次成功。主机约每 10 秒重新创建 DXGI，Mac 主控收到整帧数为零。回归用例覆盖指针先到、持续无帧、普通桌面转 WGC 以及安全桌面转 GDI。采集库测试通过 45 项，忽略 1 项。

修复后同一 TCL 屏在 `irisfixed` 轮次取得带非零 LastPresentTime 的 DXGI 画面并完成 QSV 编码。该次使用 DXGI，WGC 和 GDI 路径由单元测试覆盖。发送成功后仍有黑屏，追到 [Mac 主控首次校时](../testing/2026-12-07-keyframe-throughput.md)发出零时间戳。修复后 `irisvpn` 轮次连续 60 秒收到原尺寸画面，测试结束后恢复 1920×1080、59 Hz。证据见 `target/tail-20261225/verify-01a2ad11/mac-m1pro/` 中的 `irisfixed-sender.err`、`irisvpn-sender.status` 和 `irisvpn.json`。

Windows 10.1.1.104 的 beta6 隔离副本使用 Rust 1.100.1 编译修复版探针。交互桌面枚举 `\\.\DISPLAY1` 并以 `DXGI_OPEN result=ok` 打开 DXGI；正式 Windows→Mac HEVC/QSV 诊断日志多次记录 `抓屏后端: Dxgi`，没有因 `cursor_embedded` 切换到 WGC/GDI。生产原生帧路径的逐秒 `input_fps`、`encoded_fps` 和 `sent_fps` 稳态约 59.9–60.1fps，`capture_ms=0`。Mac 收流 35 秒 TCP 第二轮为 2068 帧、预热后 59.97fps、`later_configs=0`、`pauses=0`；混合 TCP/UDP 同轮为 53.09fps，并伴随 17–40‰ 丢包和自适应降码率，因此不标为 60fps 通过。完整报告和原始日志见 `target/dxgi-beta6-60fps-20261218/test-report.md`；该测量不包含 macOS 解码、GPUI 绘制或物理屏幕扫描。

4K 复测临时将 `\\.\DISPLAY1` 切至 `3840×2160@60Hz`，视频协商确认真实输出尺寸为 3840×2160，测试后恢复 `1920×1080@59Hz`。直接指定 DXGI 的捕获探针返回 `Access Denied`（`0x80070005`），正式串流选择 `Graphics`（WGC），硬件编码仍为 `QSV / VPL D3D11`。4K TCP 收流 60 秒平均 40.28fps、预热后 41.79fps；混合 TCP/UDP 为 22.85fps、预热后 23.56fps并有高丢包，因此 4K/60 未通过。该结果说明 4K 输出模式可用，但当前虚拟输出不允许 DXGI Desktop Duplication；它不改变“DXGI 可用时不得因光标状态降级”的决策。完整 4K 诊断数据见 `target/dxgi-beta6-60fps-20261218/test-report.md`，收流测试不包含 macOS 解码、GPUI 绘制或物理屏幕扫描。

## Consequences

DXGI 驱动可用时，桌面和免安装会话继续使用 GPU 原生帧，避免为独立光标强制回退。DXGI 已嵌入的系统指针继续随视频编码，光标移动可能等待视频帧到达；`cursor_embedded` 标记阻止额外绘制第二支指针。DXGI 不可初始化或发生不可恢复错误时，启动阶段的 WGC/GDI 能力回退仍有效。网络拥塞自适应没有改变。

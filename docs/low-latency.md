# 原生低延迟实现与验收

设备管理使用 CPUI，远控窗口使用 GPUI。桌面与 C SDK 共用 `vnt-engine` 会话和视频链路。桌面与 Android 共用协议 5，握手拒绝不兼容的协议版本。桌面 `dragFullWindows` 默认为 false。

## 媒体链路

Windows 采集优先 DXGI，WGC/GDI 按能力兜底。BGRA 纹理通过四槽池发布，GPU 完成裁剪、缩放和 BT.709 limited NV12 转换。编码器在同适配器的独立 D3D11 设备打开共享纹理，以 keyed mutex 协调读取，避免采集等待阻塞编码上下文；不支持共享时明确记录搬运或 CPU 回退。

Windows 按适配器选择 NVENC、AMF 或 QSV，兼容路径使用硬件 MF。自动档的 H.264 可回退 x264。QSV 使用 VPL Dispatcher。能力探测必须产出真实码流，缓存按 GPU、驱动和后端版本失效。重配结果区分热应用、未变和重建，替代实例失败时保留可用实例，不把不支持的参数报告为已应用。

Windows 使用 FFmpeg D3D11VA、GPUI 的 D3D11 设备和受保护上下文。独立四槽展示池隔离解码参考纹理。同设备的硬解展示纹理由解码池按 D3D11 fence 完成值回收，池满时跳过展示候选并维护压缩参考链。解码积压超过 8 帧或 100 ms 时优先保留可解码的最新关键帧及后继。仍缺参考时，解码线程清理旧参考后请求一次关键帧。窗口化、最大化和全屏均使用同一条 HWND flip-model 路径。[展示租约和恢复时序](../.agents/notes/implemented/architecture/2026-12-05-uu-media-pipeline.md)

Windows 与 macOS 的原生硬编在 GPU 完成区域比较和图集拼装，CPU 读取块标记并安排变化区域。macOS 使用 ScreenCaptureKit、VideoToolbox 硬件编码和 Metal，与 Windows 共用 GPUI 窗口和 Rust 显示接口。采集和解码分别用四槽 GPU 复制池隔离系统帧与参考帧。GPUI 取得 drawable 后选取最新帧，在同一命令缓冲内绘制视频和界面。键鼠和窗口生命周期在 AppKit 主线程处理，后台释放网络和解码任务。早期 Metal 链路的测试见 [2026-12-06 本机验证](macos-validation-20261206.md)。Android 使用原生媒体路径。

Linux 在 X11 使用 XRandR 与 XCB，在 Wayland 使用 Portal 和 PipeWire。VA-API 或 CUDA 直接导入线性 DMA-BUF，兼容路径从共享内存上传一次原始 RGB。FFmpeg 使用 VA-API 或 NVIDIA 硬件编解码，软件 H.264 编码使用 libx264。wgpu 在远控窗口对 NV12 或 I420 做着色器转换。当前 Linux 硬解输出经 FFmpeg 下载至系统内存，再上传 YUV 平面绘制。

## 网络、画质与输入

连接包序号与发送时间配合默认 50 ms 到达反馈。原生 UDP 按到达趋势、丢包和 RTT 调节估计。直连 QUIC 与 VNT Application QUIC 由底层拥塞控制定速，数据报发送缓冲上限均为 64 KiB。多屏、音频和冗余共享连接预算，音频保留额度。最近一秒原始音视频流量为 RTX 和 FEC 分别提供最多 10% 和 50% 的额度，包头计入发送开销。失败或取消不创造额度。只重传能赶上期限的数据，过期参考链请求关键帧。[纠错和恢复规则](fec.md)

桌面共享优先保留会话分辨率和单帧画质。每屏按可用视频预算与正常份额的比例减少编码提交，前台降至 3 fps 或用户指定的更低帧率后才继续压缩单帧预算。QUIC 起步阶段的带宽估计随确认更新，持续丢帧或本地积压产生的限制在连续健康 5 秒后逐级解除。[画质优先与首帧恢复](../.agents/notes/implemented/bug-fix/2027-01-02-quality-first-video.md)

光标形状、热点、位置和可见性独立传输，双方确认能力后才关闭画面内光标。Mac 被控当前仍保留画面内光标。Windows 相对模式使用 Raw Input，Mac 使用 CoreGraphics 的指针锁定与位移。累计位移与可靠边界快照避免合并丢位移。输入每 250ms 保活，失焦、切屏和重连释放旧输入。Opus 音频使用有界自适应缓冲。

## 统计

远控窗口和详情按 VNT 实际收发记录显示 P2P 直连或中继。导出的 `transport` 记录会话承载，VNT 的 `traffic.route.download` 与 `traffic.route.upload` 分别记录下行和上行路径，取值为 `p2p`、`relay` 或 `null`。路径样本超过 3 秒后失效。

UI 与 JSON 导出提供阶段 P50/P90/P95/P99、丢弃原因、卡顿次数和跨机器时钟误差。发送等待、到达、重组、解码、显示等待与提交分别记录。FEC 重建不伪造原包发送时间；时钟样本过期时不计算单向网络或跨端采集到提交时间。输入区分排队、系统提交与回执。

`VNT_VIDEO_TRACE_DIR` 开启有界 JSONL 跟踪；256 条队列溢出计入 `traceDropped`，每 100ms 刷新。`actualDisplayUs` 没有真实显示时间戳时为空，GPU 完成或 present 成功不能代替屏幕实际显示。

## 2026-12-05 本机验证

Windows 全工作区 check、Clippy 全目标无警告，前端 254 项测试、lint、格式和构建通过。采集 34 项、编码 46 项、主机 154 项批量通过；吞吐测试批量运行时基线不足，独立复核通过原阈值（12.5fps / 14fps），未改产品代码。网络、协议、音频、FEC、RTX 和多屏预算已有本机测试，具体范围见关联笔记。

UHD 630 的验证覆盖 QSV H.264/HEVC、D3D11VA/同格式软解、GPU NV12 转换、alpha/XOR 光标、透明 WebView、四槽池、尺寸/代次变化、恢复与反复关闭。1080p60 下，QSV H.264 与 HEVC 各跨 11 档码率、330 帧，保持同一编码器与硬解实例。H.264 CBR 降档时按驱动查询结果核对实际下限，传输预算继续使用网络估计。回读不符时显式重建。[重配规则和硬件回归](../.agents/notes/implemented/bug-fix/2026-12-08-windows-stream-recovery.md)

Windows 11、Intel UHD Graphics 630、驱动 31.0.101.2140，1920×1080、60fps 目标、12Mbps，各编码 1200 帧，排除 20 帧预热：

| 编码  | 提交 fps | 采集到提交 P95 ms | P99 ms | 稳态订阅丢弃 |
| ----- | -------: | ----------------: | -----: | -----------: |
| H.264 |    59.48 |             29.05 |  35.05 |            0 |
| HEVC  |    59.43 |             30.27 |  39.11 |            0 |

数据覆盖全部 1180 个稳态帧，见[本机测量记录](low-latency-windows-20261205.json)。这是同进程真实采集、编码、解码到提交，未含网络或屏幕扫描，也没有同两台机器的旧版对照，不能替代整体验收。

桌面颜色检查曾在边缘附近失败；平坦区域选择由中心 5×5 源像素改为输出像素范围的 17×17 邻域，24 级容差不变，复核通过。确定性颜色夹具单独通过，不能据此声称其他场景的有损色差全部解决。失败与复核日志均保留，基准报告使用运行标识避免覆盖原始结果。

归档的 Windows 包和检查日志见 [2026-12-05 交付记录](native-cleanup-20261205.json)。本轮 GPUI 的窗口决策和证据另见[实施笔记](../.agents/notes/implemented/architecture/2026-12-10-gpui-remote-windows.md)。

## 复现与待验收

构建依赖和常规原生测试见[构建说明](native-video.md)。主要复核命令：

```sh
cargo test --workspace --lib --bins --no-fail-fast
cargo test -p vnt-net --test video_repair
cargo clippy --workspace --all-targets --locked -- -D warnings
# Windows 交互桌面
cargo test -p vnt-codec native_vendor_samples -- --ignored --nocapture --test-threads=1
cargo test -p vnt-codec native_nv12_matches -- --ignored --nocapture --test-threads=1
VNT_CAPTURE_BENCH_FRAMES=1200 cargo test -p vnt-render --release capture_vendor_encode_decode_present_and_color -- --ignored --nocapture --test-threads=1
```

原始日志和工作区基线保存在 `.cache/uu-low-latency/`。UU 并发状态、停用后测试及设备隔离测试分别记录；不能凭停用前后单次波动推断 UU 是瓶颈原因。

Windows 有线主验收以 1080p60、12 Mbps、最高 RTT ≤ 5 ms 为基准。预热 3 秒后统计 60 秒，成功呈现的独立采集画面须达到 [59 fps](../.agents/notes/implemented/testing/2026-12-24-1080p59-acceptance-floor.md)。采集到提交、采集到 Present 返回各至少 100 个样本，两组均要求 P95 ≤ 50 ms、P99 ≤ 80 ms。4K 验证原生 3840×2160，逐帧检查降档，报告实际吞吐与时延。公网另记录实际路由、独立帧率、最长间隔和恢复计数。

RTX 4070 的 NVENC 到 Windows D3D11VA 和 Mac M1 Pro 的 VideoToolbox / Metal 均有原尺寸 4K 双机记录。Mac 覆盖 HEVC HDR 4:2:0、HDR 4:4:4 和 SDR 4:4:4。公网 IPv4 直连、QUIC 中继和 TLS/TCP 中继均有 1080p 的 60 秒记录。中继时延随时段波动。[4K 采集与跨机格式](../.agents/notes/implemented/testing/2026-12-18-independent-4k-qsv-benchmark.md) · [公网路由与恢复](../.agents/notes/implemented/architecture/2026-12-05-uu-network-control.md)

Mac 系统生命周期、双显卡切换、双机可控网络损伤、物理输入到显示 P95/P99、干净系统安装及长期内存/显存稳定性需单独验证。物理输入到显示须有对应的显示时间戳或高速摄影证据。

当前决定分别由[媒体](../.agents/notes/implemented/architecture/2026-12-05-uu-media-pipeline.md)、[网络](../.agents/notes/implemented/architecture/2026-12-05-uu-network-control.md)、[输入](../.agents/notes/implemented/feature/2026-12-05-uu-input-cursor.md)和[Metal](../.agents/notes/proposed/architecture/2026-12-05-native-metal-cleanup.md)笔记记录。Metal 笔记保留 proposed，待双机交互、系统生命周期及长期资源验证补齐后再迁移状态。

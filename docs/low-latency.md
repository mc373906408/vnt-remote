# 原生低延迟实现与验收

保留 Rust、VNT、QUIC、Tauri/Vue 和 `dragFullWindows=false`。桌面和 Android 共用协议，两端须一起升级，握手拒绝不兼容版本。UU 分析报告只提供机制参考，未知参数和静态推断不作为 UU 的已知默认值。

## 媒体链路

Windows 采集优先 DXGI，WGC/GDI 按能力兜底。BGRA 纹理通过四槽池发布，GPU 完成裁剪、缩放和 BT.709 limited NV12 转换。编码器在同适配器的独立 D3D11 设备打开共享纹理，以 keyed mutex 协调读取，避免采集等待阻塞编码上下文；不支持共享时明确记录搬运或 CPU 回退。

编码按适配器选择 NVENC、AMF 或 QSV，失败回退 MF 和同格式软件编码。QSV 使用 VPL Dispatcher。能力探测必须产出真实码流，缓存按 GPU、驱动和后端版本失效。重配结果区分热应用、未变和重建，替代实例失败时保留可用实例，不把不支持的参数报告为已应用。

Windows 使用 FFmpeg D3D11VA 与原生 D3D11 显示，共享设备和受保护上下文。独立四槽展示池隔离解码参考纹理，复制租约保持到 GPU 完成。flip-model 交换链最大帧延迟为 1，等待可显示后选最新帧；撕裂经过能力探测，不支持时同步呈现。保留同格式软解、设备重建及参考链恢复。

macOS 使用 ScreenCaptureKit、VideoToolbox 和原生 Metal，与 Windows 共用 Rust 显示接口。采集和解码分别用四槽 GPU 复制池隔离系统帧与参考帧，GPU 处理后交给编码器。CAMetalLayer 使用三张 drawable，应用只保留单个 GPU 未完成的展示提交，取得 drawable 后选择最新帧。`nextDrawable` 提供资源背压，调度不等待可能延迟或缺失的呈现回调；隐藏由会话挂起处理。关闭时后台停止展示并释放会话，再由主线程移除视图、销毁窗口；原生焦点查询不持有连接锁。Apple M1 Pro 的目标编译、离屏 GPU 渲染、编解码及真实屏幕采集回归已通过，完整便携包的提交率与窗口结果详见[本机验证记录](macos-validation-20261206.md)。Android 保持原生媒体路径。

## 网络、画质与输入

连接包序号与发送时间配合默认 50ms 到达反馈。原生 UDP 按到达趋势、丢包和 RTT 调节估计；QUIC/VNT 服从底层拥塞控制并限制应用队列。多屏、音频和冗余共享连接预算，音频保留额度，RTX 上限为原始流量的 10%，FEC+RTX 合计 30%，包头计入发送开销。失败或取消不创造重传额度，只重传能赶上期限的数据，过期参考链请求关键帧。

默认流畅优先：优先保持交互帧率，必要时降低编码画质和分辨率。清晰优先保持分辨率，先降帧率。两种模式服从相同预算，采集率、编码提交率和编码配置独立；持续健康 5 秒后逐级恢复。分辨率不超过用户选择，不改变远端物理分辨率。

光标形状、热点、位置和可见性独立传输，双方确认能力后才关闭画面内光标。Mac 被控当前仍保留画面内光标。Windows 相对模式使用 Raw Input，Mac 使用 Pointer Lock；累计位移与可靠边界快照避免合并丢位移。输入每 250ms 保活，1 秒失效释放，失焦、隐藏、切屏和重连清空旧输入。音频保留 Opus 与有界自适应缓冲，视频不等待音频队列追赶。

## 统计

UI 与 JSON 导出提供阶段 P50/P90/P95/P99、丢弃原因、卡顿次数和跨机器时钟误差。发送等待、到达、重组、解码、显示等待与提交分别记录。FEC 重建不伪造原包发送时间；时钟样本过期时不计算单向网络或跨端采集到提交时间。输入区分排队、系统提交与回执。

`VNT_VIDEO_TRACE_DIR` 开启有界 JSONL 跟踪；256 条队列溢出计入 `traceDropped`，每 100ms 刷新。`actualDisplayUs` 没有真实显示时间戳时为空，GPU 完成或 present 成功不能代替屏幕实际显示。

## 本机验证

Windows 全工作区 check、Clippy 全目标无警告，前端 254 项测试、lint、格式和构建通过。采集 34 项、编码 46 项、主机 154 项批量通过；吞吐测试批量运行时基线不足，独立复核通过原阈值（12.5fps / 14fps），未改产品代码。网络、协议、音频、FEC、RTX 和多屏预算已有本机测试，具体范围见关联笔记。

UHD 630 的验证覆盖 QSV H.264/HEVC、D3D11VA/同格式软解、GPU NV12 转换、alpha/XOR 光标、透明 WebView、四槽池、尺寸/代次变化、恢复与反复关闭。QSV 码率变化返回 `Rebuilt { quality_applied: true }`，不声明本机支持热应用。

Windows 11、Intel UHD Graphics 630、驱动 31.0.101.2140，1920×1080、60fps 目标、12Mbps，各编码 1200 帧，排除 20 帧预热：

| 编码  | 提交 fps | 采集到提交 P95 ms | P99 ms | 稳态订阅丢弃 |
| ----- | -------: | ----------------: | -----: | -----------: |
| H.264 |    59.48 |             29.05 |  35.05 |            0 |
| HEVC  |    59.43 |             30.27 |  39.11 |            0 |

数据覆盖全部 1180 个稳态帧，见[本机测量记录](low-latency-windows-20261205.json)。这是同进程真实采集、编码、解码到提交，未含网络或屏幕扫描，也没有同两台机器的旧版对照，不能替代整体验收。

桌面颜色检查曾在边缘附近失败；平坦区域选择由中心 5×5 源像素改为输出像素范围的 17×17 邻域，24 级容差不变，复核通过。确定性颜色夹具单独通过，不能据此声称其他场景的有损色差全部解决。失败与复核日志均保留，基准报告使用运行标识避免覆盖原始结果。

当前 Windows 包和检查日志见[交付记录](native-cleanup-20261205.json)。便携包在独立解压目录、系统 PATH 与隔离 WebView2 数据目录下启动，验证包内运行库和原配置不变。NSIS 仅解包验证，未运行安装器；应用 EXE 与构建输出只有 Tauri UNK→NSS 的三个标记字节不同，其余逐字节一致，服务、DLL 与许可证核对哈希。此机器已有 WebView2，不等于干净系统验收。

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

Mac 双机交互及系统生命周期、NVENC/AMF、双显卡、Android 设备、双机网络压力、实际输入到显示 P95/P99、干净系统安装及长期内存/显存稳定性仍待验收。主验收目标是 1080p60、12Mbps、有线 RTT≤5ms 下呈现至少 58fps，采集到提交 P95≤50ms/P99≤80ms，并通过显示时间戳或高速摄影比较输入到显示。虚拟 HID、虚拟显示器、HDR、4:4:4 与麦克风不在本轮范围。

当前决定分别由[媒体](../.agents/notes/implemented/architecture/2026-12-05-uu-media-pipeline.md)、[网络](../.agents/notes/implemented/architecture/2026-12-05-uu-network-control.md)、[输入](../.agents/notes/implemented/feature/2026-12-05-uu-input-cursor.md)和[Metal](../.agents/notes/proposed/architecture/2026-12-05-native-metal-cleanup.md)笔记记录。Metal 笔记保留 proposed，待双机交互、系统生命周期及长期资源验证补齐后再迁移状态。

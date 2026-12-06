# 原生低延迟 v3 实现与验收

本次使用 UU 分析报告中的机制作为实现参考；未知参数和静态推断不作为 UU 的已知默认值。保留 Rust、VNT、QUIC、Tauri/Vue 和 `dragFullWindows=false`。协议为 **v3**，两端及 Android 共享协议一起升级，旧版本明确拒绝。

## 媒体链路

Windows 使用 DXGI 优先、WGC/GDI 兜底。BGRA 采集纹理在四槽池中发布，GPU 负责裁剪、缩放和 BT.709 limited NV12 转换。采集池持有 NT 共享句柄；编码器在同一适配器的独立 D3D11 设备打开纹理，用 keyed mutex 协调读取。避免 DXGI 等待阻塞编码上下文，也避免编码线程重新调用采集上下文复制。不能共享时保留经过探测的同步搬运和明确记录的 CPU 回退。

按适配器使用 NVENC、AMF 或 QSV，失败回退 MF、同格式软件编码。QSV 通过 VPL Dispatcher 分派 Intel 新旧运行时。本机 UHD 630 使用旧 Media SDK 实现，经 VPL 成功编码。能力必须通过真实样本，缓存身份包含 GPU、驱动及后端版本。重配结果区分热应用、未变、更换实例；不支持的参数不伪报成功，替代实例初始化失败保留原实例。

解码使用 FFmpeg D3D11VA，与 D3D11 渲染器共享设备和受保护上下文。四槽展示纹理与解码参考纹理分离，query 保留复制租约。flip-model 交换链最大帧延迟为 1，等待可显示后选最新帧；撕裂必须通过能力探测，不支持时同步呈现。保留同格式软解、设备重建和参考链恢复。

后续清理将 macOS 改为直接使用 Metal，移除 wgpu、WGSL、Windows D3D12 专用同步补丁及旧接口。两端共享 Rust 原生显示封装，保留各自 D3D11/Metal 实现。macOS ScreenCaptureKit 和解码输出分别通过四槽 GPU 复制池隔离系统/参考帧生命周期，GPU 完成裁剪、缩放和 NV12 转换后交给 VideoToolbox。CAMetalLayer 使用双 drawable 资源池，应用等待 GPU 完成及呈现回调后取得最新帧；遮挡时回调缺失允许 250ms 后重试。采集使用 ScreenCaptureKit 样本时间，GPU 完成时间不等于屏幕物理显示时间。Android 保持原生媒体路径。[macOS 构建与测试](macos.md)需要对应设备执行。

## 网络、画质与输入

连接包序号和发送时间配合默认 50ms 到达反馈。原生 UDP 使用到达趋势、丢包和 RTT 调节估计；QUIC/VNT 服从底层拥塞控制，避免再叠加一套发送定时器。多屏共享连接预算，音频有保留额度，FEC/RTX 不能占用音频保留尾部。RTX 上限是原始流量的 10%，FEC+RTX 合计 30%，网络包头计入发送开销。失败或取消的发送不创造重传额度，过期 RTX 不发送；参考链超时请求关键帧。

流畅优先为默认模式：优先保留交互帧率，再降低编码画质和分辨率档位。清晰优先保留分辨率，先降帧率。两种模式服从相同网络预算，采集率、编码提交率、编码器配置独立；持续健康 5 秒逐级恢复。分辨率档位不超过用户选择，不改变远端物理分辨率。

光标协议传输形状、热点、位置和可见性，支持彩色、半透明、单色和 XOR 像素；双方确认后才关闭画面内光标。Windows Raw Input 支持相对模式，累计位移和可靠边界快照避免合并丢位移。输入 250ms 保活、1 秒失效释放，失焦/隐藏/切屏清空未发旧输入并可靠复位。音频继续 WASAPI/Opus 的有界自适应队列，视频不等待音频追赶。

## 统计与原始数据

UI 和 JSON 导出包含各阶段 P50/P90/P95/P99、丢弃原因、卡顿次数及跨机器时钟误差。发送排队、首个实际到达包的发送等待、网络估计、重组、解码、显示等待、提交分别记录。丢失首包时首个到达包不一定是帧首包；FEC 重建不伪造原包发送时间。时钟样本过期时不计算单向网络或采集到提交时间。输入统计区分排队、系统输入提交及回执。

`VNT_VIDEO_TRACE_DIR` 可开启有界异步 JSONL 原始帧跟踪。256 条队列溢出记录 `traceDropped`，写入线程每 100ms 刷新；进程异常终止仍可能损失末尾缓冲。`actualDisplayUs` 保持空值，只有显示时间戳或高速摄影才能补充真实显示时间。

工作区初始身份、未提交源文件、二进制差异和旧包保存在 `.cache/uu-low-latency/baseline-20261205-164335/`。本轮测试日志和原始结果位于 `.cache/uu-low-latency/`。UU 并发、停用 UU、设备隔离及共享池测试分别保存，不用停用前后单次波动推断因果。

## 当前本机证据

工作区单元测试分批通过；整帧 RTX 在按真实包大小选择可支付目标后单独复核通过。集成测试包括端到端 25 项、音频 2 项、清晰模式降档/恢复 1 项、FEC 1 项、停止采集 5 项和本机加密 overlay 2 项。最终 Clippy 使用 `--workspace --all-targets --locked -- -D warnings` 通过；前端 lint、格式、254 项测试和构建通过。

UHD 630 的原生验证覆盖 QSV H.264/HEVC、D3D11VA、同格式软解、BT.709 limited 颜色、光标 alpha/XOR、透明 WebView、四槽池、暂停/尺寸变化/反复关闭、代次与恢复；交互桌面采集生命周期 3 项通过。QSV 测试中途改变码率返回 `Rebuilt { quality_applied: true }`，这是成功替换实例，不声明本机运行时支持热应用。运行库收集脚本 4 项测试通过。

Windows 11 / Intel UHD Graphics 630 / 驱动 31.0.101.2140，1920×1080、60fps 目标、12Mbps，每种编码 1200 帧，排除 20 帧预热：

| 编码  | 提交 fps | 采集到提交 P95 ms | P99 ms | 稳态订阅丢弃 |
| ----- | -------: | ----------------: | -----: | -----------: |
| H.264 |    59.48 |             29.05 |  35.05 |            0 |
| HEVC  |    59.43 |             30.27 |  39.11 |            0 |

帧率和分位数覆盖全部 1180 个稳态帧，原始数据与环境身份见[本机测量记录](low-latency-v3-windows-20261205.json)。原生 GPU 裁剪缩放、最终帧平坦颜色样本比较通过，编码过程没有触发 CPU 像素缓存。该测试在同一进程串行执行真实采集→编码→解码→提交，未包含网络或扫描输出，也不是同两台机器的旧版本对照，**不能算整体验收完成**。

`release-bench-v40.log` 保留一次 H.264 最终帧桌面采样点超出 24 级颜色容差的失败。加入源图邻域诊断后，`v41` 在相同容差下通过；该单点未复现，不能据此认定原因。确定性颜色夹具已通过，其他画面下的有损色差仍纳入实机验收。

## 复现与待验收

```sh
python scripts/build-video-deps.py
npm test
npm run build
cargo test --workspace --lib --bins --no-fail-fast
cargo test -p vnt-net --test video_repair
cargo clippy --workspace --all-targets --locked -- -D warnings
# 交互桌面的原生生命周期和回退验证
cargo test -p vnt-render -- --include-ignored --nocapture --test-threads=1
cargo test -p vnt-codec native_vendor_samples -- --ignored --nocapture --test-threads=1
cargo test -p vnt-codec native_nv12_matches -- --ignored --nocapture --test-threads=1
# 长样本性能验证前关闭其他媒体负载，保存运行环境
VNT_CAPTURE_BENCH_FRAMES=1200 cargo test -p vnt-render --release capture_vendor_encode_decode_present_and_color -- --ignored --nocapture --test-threads=1
npm run build:portable
npm run build:installed
```

本机 FastCtx/Git Bash 启动的 MSBuild 出现临时目录 `UnauthorizedAccessException`。使用 PowerShell 并为构建进程设置 `TEMP`、`TMP` 和 `SystemTemp` 为 `D:/vnt-remote/.cache/tmp` 后原生依赖可构建；这不修改机器级环境变量。

便携包使用完整解压目录启动，限制 PATH 为 Windows 系统目录并隔离 WebView2 数据目录；主窗口响应正常，FFmpeg/VPL/MSVC DLL 确认从包内加载，现有用户配置的哈希未变。报告为 `.cache/uu-low-latency/portable-v3-startup.json`，包清单及 SHA-256 为 `portable-v3-package.json`。该机器已有 WebView2，仍不等于干净系统验收。旧 ZIP 无法原子替换时，打包脚本保留旧文件并明确输出带 UTC 时间的新包路径。

安装版主程序与服务已构建，NSIS 包通过 7-Zip 完整性检查、解包及逐文件哈希核对；没有运行安装器。Tauri 内置下载停滞后使用工作区已有 NSIS 3.13/插件缓存，哈希与 Tauri CLI 2.12.4 官方源码一致。单独 `tauri bundle` 应附带 `--no-binary-patching`，因为 `tauri build` 已写入 NSIS 标记；本次重复补丁警告后确认未补丁标记为 0、NSIS 标记为 2，包内 EXE 与最终输出哈希一致。证据为 `.cache/uu-low-latency/installed-v3-package.json`。

原 Windows v3 交付文件为 `target/release/bundle/portable/vnt-remote-0.1.0-windows-x64-low-latency-v3-portable.zip` 和 `target/release/bundle/nsis/vnt-remote_0.1.0_x64-low-latency-v3-setup.exe`，不包含后续 Metal 与旧实现清理。原始构建日志保留下载、临时目录和 ZIP 替换失败，后续成功阶段另存，不覆盖失败证据。

包路径、SHA-256、验证日志与未执行项目汇总见[交付清单](low-latency-v3-artifacts-20261205.json)。

NVENC、AMF、双显卡、macOS、Android 设备、双机网络压力与窗口拖动、真实输入到显示 P95/P99、干净系统安装及长时间内存/显存稳定性需要对应环境，保持待验收。虚拟 HID、虚拟显示器、HDR、4:4:4 和麦克风不在本轮范围。

决定与真实备选分别记录在[媒体](../.agents/notes/implemented/architecture/2026-12-05-uu-media-pipeline.md)、[网络](../.agents/notes/implemented/architecture/2026-12-05-uu-network-control.md)、[输入](../.agents/notes/implemented/feature/2026-12-05-uu-input-cursor.md)笔记中。

## 原生后端清理验证

`native-cleanup-check.log` 与 `native-cleanup-clippy.log` 记录 Windows 全工作区编译和 Clippy 通过。前端 254 项、lint、生产构建与格式通过。`native-cleanup-tests.log` 中采集 34 项、编码 46 项及主机 154 项通过；吞吐项在批量运行时基线不足（7fps），`native-cleanup-throughput.log` 独立复核为 12.5fps / 14fps，通过原阈值。这不是双机性能结论，也未据此调整产品代码。

`native-cleanup-gpu.log` 中 7 项通过，桌面颜色检查在邻近边缘处失败。旧检查仅确认中心 5×5 源像素平坦；现在按输出像素范围检查 17×17 邻域，并保留原 24 级色差容差，`native-cleanup-capture-v2.log` 复核通过。确定性颜色夹具单独通过；有损边缘质量仍需实机评估。后续基准报告使用时间与进程标识避免覆盖原始记录。

macOS Rust 原生接口包装完成宿主机元数据编译检查；这不编译 Objective-C++、不链接 Apple 框架，也不证明 Mac 目标可构建。新 Metal/VideoToolbox 原生测试和 Mac 检查脚本已加入，真实 Mac 编译与设备结果仍为空。对应[后端决定](../.agents/notes/proposed/architecture/2026-12-05-native-metal-cleanup.md)保留 proposed，待该验证完成再迁移状态。

清理后的 Windows 包、源码身份及检查范围见[本次交付记录](native-cleanup-20261205.json)。历史包的 SHA-256 不变；新包使用 `native-v3` 名称，便携包启动检查只启动解包副本，安装包检查只做解包及哈希验证。

新安装包 EXE 与构建输出只有 `__TAURI_BUNDLE_TYPE_VAR_UNK` → `NSS` 的 3 字节差异，符合构建日志中的 Tauri NSIS 标记补丁；除此之外逐字节一致。验证脚本严格检查唯一标记和完整文件，其余服务及运行库直接核对 SHA-256，没有将任意 EXE 差异忽略。

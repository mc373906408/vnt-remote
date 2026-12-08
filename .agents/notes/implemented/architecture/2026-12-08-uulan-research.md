# Agent Note: uulan 源码研究与 VNT Remote 借鉴边界

Status: implemented

研究基线暴露的 Mac 阻塞由[主机吞吐修复](../bug-fix/2026-12-08-macos-host-throughput.md)解决；下文保留修复前证据，后续结果见该笔记与性能说明。

## Problem

用户要求研究 [jizizr/uulan](https://github.com/jizizr/uulan)。它与 VNT Remote 都实现 Windows/macOS 原生远程桌面，公开的低延迟数据和 Mac 文件剪贴板值得核对。需要明确源码实现、作者测量和可复用机制，防止把不同测量口径或局域网假设带入现有架构。

本文研究已经完成；研究时未改变运行时代码。用户随后批准四阶段改进并选择协议 v4，实施约束见 [v4 接入](../../implemented/architecture/2026-12-08-uulan-v4-integration.md)。本篇继续持有研究快照与证据边界。

## Decision

沿用 VNT Remote 的传输、会话和原生显示边界，将 uulan 的 Mac 采集/编码调度、帧尾丢包检测、Mac 文件剪贴板和 4:4:4 作为机制参考，实施契约归属关联的 v4 接入笔记。GPUI 选型没有足够证据成为低延迟改造的前提。

借鉴机制继续遵守现有有界资源、编码参考链、输入顺序和显示计时约束；性能收益须由相同设备、场景和统计口径验证。

## 研究快照与证据层级

核对日期为北京时间 2026-12-08。

| 项目       | 本次确认的事实                                                                                                                                     |
| ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| 源码身份   | `main` 为 `b00dbf6d0f8c490d59e032c3014c72bf199e3af0`，提交时间 2026-12-08 08:33:59 +08:00                                                          |
| 仓库年龄   | GitHub 创建时间为 2026-12-06 01:51:35 +08:00；这是公开仓库年龄，不能据此推断代码开发时长                                                           |
| 社区快照   | 159 stars、23 forks、43 个提交，贡献者接口显示 1 位贡献者；数字会变化                                                                              |
| 已发布版本 | 桌面 `v0.4.0`，Android `android-v0.1.0`，iOS `ios-v0.1.0`                                                                                          |
| 桌面标签   | `v0.4.0^{}` 指向 `57e20023befe81c275093fe0eafd9f192b6d8e78`，早于研究的 main                                                                       |
| 许可       | [MIT](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/LICENSE)，复用实质代码需保留版权及许可文本，第三方依赖另行核对 |
| 支持方向   | Windows/macOS 互控；Android 与 iOS/iPadOS 目前是控制端                                                                                             |
| 网络定位   | IPv4 局域网直连；没有账号、信令、NAT 打洞、TURN 或公网中继                                                                                         |

源码证据使用固定提交链接，发布状态使用 [Releases](https://github.com/jizizr/uulan/releases)。桌面 v0.4.0 部分资源有后续替换记录；首次源码研究未检查安装包，后续本机对照单独固定下载包与二进制 SHA-256，仍不能用标签时间推断每个现存资源的构建提交。

正文区分代码可确认的机制、本机或公开 CI 的测试结果、README 中作者报告的设备性能。作者报告不等于本次独立复现。

## 实际架构

主界面使用 Rust + `gpui-kit = 0.12.0`。Windows 会话窗口采用 Win32/D3D11，Mac 会话窗口采用 Swift/AppKit。

| 模块                          | 职责与复用边界                                            |
| ----------------------------- | --------------------------------------------------------- |
| `crates/core`                 | Rust 协议、发现、设置、网络会话、重组/NACK、文件传输      |
| `crates/ui`                   | Windows/Mac 共用的 GPUI 主窗口与托盘                      |
| `client/src/host`             | Windows DXGI 采集、硬编、输入注入与系统服务               |
| `client/src/win`              | Windows 硬解、D3D11 显示、原生键鼠及文件剪贴板            |
| `host/Sources/UulanMac`       | Swift Mac 被控端、AppKit 会话窗口和平台集成               |
| `host/Sources/UulanAppleCore` | Mac/iOS 共用的视频显示、音频和连接协调                    |
| `crates/mobile-ffi`           | Mac/iOS 的 C 接口及 Android JNI，复用 Rust 控制端网络代码 |
| `mobile`                      | Kotlin/Compose Android 控制端、SwiftUI iOS 控制端         |

Mac 被控链路为 ScreenCaptureKit → IOSurface/CVPixelBuffer → VideoToolbox；默认 4:2:0 请求系统输出 NV12，缩小时可先保留采集尺寸再用 Metal 面积平均。Windows 为 DXGI → D3D11 Video Processor 缩放/转色 → 硬件编码。

Windows 普通 4:2:0 默认走厂商 Media Foundation MFT；NVIDIA 的直接 NVENC 路径主要用于 4:4:4，也可通过环境变量显式比较，不能把厂商名称都理解为三家独立原生 SDK 默认路径。Windows 控制端优先 MF 硬解，缺少 HEVC 系统解码组件时使用自带 HEVC 解析器与 D3D11VA。Mac/iOS 通过 `AVSampleBufferDisplayLayer` 提交码流，由系统视频链路解码和显示。自带 HEVC 实现围绕本项目码流约束设计，不能推断它支持任意 HEVC 文件。

入口：[编码选择](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/client/src/host/encoder.rs#L249)、[Apple 显示](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanAppleCore/ViewerVideo.swift#L223)、[协议](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/PROTOCOL.md)。

## 低延迟机制及其条件

### 原始帧取最新值与 Mac 编码提交

Mac 采集回调只替换一个 pending 原始帧，由独立编码线程提交，避免编码阻塞 ScreenCaptureKit。HEVC 最多两个在途编码帧；用历史编码时间估计，在前一帧预计完成前约 2ms 才提交第二帧，期间允许新采集覆盖 pending。发送积压超过约 25ms 时暂停提交原始帧。

这允许硬件继续工作，同时减少第二帧在编码器内部等待造成的画面陈旧。它比单纯设置 RealTime、关闭 B 帧更具体，但需验证吞吐、CPU 唤醒、关键帧及失效恢复。研究基线的 VNT Mac 编码在每帧后调用 `VTCompressionSessionCompleteFrames`，是可比较的调度差异；2ms 只适合作为实验起点。

源码：[JIT 提交与 pending](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanMac/Encoder.swift#L44)。VNT 对照为 `crates/vnt-macos/media.mm` 的 `Encoder::encode`、`crates/vnt-codec/src/videotoolbox.rs`。

### 大帧 pacing、帧尾心跳与 NACK

TCP 承担键盘、按钮、滚轮和剪贴板，UDP 承担视频、PCM 音频、鼠标移动、时钟同步和 NACK。文件另建 TCP 连接，避免占住可靠输入通道。

大帧按节奏发送；Mac 根据大帧与小帧丢包差异调节节奏，默认约 750Mbit/s，主要自适应范围 100–900Mbit/s。这是包发送节奏，不能等同于编码目标码率。视频和重传共同计入发送节奏，音频可优先发送。

每帧最后一个分片发出后立即发 `U_HEARTBEAT(last_frame_id)`；接收端可立即 NACK 尾部分片或整帧丢失，静态屏幕也不必等下一帧。帧尾标记本身可能丢失或乱序，VNT 若采用须保留空洞、静默超时和后续帧兜底，并绑定 stream/generation/epoch。

uulan 针对低 RTT 局域网选择 NACK，不做 FEC。VNT 的 RTX/FEC 共享预算、20–50ms 恢复期限和 QUIC/VNT 底层拥塞控制覆盖不同条件；这些现有机制继续约束移植候选。

源码：[帧尾重传测试](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/crates/core/src/net.rs#L1860)、[Mac UDP 发送](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanMac/UdpServer.swift)。

### Wi-Fi 尖峰与码率控制

控制端每 50ms Ping、每 500ms 报告遥测。控制器使用短窗口 RTT 最小值与基线比较，区分持续排队和部分采样被抬高的 Wi-Fi 尖峰。Mac 还区分编码、解码与网络压力；Windows 的实现以码率控制为主，两端算法不能当作完全相同。

NACK 重试采用“链路存活时间”：长收包间隔最多推进 2ms，减少 AWDL 短暂离开信道期间无效重复请求；每帧另有 400ms 墙钟上限。这是连续性和周期断流之间的取舍，不能直接覆盖 VNT 更短的交互期限。

uulan 提供可选 AWDL 控制脚本，需用户预先授权，结束会话后恢复。其对 AirDrop/AirPlay/接力的影响、信道和地区假设均需独立验证，本研究不建议默认关闭系统网络接口。

源码：[Windows RTT 码控](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/client/src/host/adapt.rs)、[Mac 自适应](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanMac/AdaptiveController.swift)、[接收计时](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/crates/core/src/net.rs#L1155)。

### 画质与原生交互

Mac 的 Metal 面积平均缩小针对 HiDPI 文字；源码仍等待 GPU 转换完成，“像素不经过 CPU”表示避免 CPU 像素回读，不能解释成完全无复制或无同步。

4:4:4 使用 HEVC 及双方硬件能力协商，失败退回 4:2:0；收益集中在代码、表格和彩色小字，代价是兼容矩阵和带宽。普通模式把远端光标形状交给本地系统光标显示，游戏模式发送相对位移；本地指针显示不等于远端应用响应零延迟。

文件实现包括独立连接、Windows OLE 流式虚拟文件、Mac `NSPasteboardItemDataProvider` 延迟拉取、重复粘贴缓存、取消清理及浏览远端文件。Mac 直接剪贴板粘贴单批超过 1GB 时回退菜单/普通传输；图片剪贴板尚不支持。

音频采用 48kHz 双声道 s16 PCM、5ms 一包，裸载荷约 1.536Mbit/s，仍有约 20–40ms 预缓冲；“不设抖动缓冲”是视频设计，不能泛化到声音。

源码：[GPU 缩小](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanMac/Scaler.swift)、[文件传输与测试](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/crates/core/src/files.rs)、[Mac 文件剪贴板](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanMac/RemoteFiles.swift)。

## 性能数字如何解释

[README 性能测试](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/README.md#性能测试)报告 Mac mini M4 被控、RTX 4060 Laptop Windows 控制的 34 次会话、6.2 小时、约 70 万帧：约 2K/100–144fps 的采集至显示数值为 8.3ms，4K/72–90fps 为 16.0ms。

表格数值是各 0.5 秒统计窗口的中位数，只纳入编码帧率达到目标 80% 以上、画面持续变化的窗口。8.3ms 对应“窗口平均延迟的中位数”，不能当作所有帧总体中位数，更不能泛化为所有会话的 P95。

Windows 在 `renderer.draw()` 返回后用当前 CPU 时间减去校准后的 capture 时间记录 e2e；`draw()` 调用交换链 Present。该指标未测到面板扫描与响应完成。Mac 的 shown 计数发生在向 `AVSampleBufferDisplayLayer` enqueue 时，也不是显示回调。作者另提供拍摄两块屏幕计时器的测试方法；当前已跟踪文件中未找到支撑表格的原始 telemetry JSONL 或同条件独立复现。

这些数据说明作者进行过具体设备上的分阶段调优，机制也能在源码定位；它们不能证明 uulan 比当前 VNT Remote 快多少。后续本机对照仅比较指定构建与场景下的收流吞吐；VNT 的合成源测试、双机测试和实际显示分位仍须分别引用。

源码：[Windows e2e 采样点](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/client/src/win/mod.rs#L1073)、[Apple 提交计数](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/host/Sources/UulanAppleCore/ViewerVideo.swift#L292)。

## 本机下载与 UU 会话对照

用户要求实际下载运行后，重新取得上游源码 `7902c18a387dbc0f59289a24c814b5e0dbda2eb0`（2026-12-08 16:27:10 +08:00），保留源码原样。以 Rust 1.99.1 构建 release 桌面失败于 `gpui-pre 0.3.15` 的未稳定 `std::mem::DropGuard`，因此媒体对照使用[官方 v0.4.0 Mac arm64 发布包](https://github.com/jizizr/uulan/releases/download/v0.4.0/uulan-macos-arm64.zip)。这不是对最新 main 自编译二进制的性能验收。

包 SHA-256 为 `375a4319d861fc14bead5c58d608d075892a0162b7407f5ecef0ad40576230e6`，其中可执行文件为 `681df4e960ed76aac2e51089cf3afb3b8e2b17b5fc8c80de255b7df436ab3cba`；应用签名校验通过。`v0.4.0` 的标签对象是 `f336c04042c72e60017dbfbb518e70b664694feb`，剥离后的源码提交是 `57e20023befe81c275093fe0eafd9f192b6d8e78`，不把标签对象写成构建提交。VNT 修复前工作区以 release 构建，父提交为 `c8d1ea541ac86568b056ee8f84e228102737d656`，测试可执行文件 SHA-256 为 `3792d1d1edab01dfdca0651279bd8e24cdf3c24ed3c40da81f01325e48efa07e`。

条件为 M1 Pro、120 Hz 内置屏、逻辑桌面 1800×1169、真实采集 3600×2338；两项目都请求 SDR 420、HEVC 硬编、144 fps、30 Mbps，使用同一约 119 Hz 动画。用户先保持 UU 会话，再按约定暂时断开，始终保留 UU 服务。各阶段以相同顺序串行运行 uulan UDP、VNT UDP、VNT TCP、VNT UDP、uulan UDP；每项预热 3 秒、采样约 20 秒，不并行构建。uulan 使用 headless 计数，VNT 计至本地 WebSocket 测试桥，均不包含解码和显示。

| 收流路径               | UU 连接时平均 fps | UU 断开时平均 fps |
| ---------------------- | ----------------: | ----------------: |
| uulan UDP，第 1 / 2 轮 |     30.89 / 30.65 |     30.86 / 31.32 |
| VNT UDP，第 1 / 2 轮   |     19.55 / 19.55 |     19.60 / 19.55 |
| VNT TCP                |             19.55 |             19.60 |

uulan 的目标自动由 144 经 48、40 降到 30 fps，码率由 30 降至约 8 Mbps；日志标为编码负载，前段约 54–56 fps、后段约 24–25 fps。因此约 31 fps 是包含自动降档的窗口均值，不能将前四秒短测约 50–52 fps 当作持续性能。双方没有报告网络丢包。UU 断开后窗口均值变化约 0.1–1%，这次对照未显示 UU 会话是低帧率主因；不能推出 UU 后台服务没有任何开销，也没有证明 90/144 fps 不可达到。

研究基线的 uulan 优先编码速度，VNT 默认均衡档，两边自适应策略也不同，不能将差值归因于某个协议或采集机制。额外的 macOS `sample` 诊断未取得线程调用栈，不能据此定位阻塞函数。后续独立计时确认权限预检平均约 16.6ms，便携主机还漏装重建后的异步回调；修复及原生收流对照由[主机吞吐修复](../bug-fix/2026-12-08-macos-host-throughput.md)持有。原始两组日志、脚本、动画源码、二进制身份和汇总保存在 `target/uulan-comparison-20261208/`；复现约束见[视频性能验证](../../../../docs/performance.md)，本项目此前的合成源和参数验收见[独立色度与 HDR](2026-12-08-independent-chroma-hdr.md)。

## 使用与移植边界

1. **传输不加密。** Hello 直接携带密码，画面、输入、剪贴板和文件为明文；保存的密码也在 JSON 中。UDP 使用当前 32 位 token 加 TCP 对端 IP 校验来源，这有会话绑定作用，但没有密码学完整性或保密性。跨公网能力需要重新设计或依赖已验证的安全隧道。
2. **授权较粗。** 登录会话可以向 Downloads 放文件，并浏览/下载被控登录用户可读取的文件。Windows 服务读当前登录用户配置并以 SYSTEM 启动被控进程，文件浏览则模拟登录用户；这和 VNT 的服务私有配置、控制及剪贴板权限分离不同。
3. **相对输入会丢增量。** Rust 发送 `seq + i16 dx/dy`，Windows/Mac 接收端读取但不使用 seq 去重，直接注入增量。丢包会丢位移，重复包会重复执行；这是源码语义推断，未做实体鼠标复现。VNT 的累计位移、可靠边界和 1 秒输入租约应保留。
4. **接收资源上限需加强。** `Asm::init` 按 `u16 count × 1376` 预分配，`on_video` 没有额外较小的分片上限；最多 256 个待重组帧不等于总字节预算。单个最大 count 可分配约 86MiB，不能原样替换 VNT 的 32MiB/16 pending 边界。这是已认证会话内的资源边界观察，未进行压力攻击测试。
5. **功能范围较窄。** 同时只允许一个控制端，新连接顶替旧连接；多显示器通过切换重新建流，没有 VNT 的多屏并行独立窗口。没有 Linux 桌面端，手机端目前只控制电脑。
6. **平台分发仍有差异。** Mac 自签名证书用于稳定 TCC 身份，不等于 Apple Developer ID 签名或公证；Windows 未代码签名，iOS 为未签名 IPA。Windows/Mac 互控有作者使用报告，Windows/Windows、Mac/Mac 测得较少。Mac 编码还使用尽力设置的私有 `ThroughputMode` 属性，移植时需独立评估支持和分发约束。

这些限制主要来自项目明确选择的可信局域网定位，不能用短期 stars 增长或 CI 成功替代对应的安全与设备验收。

证据：[README 限制](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/README.md#限制和已知问题)、[Hello 明文密码](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/crates/core/src/net.rs#L814)、[相对输入接收](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/client/src/host/udp.rs#L255)、[重组分配](https://github.com/jizizr/uulan/blob/b00dbf6d0f8c490d59e032c3014c72bf199e3af0/crates/core/src/net.rs#L1064)。

## 与研究基线 VNT Remote 的对照

本机 VNT 源码基线为 `c8d1ea541ac86568b056ee8f84e228102737d656`。以下是源码能力对照，不能解释为已经完成相同场景的性能测试。

| 方面         | uulan 当前实现                                   | VNT 研究基线及结论                                                                  |
| ------------ | ------------------------------------------------ | ----------------------------------------------------------------------------------- |
| 原生视频     | Windows D3D11、Apple 系统视频显示                | 已有 D3D11/Metal 与透明 WebView；换 GPUI 的收益需要另证                             |
| Mac 采集编码 | 默认 NV12，条件性 Metal 缩小，HEVC 异步 JIT 提交 | BGRA 原生帧、有界应用复制、Metal 转 NV12、每帧 CompleteFrames；优先测量这一差异     |
| 修复         | 帧尾心跳、UDP NACK，低 RTT LAN 假设              | 已有 NACK、FEC、依赖和代次管理；可评估帧尾信号，无需重复建设基本修复                |
| 拥塞控制     | RTT 最小值、LAN pacing，Mac/Win 算法不同         | 已有 50ms 逐包反馈、延迟趋势、联合预算；可补充 Wi-Fi 回放，不能叠加第二套 QUIC 码控 |
| 输入         | 本地系统光标、UDP 相对增量                       | 已有独立移动、累计位移、可靠边界、租约；现有丢包语义更适合保留                      |
| 网络与多屏   | LAN 单控制端，原地切换一条流                     | VNT/QUIC/直连，支持并行多屏；不能直接替换会话模型                                   |
| 文件剪贴板   | Windows/Mac 双向文件、远端浏览，暂无图片同步     | 当前涉及 Mac 支持文字/图片，文件复制仅 Windows；Mac 文件是明确新增候选              |
| 编码范围     | H.264/HEVC，条件支持 4:4:4                       | 另有 AV1 与软硬件回退，显示探测当前限定 8-bit 4:2:0；4:4:4 须端到端扩展             |

研究形成并获用户批准的优先顺序：

1. **先做 Mac 采集/编码实验。** 把直接 NV12、缩小过滤器、低延迟 H.264 模式、HEVC 提交调度分别比较，避免一次改变多个变量。保留区域采集、多屏共享、资源租约和硬件失败回退。
2. **再做帧尾丢包检测实验。** 重点测静态画面尾包/整帧丢失，以及标记与数据乱序。现有路由、编码代次和预算必须参与校验。
3. **单独设计 Mac 文件剪贴板。** 定义批次上限、取消、重复粘贴、系统剪贴板防回环及文件浏览权限，和现有图片剪贴板共同验证。
4. **按文字质量需求评估 4:4:4。** 先建立真实硬件样本探测和 4:2:0 回退，再比较文本质量、码率和延迟；不能只增加 UI 开关。

## 关联笔记审计

已有标题里的“UU”指此前商业 UU 远程的静态分析，不等于此次开源 uulan 研究。不能把这次发现追溯为旧方案已经采用的事实。

- [媒体链路](../../implemented/architecture/2026-12-05-uu-media-pipeline.md)：部分重叠。继续持有最新帧、GPU 租约、编解码回退和显示计时边界；本篇持有 uulan 证据及候选差异，互链保留。
- [网络控制](../../implemented/architecture/2026-12-05-uu-network-control.md)：部分重叠。继续持有共享预算、反馈和恢复期限；本篇不更改这些决定，互链保留。
- [输入与光标](../../implemented/feature/2026-12-05-uu-input-cursor.md)：部分重叠。继续持有累计输入、可靠边界和租约；本篇记录不直接采用 uulan 增量模型的原因，互链保留。
- [Mac 原生后端](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)：部分重叠。继续持有现有实现和设备验收缺口；本篇增加可比较的采集/编码路径，互链保留。
- 其余活跃修复、流程及测试笔记持有锁、窗口、构建和断言等决定，与本次项目选型无关；没有需要吸收或否掉的同主题提案。检索未发现相关 rejected 记录，没有移动、删除或归档旧篇。

## Alternatives considered

- **直接以 uulan 为新基础。** 可以一次获得原生桌面和手机端、Mac 文件剪贴板、4:4:4，MIT 也允许复用。但需重建加密、VNT/QUIC、并行多屏和输入保障，还要迁移现有功能；当前研究不足以支持整体替换。
- **把主界面改为 GPUI。** 能减少 WebView 依赖，并让主窗口和原生 UI 风格一致。但 VNT 的媒体已经绕过 WebView，尚无同条件测试证明界面更换能减少媒体延迟；优先测量采集、编码和网络的具体差异。
- **直接采用 uulan 的 LAN 传输和恢复常量。** UDP NACK、长 GOP 和高 pacing 速率在千兆低 RTT 网络上简单有效，但与公网/VNT/QUIC、多屏总预算和短交互期限不同。采用机制候选，参数和资源边界继续以本项目条件验证。

## Verification

研究 checkout 位于 `/tmp/uulan-research-20261208.gXtZMC/uulan`，固定为上述 b00dbf6 提交。本机运行：

```sh
cargo test --locked -p uulan-core -p uulan-mobile-ffi
```

退出码 0，共 63 项通过：core 61 项、mobile-ffi 2 项。覆盖帧尾 NACK、文件传输/取消/路径处理、文件浏览、设置、布局和 FFI；没有运行桌面录屏、输入注入、系统剪贴板、系统服务或移动设备安装。

[桌面 CI 47954987634](https://github.com/jizizr/uulan/actions/runs/47954987634)对应 b00dbf6，Windows 与 macOS 的测试和打包均成功。日志分别为 Windows 13+61+2 项、Mac 1+61+2 项通过，不能把它们全部解释为硬件媒体验收。相同提交的 Android/iOS CI 也成功；iOS 工作流主要构建未签名 IPA，不代表实体设备验收。

当前仅有 [Issue #1](https://github.com/jizizr/uulan/issues/1)报告 Mac 控制 Windows 时鼠标失效。作者解释可能为 UIPI/管理员窗口权限隔离，并建议安装服务或提权；main 增加了对应提示。Issue 仍打开，缺少报告者复验，不能标成已解决。

## 证据与后续测量边界

- 研究交付有固定源码身份、许可与发布边界，明确作者报告、本机测试和源码推断；关联笔记互链，结构/格式/归档校验通过。
- 后续比较 Mac 性能时，以相同设备和场景比较 1080p60 与可达到的 4K HEVC 档位，保留原始日志，分别记录采集、转换、编码排队、输出、接收、提交 P50/P95/P99 和吞吐。实际屏幕时间另测。
- 帧尾候选须覆盖标记丢失、乱序、整帧丢失、旧代次、多屏与预算耗尽；不放宽既有恢复期限或内存上限来制造通过。
- 文件和 4:4:4 的协商、权限、失败回退及设备验证由关联 v4 接入笔记持有；本篇不把后续实施结果反写为研究阶段的证据。

## Consequences

项目公开历史较短、维护集中、功能变动快，源码和发布资源必须分别固定身份。直接复用 Swift/Rust FFI、厂商 SDK、手写 HEVC 解析器会增加平台与生命周期维护面。

收益在于把可验证的调度、丢包检测和文件集成拆成候选，减少重复摸索；代价是需要同条件双机实验和硬件矩阵，不能仅凭阅读代码批准性能迁移。3600×2338 的本机收流对照已经完成，但作者报告的 8.3ms、跨机 4K 高帧率、AWDL 行为、真实文件粘贴与长时间可靠性仍缺独立复现；本项目的实现与验证结果见关联 v4 接入笔记。

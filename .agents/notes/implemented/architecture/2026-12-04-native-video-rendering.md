# Agent Note: 原生视频解码与桌面 wgpu 渲染

Status: implemented

后续原生 Metal 与两端旧实现清理由[原生后端决定](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)接管相关后端选择，本文其余约束与历史证据保留。

## Problem

桌面视频通过回环 WebSocket 进入 WebCodecs，再由 rAF 绘制 Canvas。显示和输入发送受 WebView 调度影响，无法独立控制解码资源与 GPU 生命周期。此次迁移保持 Tauri/Vue、被控协议、多屏归属及 dragFullWindows 默认值。

## Decision

Windows 的 D3D12/wgpu 后端与专用 FFmpeg 同步补丁由[Windows D3D11 媒体方案](../../implemented/architecture/2026-12-05-uu-media-pipeline.md)部分取代；本篇继续保留 Tauri/Vue、macOS Metal、模块归属、四槽生命周期和软解兜底的理由。协议、网络与输入扩展分别见[连接级预算](../../implemented/architecture/2026-12-05-uu-network-control.md)和[输入与光标](../../implemented/feature/2026-12-05-uu-input-cursor.md)。下述旧 Windows 验证记录属于 2026-12-04 基线。

Windows 使用 FFmpeg D3D12VA 与 wgpu 的同一 D3D12 设备，在 GPU 内复制到独立纹理池后显示；macOS 使用 VideoToolbox 和 CVMetalTextureCache 映射，再通过 wgpu Metal 显示。硬解禁止 CPU 回读。软件兜底上传 YUV 平面。按流管理代次、关键帧恢复与最新帧槽；网络接收线程不等待解码或显示。

透明 WebView 覆盖原生视频面，界面只传视口、输入和状态。会话与显示接口不暴露 GPU 句柄。未来浏览器直接使用 WebCodecs/WebGPU，本次仅留接口。Android 保留既有原生输出契约。Windows portable 改为含运行库的 ZIP。

`crates/vnt-render` 负责进程内 FFmpeg 解码和 wgpu 显示；Tauri 的 `video.rs` 负责 MediaSink 入队、连接和窗口归属校验。前端通过 `remote-contracts.ts` 使用会话/显示接口，桌面实现只在 `main.ts` 注入。应用不启动外部解码进程，GPU 句柄和 AVFrame 不进入 IPC。Android 原生媒体路径不依赖本模块。

## 同步与生命周期

Windows 的 FFmpeg 和 wgpu 共用 D3D12 设备，COPY 队列完成到独立纹理池的复制，纹理在 COMMON 与 COPY_SOURCE/COPY_DEST 之间转换。wgpu 采样后转回 COMMON；GPU 完成回调释放显示租约。最多四个复制槽，显示阻塞时丢弃展示输出并继续维护解码参考链。初版采用 CPU 等复制完成，以简化解码参考纹理释放的证明；这项同步选择由[CrossDesk 调度修复](../bug-fix/2026-12-04-crossdesk-frame-pacing.md)的双向 GPU 队列 fence 和在途 AVFrame 租约取代。后者同时拥有协议版本 2、采集到编码 GPU 输入及 CBR 低延迟参数的新决定；本篇的平台、界面和模块边界继续成立。

macOS 使用 CVMetalTextureCache 映射 VideoToolbox 的双平面缓冲，持有 AVFrame/CVPixelBuffer/CVMetalTexture，直到 GPU 完成。FFmpeg 的可复现补丁强制 VideoToolbox 硬件解码并声明 Metal 兼容缓冲，避免把系统软件解码误报为硬解。NSView/CAMetalLayer 在主线程创建和移除；关闭窗口先停止显示线程。

每流独立维护压缩队列、代次和关键帧等待；8 帧或 100 ms 积压使参考链作废并请求关键帧。收包时间从 MediaSink 入队时计算。待显示槽仅保留最新帧，已提交帧的 GPU 租约另行等待完成。初始化失败直接按相同编码软解；成功输出后发生硬解错误先重建一次，再永久降级该流。设备丢失重建设备和显示面，并使所有流等待新关键帧。窗口绑定 token 和串行通道使旧异步完成不能关闭或覆盖新绑定。

鼠标移动直接进入输入批处理；仅合并相邻移动，按键/按钮/滚轮保持边界。至多一个发送 IPC 在途，有界队列溢出结束对应会话，由服务端释放按住状态。`dragFullWindows` 默认值仍为 false。

## 构建边界

wgpu/wgpu-hal 固定 30.0.2，FFmpeg 9.0.3、dav1d 1.5.5 的源归档 SHA-256 和构建配方位于 `scripts/build-video-deps.py`。Windows 使用 Rust MSVC 目标、cl.exe 和 MSVC 链接器，MSYS2 仅提供 shell/make/nasm/pkg-config；macOS 使用 Xcode clang。MSVC 的选择用于平台集成与 ABI 一致性，不构成比其他编译器更快的证据。

Windows ZIP 和安装版携带 avcodec/avutil DLL、app-local CRT 与许可证；macOS `.app.zip` 把 dylib 放入 Frameworks，设置 @rpath 并从 dylib 到 app 顺序签名。固定源码和工具版本不等于跨 MSVC/SDK/Xcode 版本逐字节一致。

## Testing

本机 Intel UHD Graphics 630 / 驱动 31.0.101.2140 上，三种编码软解与 GPU 导入通过，H.264 和 HEVC D3D12VA 硬解通过；该设备不支持 AV1 硬解，能力探测如实报告。能力探测必须解码一帧并导入纹理，打开 codec 成功不算支持。

合成 BT.709 limited 彩条验证 GPU 转色、非零裁剪、缩放和黑边；GPU 像素回读仅位于测试。自动测试覆盖积压恢复、首次输出后硬解重建与软解降级、旧代次丢弃、分辨率变化、暂停和关闭；Windows 原生窗口通过连续提交、调整尺寸及重复创建销毁检查。前端 249 项测试通过，覆盖不等待 rAF、拥塞时按顺序合并移动、视口 DPI、旧代次和屏幕切换确认。Tauri 后端 44 项测试通过。独立 GPU 时间戳用于转色/缩放耗时，收包至提交、等待提交、CPU 提交时间与实际显示延迟分开报告。

本机另通过负步长上传、主动销毁设备后恢复显示、透明 WebView 遮罩与原生画面的屏幕像素合成测试。合成测试使用独立集成测试二进制并链接 Common Controls v6 manifest；Tauri 默认仅为应用二进制嵌入 manifest，缺失时 WebView 依赖会在进入测试前加载失败。测试页在 about:blank 已加载时主动填充 DOM，避免错过 DOMContentLoaded 而把空页面误判为合成故障。

`scripts/generate-video-benchmark.py` 与显式忽略的完整尺寸测试使用两秒 H.264 帧间码流，覆盖 1080p60、4K60、1080p120 的硬解与软解。Release 串行解码/绘制/GPU 完成的硬解整帧工作 P95 分别为 11.87/18.74/7.15 ms，4K60 在此测法下超过帧预算；没有旧渲染器基线，不推断相对提升或实际显示帧率。测量方法、原始报告和复现命令在[构建验证文档](../../../../docs/native-video.md)。

MSVC portable Release ZIP 已核对依赖并在新目录、仅含系统目录的 PATH 下启动，avcodec/avutil 与 MSVC CRT 从包内加载。Windows 打包显式调用系统 bsdtar，避免 MSYS2/Git 的同名 tar 把盘符解释为远端主机。后续 CrossDesk 修复使用同一发行配置重新编译应用与服务，并生成 NSIS 3.13 安装器；Tauri 自动下载超时后，通过官方校验值验证归档和插件并放入本机工具缓存。安装器只构建和校验，未运行安装流程。

## Alternatives considered

- 保留 WebCodecs/Canvas：平台适配最少，但无法将视频调度从 WebView 中独立出来。
- Windows 直接导入解码参考纹理：省一次 GPU 复制，但解码参考帧和显示同步相互耦合；首版使用独立纹理池。
- 浏览器复用 wgpu/WASM：可共用绘制代码，但当前浏览器视频外部纹理接口不完整；未来使用浏览器原生 API。

## Consequences

视频不再经过桌面 WebCodecs/Canvas/本地视频 WebSocket，输入调度独立于显示刷新。代价是自管 GPU 生命周期、原生窗口叠加、FFmpeg 构建补丁和运行库打包，并承担一次 Windows GPU 内复制。软解采用有界平面纹理缓存；统计的 GPU 回读只含两个时间戳，不包含像素。

尚无迁移前后同机同网的 1080p60、4K60、1080p120 或端到端拖拽延迟分布，不能据此宣称性能提升。真实显示时间、完整多屏/全屏/控制权交接、长期内存显存、干净系统安装启动仍需验收。用户确认当前没有可用 Apple Silicon Mac，先完成本机可验证部分；macOS 编译/签名/显示及双平台线上 CI 未在本机验证。硬解主路径无 CPU 像素回读，不代表尚未测试的 GPU/驱动均兼容。

迁移初次验证曾触发 `encoder_bitstreams_have_verified_references_and_forced_resets` 的 HEVC 第 32 帧断言，当时保留原编码行为并记录失败。后续 CrossDesk 修复明确设置无 B 帧和低延迟编码参数后，该原始测试通过，未删除或弱化断言。历史审计：首次提出时 `.agents/notes` 无相关活跃记录；本篇承接已批准迁移，后续部分取代的决定与上述修复笔记互链。

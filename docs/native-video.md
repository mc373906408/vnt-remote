# 原生视频构建与验证

Windows x64 使用 Rust MSVC 目标、MSVC C/C++、D3D11VA 和原生 D3D11 显示。
macOS 14+ arm64 使用 Xcode clang、VideoToolbox 和原生 Metal。
固定源码版本及 SHA-256 在 `scripts/build-video-deps.py`；应用不启动 FFmpeg
子进程，也不依赖机器安装 FFmpeg。两端共用 Rust 原生 GPU 接口，不再依赖 wgpu。
当前协议为 v3；Windows 厂商编码、共享采集池和验收边界见[低延迟 v3](low-latency-v3.md)。

## 构建

Windows 安装 Visual Studio C++ 桌面开发工具、Windows SDK、Python 3.12、
MSYS2 的 make/nasm/pkgconf/diffutils。默认 MSYS2 路径为 `C:/msys64`，
可用 `VNT_MSYS2` 指定。FFmpeg/dav1d 最终由 MSVC 编译；MSYS2 仅运行构建工具。
Rust 编译既有编码模块时也须能在 PATH 找到 nasm。

macOS 安装 Xcode command-line tools、Python 3.12、nasm、pkg-config。

```sh
python scripts/build-video-deps.py
npm ci
npm run build
cargo check -p vnt-remote
npm run build:portable
```

源码、构建工具和 SDK 位于 `.cache/native-video`。可通过 `VNT_VIDEO_SDK`
覆盖 SDK 路径。`--force` 重新配置 FFmpeg；完全复现时使用新的工作区/cache，
同一 MSVC/SDK 或 Xcode 版本。清单固定源归档、校验和及 Meson/Ninja 版本；
不同系统工具链的输出不承诺逐字节一致。

Windows ZIP 携带 avcodec/avutil、VPL Dispatcher DLL、Microsoft app-local CRT 和许可证。
安装版使用同一运行库。macOS app 的 dylib 位于 Contents/Frameworks，使用
@rpath，在应用签名前先签 dylib。开发产物保留本地 SDK rpath。

## 自动验证

```sh
npm test
cargo test -p vnt-render
# 有 GPU 的开发机，执行真实解码、GPU 转色/裁剪/缩放校验：
cargo test -p vnt-render -- --include-ignored --nocapture --skip windows_full_size_interframe_benchmark
# Windows 交互桌面：透明 WebView 覆盖原生 D3D11 的合成像素验证
cargo test -p vnt-remote --test native_video -- --ignored --nocapture
# Windows 完整尺寸帧间码流测试；生成器仅用于开发，需要带 libx264 的 FFmpeg CLI
python scripts/generate-video-benchmark.py
cargo test -p vnt-render --release windows_full_size_interframe_benchmark -- --ignored --nocapture
```

内置测试码流来自合成色块。GPU 颜色测试的回读只存在于 `cfg(test)` 中；
正式硬解路径仅做 GPU 内复制/纹理映射。硬件能力检查实际解码一帧并导入纹理，
表示 8-bit 4:2:0 能力；分辨率、profile、10-bit 和驱动恢复仍须实机覆盖。

## 计时与验收边界

原生统计中的解码耗时、等待提交、交换链 acquire、绘制提交和收包至提交 P95 均为本机时间。
Windows 复制由共享设备的受保护上下文排序，query 保留解码参考帧租约至复制完成。
阶段时间使用单调时钟；只有后端确实提供 GPU 时间戳时才报告 GPU 绘制耗时。
调用 present 成功只表示提交，不能据此宣称像素已显示。实际显示/拖拽延迟需
高速摄影或显示时间戳测量；迁移前后的同机同网基线需分别记录。

验收覆盖 H.264/HEVC/AV1、关闭硬解、硬件初始化失败、运行中失败、分辨率改变、
设备丢失、关键帧恢复、多屏窗口与反复连接。另检查不同 DPI、跨显示器、最小化、
全屏浮条和错误遮罩。1080p60/4K60/支持时的1080p120记录 CPU、显存、解码、
GPU、待显示时间和端到端拖拽分布。macOS、完整远程交互及干净系统安装的结果
必须来自对应环境，Windows 单元测试不能代替这些验收。

浏览器仅预留 `remote-contracts.ts` 会话/显示适配器，未来使用浏览器原生
WebCodecs + WebGPU。当前没有网页控制页面或浏览器网络接入。

## 2026-12-04 历史验证记录

下文保留上一轮 D3D12/wgpu 的原始证据和产物身份，不代表当前 Windows v3 的实现或包。

2026-12-04，Windows 11、Intel UHD Graphics 630（31.0.101.2140）：三种编码软解、
H.264/HEVC D3D12VA 硬解、彩条转色/裁剪/缩放、原生窗口提交/调整尺寸/销毁通过。
补充验证了负步长、设备主动销毁后重新创建并输出、透明 WebView 蓝色遮罩与
底层原生绿色视频同时可见。7 项原生功能测试、1 项完整尺寸码流测试与
1 项 Tauri/WebView 合成测试通过；这些 GPU 测试需要交互桌面，常规 CI 默认忽略。
AV1 硬解不受此 GPU 支持，使用 dav1d。前端 249 项与 Tauri 后端 44 项测试通过。
后续 CrossDesk 调度修复的本机全工作区库测试为 688 项通过；Clippy 全工作区/全部目标
以 `-D warnings` 通过。原 HEVC 强制关键帧测试在显式无 B 帧等新编码设置下通过，
保留原断言。以下表格是修复前的迁移测量，不作为当前端到端性能结论。

完整尺寸测试使用两秒 H.264 testsrc2 帧间码流、无 B 帧，逐帧解码、提交并等待 GPU
完成，去除前 10 帧。以下为本机 Release 测量的 P95（毫秒），不是实际显示或网络延迟。
绘制目标使用源分辨率；可见测试窗口由系统缩放。原始报告见
[`native-video-windows-20261204.json`](native-video-windows-20261204.json)。

| 码流     | 解码    | 解码及复制 P95 | GPU 转色/缩放 P95 | 串行整帧工作 P95 |
| -------- | ------- | -------------: | ----------------: | ---------------: |
| 1080p60  | D3D12VA |           6.62 |              2.95 |            11.87 |
| 1080p60  | 软件    |           1.01 |              4.16 |            10.47 |
| 4K60     | D3D12VA |          10.17 |              7.07 |            18.74 |
| 4K60     | 软件    |           5.38 |              7.00 |            23.54 |
| 1080p120 | D3D12VA |           4.22 |              1.56 |             7.15 |
| 1080p120 | 软件    |           0.94 |              1.47 |             5.42 |

4K60 的串行 P95 超过 16.67 ms，不能据此承诺这台 GPU 稳定显示 4K60；正式管线的
解码与显示线程可重叠执行，还需要实际会话下测量。两组 1080p 数据的功耗状态、
码流与运行顺序不同，不用来推断 120 fps 比 60 fps 快。

该轮 Windows 修复包为
`target/release/bundle/portable/vnt-remote-0.1.0-windows-x64-crossdesk-portable.zip`，
旁边提供同名 `.sha256` 文件。包内 EXE 与本轮 Release 编译结果的 SHA-256 一致，
12 个 DLL 均与配方 4 SDK 一致，附带 FFmpeg/dav1d、MSVC CRT 和既有依赖许可证。
解压到独立目录后，使用隔离配置和仅含 Windows 系统目录的 PATH 启动，确认窗口响应、
avcodec/avutil 和 MSVC CRT 从包内加载。此测试使用本机已安装的 WebView2。
原无 `crossdesk` 后缀的 ZIP 是前一轮迁移产物，本轮测试应使用上述修复包。

该轮安装版使用 CrossDesk 修复后的源码和 MSVC 编译，NSIS 3.13 安装包位于
`target/release/bundle/nsis/vnt-remote_0.1.0_x64-setup.exe`，SHA-256 与打包器类型标记
记录在[本机验证报告](native-video-crossdesk-windows-20261204.json)。Tauri 自动下载超时；
使用经 SHA-1 校验的官方 NSIS 3.13 工具包和对应插件填入本机缓存后完成打包。
此安装器仅完成生成和文件校验，没有运行安装流程，也没有覆盖本机既有安装。

当前没有可用 Mac，用户确认先完成本机可验证部分。macOS 实机、干净系统安装、
长期资源占用、双平台线上 CI 和迁移前后的端到端性能分布不在已通过范围内。
详细设计取舍见[架构笔记](../.agents/notes/implemented/architecture/2026-12-04-native-video-rendering.md)。

## 2026-12-04 CrossDesk 历史调度与数据流

该轮输入协议为版本 2，两端必须一起升级，Android 也使用新协议重新构建。
保留 wgpu 和 `dragFullWindows=false`。Windows 优先 WGC，采集是 BGRA 纹理；
GPU VideoProcessor 转 NV12 再送硬件编码，网络传压缩码流，控制端解码为 NV12/P010。
全帧、原分辨率、24 位颜色可走无像素回读路径；区域、CPU 缩放、降色深、软件编码仍使用显式回读。

采集使用高精度截止时间，只对慢订阅降采样。MF 请求 CBR、无 B 帧、低延迟和速度优先，
H.264 使用 Baseline，HEVC/AV1 使用 Main 4:2:0 8-bit；画质/压缩效率可能与原驱动默认不同。
鼠标移动通过最新值数据报通道发送，可靠写入等待不阻塞新位置；按键/按钮携带序列边界和位置快照。
纯 TCP 保持可靠输入，输入执行放到独立线程。

FFmpeg SDK 配方 4 包含两个显式 GPU 队列同步接口，防止参考纹理状态转换与异步复制并发。
COPY 先等待已提交解码，后续解码等待复制恢复 COMMON，wgpu 等待复制 fence；CPU 不逐帧等待。
四槽复制池占满时继续推进参考链，仅丢弃展示输出。显示先获取可绘制交换链帧，再挑最新解码输出。
8 项原生测试通过，包含四槽饱和、恢复及 20 次关闭；颜色测试对 CPU BT.709 limited 参考的
Y/UV 平均绝对差为 0.106/0.327。测试内为核对颜色可回读像素。

本机采集到编码对照：移动窗口、1080p60 目标、12 Mbps、每组 300 帧、去掉前 10 帧。
CPU 对照也采用新低延迟编码设置，不等同旧应用基线。结果不含网络、实际显示和拖拽延迟。
原始阶段报告见 [CrossDesk 修复本机报告](native-video-crossdesk-windows-20261204.json)。

| 编码  | 输入     | 编码 P50 ms | 编码 P95 ms | 稳态吞吐 fps |
| ----- | -------- | ----------: | ----------: | -----------: |
| HEVC  | GPU 纹理 |       10.78 |       12.54 |        56.59 |
| HEVC  | CPU 回读 |       19.19 |       26.53 |        48.59 |
| H.264 | GPU 纹理 |       10.55 |       11.88 |        56.33 |
| H.264 | CPU 回读 |       18.67 |       24.02 |        50.60 |

GPU 输入显著减少该测试中的编码阶段工作，但当前结果尚不能承诺稳定 60 fps。
动画测试使用 1 ms 系统计时请求，正式采集只使用本线程计时器；待验证实际远程窗口拖拽。

同次 GPU 采集生成的 HEVC/H.264 1080p60 码流，各 300 帧，随后在 Release 下
完成硬解和软解到 wgpu/DX12 的验证：共解码、提交 1200 帧，无漏帧，flush 无残留。
逐帧等待 GPU 完成、去除前 10 帧，不按 60 fps 限速。以下 P95 是该串行测试的阶段
工作时间，不是实际会话呈现间隔，也不能和先前 H.264 testsrc2 表格直接比较。

| 码流  | 解码    | CPU 解码 P95 ms | GPU 转色/缩放 P95 ms | 串行整帧工作 P95 ms |
| ----- | ------- | --------------: | -------------------: | ------------------: |
| HEVC  | D3D12VA |            0.65 |                 2.44 |                9.24 |
| HEVC  | 软件    |           11.94 |                 1.64 |               17.86 |
| H.264 | D3D12VA |            0.49 |                 1.62 |                6.90 |
| H.264 | 软件    |            3.51 |                 1.71 |               11.00 |

CPU 解码耗时不包含异步 GPU 复制完成时间；整帧工作包含 GPU 完成等待。
原始分布、码流 SHA-256、修复包哈希及启动检查保存在同一份本机报告。

```sh
cargo run -p vnt-codec --release --example native_encode -- hevc
target/release/examples/native_encode.exe hevc cpu
target/release/examples/native_encode.exe h264
target/release/examples/native_encode.exe h264 cpu
cargo test -p vnt-codec native_nv12_matches -- --ignored --nocapture
# 生成 clips.json 后也可显式运行四槽饱和和反复关闭测试
cargo test -p vnt-render hardware_copy_pool_survives -- --ignored --nocapture
```

HEVC/H.264 输出位于 `.cache/native-video/validation/native-*-gpu.packets`，
可将 `{codec,file,width,height,fps,frames}` 数组保存为 `native-clips.json`，设置
`VNT_VIDEO_BENCH_MANIFEST=native-clips.json` 和 `VNT_VIDEO_BENCH_REPORT=native-render.json`
后运行 `windows_full_size_interframe_benchmark`，验证真实 MF 输出经 D3D12VA/软件解码和 wgpu 显示。

修复决定、参考提交及剩余边界见[CrossDesk 修复笔记](../.agents/notes/implemented/bug-fix/2026-12-04-crossdesk-frame-pacing.md)。

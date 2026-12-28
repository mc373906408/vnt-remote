# Agent Note: 桌面核心与 C 动态库共享会话和画面

Status: implemented

## Problem

主控会话已有媒体出口，但连接管理、解码队列、设备探测和控制反馈仍依赖应用。其他软件需要内嵌画面或直接消费像素，逐帧转 BGRA 会增加带宽和颜色转换开销。

## Decision

桌面与动态库复用 vnt-engine。C 调用者按会话取最新完整 YUV 画面，读完显式释放。屏幕、流代次、颜色、步长及独立光标与画面一起管理。原生绑定在宿主绘制线程进行。应用层持有 CPUI 和 GPUI，Linux 的屏幕和键鼠共享受桌面会话授权约束。

ABI 1 的结构和返回码以 [C 头文件](../../../../sdk/include/vnt_remote.h) 为准。AUTO_YUV 保留 NV12 和 I420。十位 4:2:0 统一为高十位有效的 P010，4:4:4 统一为 I444 或低十位有效的 I44410。半平面和打包格式按可见范围解包。区域流只交付完成合成的画布。宿主按有符号步长读取各平面，主动调用 vnt_frame_read 时按可见行紧密复制。BGRA 由宿主显式选择。独立光标的修订号不产生新的画面租约。

每个会话最多持有三张帧和一个在途任务。已有三张租约时返回 VNT_BUSY。没有新画面或回读未完成时返回 VNT_AGAIN。切屏时先收回在途任务的结果，按流、代次和 epoch 拦截过期结果。旧租约在原会话释放，持有租约时断开返回 VNT_BUSY。硬解回读保留独立存储，[Linux 实现](2026-12-27-linux-desktop.md)在同一画面上共享一次回读。软件解码直接持有像素缓冲区。

SDK 回读线程从本会话的空闲列表取出一块主存。Windows 和 macOS 的直接 YUV 下载、需要重排的公开平面和各平台的 BGRA 输出都可复用这块内存。打包的硬件纹理另有临时下载区，解包期间源和目标独立。每次成功交付生成新编号。只有按原会话释放该编号后，内存才能回到空闲列表。工作线程和宿主分别持有互斥的槽，合计最多三槽。

macOS 对外的 `vnt_input` 接受会话和事件数组，内部 `vnt_macos_input` 接受显示器、类型、两项数值和按键状态。两个 C 符号同名时，Apple 链接器在 Release 构建中报告重复定义，生成的动态库仍可能通过版本测试。跨平台测试同时检查被控桌面实际收到的键鼠事件。Mac 的 `monitorIndex` 是 CoreGraphics 显示器 ID，省略时选择主屏，显式 ID 失效时返回错误。屏幕录制与键鼠授权属于加载 SDK 的宿主应用。

VNT_SESSION_STATS 的 frameOutput 统计成功交付的画面、可见字节和像素准备耗时。统计区间用快照差值，单次取帧后读取 lastCaptureStartUs 可去重。窗口提交单独进入 renderer 的流水线统计。[示例与测量口径](../../../../sdk/README.md)

## 关联笔记审计

[远控窗口](../../implemented/architecture/2026-12-10-gpui-remote-windows.md)、[画布](../../implemented/architecture/2026-12-23-uulan-region-video.md)、[色度和 HDR](../../implemented/architecture/2026-12-08-independent-chroma-hdr.md)及[安卓](../../implemented/feature/2026-12-27-android-full-frame-quic.md)分别持有展示、参考、格式和移动端协商约束。[更新](../../implemented/process/2026-12-22-signed-in-app-updates.md)和[本机控制面](../../implemented/feature/2026-12-21-agent-control-plane.md)涉及桌面迁移。其余命中为驱动、打包或历史测试。现有提案没有重复的公共 ABI 决策。

## Alternatives considered

只绑定窗口能保持最短展示路径，但宿主无法自行合成。固定 BGRA 简化 GUI 绘制，却让视频软件多做一次转换。导出 GPU 纹理可减少回读，跨设备同步和所有权契约需要后续版本独立定义。

## Testing

三端 SDK 互控按每个方向的接收画面和被控窗口事件核对。Windows 与 Ubuntu 双向连接时，X11 收到 (320, 180) 的左键和键码 38，Windows 收到 (360, 230) 的左键和左 Shift。两端分别控制 Apple M2 时，Mac 测试窗口均收到 (410, 280) 的左键和左 Shift。Mac 反向控制 Ubuntu 与 Windows 时，两个窗口分别收到 (320, 180) 和 (450, 310) 的左键及左 Shift。六个方向都使用 QUIC，按下和释放成对，统计时未归还的帧均为零。原始记录见本地 `target/verify030-resume/ci521856-input.json` 与 `target/verify030-resume/m2/cross-input.json`。Mac 控制 Windows 的测试窗口在按键抬起后退出，此轮只覆盖输入到达，断线复位由独立的生命周期用例检查。

Apple M2 解压 macOS arm64 SDK，分别运行包内示例和 CMake 重建的示例。通过 QUIC 连接 Ubuntu 24.04 的 1280×720 测试桌面，NVENC 与 VideoToolbox 交付双平面 NV12 和按需转换的单平面 BGRA，两轮结束时持有数均为零。主显示器 ID 为 5。通过公开 C 接口发送归一化位置 (0.25, 0.25)、左键和左 Shift，X11 在 (320, 180) 收到按下、释放及键码 50 的一对事件。记录在本机 `target/verify030-resume/mac-linux-xevents.txt`。

[C++ 示例](../../../../sdk/example.cpp)在首帧直接按有符号步长读取各平面，对比同一租约的紧密副本。只检查副本长度会漏过色度行偏移或行尾填充错误。NV12 和 P010 的 UV 平面交错，I420 的 U、V 分离，奇数尺寸的色度宽高分别向上取整。Ubuntu 24.04 用 5×3 的六种格式分别检查带填充的正、负步长，修改每组副本最后一个可见字节，12 组都能识别差异。示例在校验或复制出错时也要释放帧，避免后续断开返回忙。

从 [Checks 52177268932](https://github.com/mc373906408/vnt-remote/actions/runs/52177268932) 解压两端 SDK。Windows 主控通过 QUIC 收到 Linux 的 1280×720 NV12，X11 测试窗口收到 (320, 180) 处的移动、按下、释放和键码 38 的按下与释放。反向连接收到 Windows 的 1920×1080 I420，测试窗口在 (360, 230) 收到按下、释放和左 Shift 的完整按键，位置误差 0 像素。双方交还帧后持有数都是零。Windows 0.2.0 被控与上述 Ubuntu SDK 另测 H.264 和 HEVC，反向 D3D11VA 收到 149 张独立画面。记录在本机 `target/verify030-resume/ci521772-input.json`、`ci521772-020-host.json` 与 `ci521772-020-view/result.json`。

以发布标签 `v0.2.1` 构建 Windows 被控和原生远控窗口探针，与 Ubuntu 0.3.0 SDK 双向协商 QUIC。0.2.1 被控发送 3840×2160，Linux 分别读取 113 张 H.264 I420 和 18 张由 HEVC 转换的 BGRA，结束时均无租约。反向由 0.2.1 主控在 D3D11VA 窗口提交 150 张 1280×720 H.264 独立画面，渲染错误为零。这组测试覆盖画面互通。记录在本机 `target/verify030-resume/updated-plan-021-host.json` 与 `updated-plan-021-view/result.json`。

Windows UHD 630（驱动 31.0.101.2140）的探针通过 HEVC Main10，强制 4:4:4 硬解未通过。用解压后的 0.3.0 SDK 请求 HEVC、HDR 与 4:4:4，允许硬解时协商到 HDR 4:2:0，D3D11VA 回读 1920×1080 P010，每帧 6220800 字节。关闭硬解时协商到 SDR 4:2:0，FFmpeg 输出 I420，每帧 3110400 字节。两轮结束均无未释放帧，见本地 `target/verify030-resume/windows-format-fallback.json`。

用 `Frame::output_pixels` 检查 SDK 与合成窗口消费的同一张图。矩阵测试将 4:4:4 梯度帧分别按 BT.601、BT.709、BT.2020 的有限和全范围采样，比较逐平面换算与 BGRA 读回。HDR 测试检查 PQ、原色、矩阵、位对齐和亮度带顺序。区域测试比较补丁内、移动后和原样保留的像素，防止窗口能显示但 SDK 只收到补丁或前一帧。

Windows x64 解压后的 SDK 与 Ubuntu x64 SDK 通过 QUIC 双向传图，Windows D3D11VA 输出 NV12，Linux 软解输出 I420，两个方向都验证了按需 BGRA。Windows 在三张租约占满时验证取帧和断开返回忙、跨会话释放被拒绝，随后释放、两次重建原生窗口并重新连接。原始记录见本地 target/verify030-resume/dual-final.json 与 windows-lifetime.json。

Linux NVENC 到 Windows D3D11VA 的 1080p60 原生窗口探针使用 QUIC。每轮稳态 60 秒，按非零采集时间去重，用各帧时钟偏移校正提交时间。H.264 交付 3583 张，59.717 fps，最高 RTT 2 ms，采集至提交 P95/P99 为 11.827/19.389 ms。HEVC 交付 3591 张，59.850 fps，RTT 以整数毫秒记录为 0，P95/P99 为 11.119/17.397 ms。两轮均有 59 个 RTT 样本，逐帧记录无丢弃。H.264 会话累计记录一次停顿。数据取自本地 lin-win-h264-60-29852 和 lin-win-hevc-60-29900 对应的 JSON 与 trace，覆盖 GPU 提交，屏幕实际出光需另外测量。

在双路 Xeon Silver 4314 和 RTX 4070 上解包 Linux x64 SDK。Xvfb 源桌面经 NVENC、QUIC 回环和 NVDEC 交付 NV12。预热 4 秒，每轮稳态至少 60 秒。每张帧按源采集时间去重，调用 `vnt_frame_read` 显式复制一次再释放。准备时间取相邻 `totalPreparationUs` 的差，主控进程 CPU 以一个逻辑核为 100%。

| 分辨率与编码   | 独立帧 |    fps | 准备 P95 ms | 复制 P95 ms | 主控 CPU | 可见像素 MiB/s | 整机内存读 / 写 MiB/s |
| -------------- | -----: | -----: | ----------: | ----------: | -------: | -------------: | --------------------: |
| 1080p H.264    |   3600 | 59.999 |       0.767 |       0.714 |   12.69% |         177.98 |     3200.74 / 1907.38 |
| 1080p HEVC     |   3600 | 60.000 |       0.783 |       0.748 |   13.34% |         177.98 |     3155.35 / 2008.25 |
| 3840×2160 HEVC |   2767 | 46.115 |       1.420 |       2.474 |   21.22% |         547.17 |    13204.34 / 8276.13 |

`perf stat -a` 汇总两个插槽的 12 组 `uncore_imc` 读写 CAS 计数，包含源桌面绘制、采集、编解码、主控复制和其他进程。测量前后各取 10 秒基线，整机读 / 写分别为 542.27 / 254.43 和 512.52 / 234.94 MiB/s。显存带宽需单独测量。原始计数见本地 `target/verify030-resume/bw-0.3.0.json`，前一次取帧测试见 `target/verify030-resume/rtx4070-lease.json`。

在解压后的 SDK 运行 CMake 示例和 [X11 集成用例](../../../../sdk/linux_integration.cpp)，覆盖三租约上限、跨会话误释放、双会话、复制、颜色、窗口重建、重连和输入复位。vnt-render 的 output 测试覆盖奇数边长、负步长、裁剪与十位排列。Linux 的集成结果不覆盖 Windows 和 Mac 的高色度、HDR 与区域画布实机验收。窗口沿用[实机帧率验收](../testing/2026-12-24-1080p59-acceptance-floor.md)。

启用 [GPU 编码输入](2026-12-28-gpu-encoder-input.md) 后，使用 3a2e03b 的 Linux SDK 在同一 RTX 4070 上按上述方法复测。每轮实际时间超过 60 秒，均交付 3600 张独立 NV12，均无停顿。下表的 CPU 为主控进程占用，显式复制与异步准备分别计时。

| 分辨率与编码   |    fps | 准备 P95 ms | 复制 P95 ms | 主控 CPU | 可见像素 MiB/s | 整机内存读 / 写 MiB/s |
| -------------- | -----: | ----------: | ----------: | -------: | -------------: | --------------------: |
| 1080p H.264    | 60.000 |       0.746 |       0.666 |   12.65% |         177.98 |     3211.20 / 1938.65 |
| 1080p HEVC     | 60.000 |       0.757 |       0.634 |   12.17% |         177.98 |     3127.21 / 1855.12 |
| 3840×2160 HEVC | 60.000 |       1.187 |       2.131 |   26.21% |         711.91 |    13000.12 / 9005.72 |

两次 10 秒基线的整机内存读 / 写分别为 1208.69 / 450.29 和 786.75 / 334.18 MiB/s。基线相差较大，整机计数保留实测值。原始记录见 `target/verify030-resume/bw-3a2e03b.json`。原生窗口结果见[双机稳态测试](../testing/2026-12-24-1080p59-acceptance-floor.md)。

## Consequences

慢消费者只跳过该出口的旧帧。宿主承担轮询和显式释放责任。高分辨率时，GPU 回读和额外的显式复制各自占用带宽。复用槽省去逐帧分配，代价是降低分辨率后仍可能保留高分辨率时的容量，断开会话时回收。窗口与取帧共享解码结果，两个出口的统计各自反映对应的交付环节。

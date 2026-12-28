# Agent Note: 硬编输入与区域图集的 GPU 边界

Status: implemented

## Problem

Windows 和 Mac 需要在整幅编码之前判断哪些像素发生变化。把整幅采集纹理读回主存用于比较，再把图集传回编码设备，会让一次小改动也承担整屏传输和 CPU 逐像素开销。Linux 的 DMA-BUF 如果按普通内存读取，也会失去共享表面的意义。

## Decision

在编码设备完成裁剪、缩放、颜色转换和图集拼装。Windows D3D11 与 Mac Metal 从协商后的 YUV 表面比较变化，CPU 只取每个 32×32 块的一个 32 位结果，安排 8×8 单元的布局、码率和参考关系。整幅编码重用转换结果。保留上次提交的表面，只有发送队列确认后才推进基准。

Linux 维持整幅视频。VA-API VPP 和 CUDA 导入线性 DMA-BUF，先将结果写入独立 NV12 表面，再归还采集租约。X11 或 Portal 共享内存上传一次原始 RGB。软件编码按需获取主存像素。

macOS 仅使用 VideoToolbox 硬件编码。探测、创建、重配、整幅和图集会话都要求硬件加速，准备完成后查询实际硬件标志。低延迟模式不可用时，常规模式仍要求硬件。自动档按硬件档执行，握手确认回显主控的原请求。旧配置中的关闭硬编选项在读入时归一化。主控明确指定软件编码时收到拒绝原因，SDK 的 `hardwareEncode: false` 在开始采集前返回错误。[会话编码模式](../feature/2026-12-11-session-encoder-mode.md)

Windows 和 Linux 的 H.264 软件编码使用 x264。Windows 沿用[独立进程](2026-12-11-downloadable-x264-worker.md)和经校验的运行库。Linux 使用发行版 FFmpeg 的 libx264。Windows 和 Mac 把协商的区域能力传递到各屏工作线程。Linux、Android 参与的会话在外层握手时统一过滤区域能力。

## 关联笔记审计

检索活跃笔记的区域能力位、图集、像素回读和 VA-API。[区域与画布](../../implemented/architecture/2026-12-23-uulan-region-video.md)保留协议和参考提交规则，本文取代 Windows 只走整幅的选择。[媒体链路](../../implemented/architecture/2026-12-05-uu-media-pipeline.md)保留设备与纹理同步，[Linux 图形会话](../../implemented/architecture/2026-12-27-linux-desktop.md)保留授权与采集生命周期。[静止补清](../../implemented/bug-fix/2026-12-20-static-quality-recovery.md)与[安卓整幅](../../implemented/feature/2026-12-27-android-full-frame-quic.md)仍按各自的协商条件生效。采集竞争提案负责系统负载归因。

## Alternatives considered

全屏编码省去图集初始化，但小范围编辑仍占用全屏编码吞吐。CPU 比较能直接复用软件规划器，也支持内联像素，但 1080p 每帧 BGRA 回读需要 8,294,400 字节。仅复制 DMA-BUF 文件描述符便于异步排队，生产者归还后可以立即改写同一缓冲，复制描述符无法冻结内容。

OpenH264 或独立 x264 能在 Mac 硬件会话耗尽时继续传图，却需要读回像素并占用 CPU，也违反被控端仅使用硬件编码的约束。

## Testing

UHD 630 和 Apple M2 的原生探针分别验证 H.264、HEVC、HEVC HDR 的静帧、四块变化、移动、图集颜色与填充。Rust 的 `native_region_changes_reach_hardware_without_pixel_readback` 使用真实规划器，覆盖最后一行不足 32 像素的块。独立的多屏 QUIC 测试检查 Welcome 和每屏的能力位，防止入口清空区域能力。

Linux 用 UHD 770 与 RTX 5070 Ti 验证 DMA-BUF 和原始 RGB 上传，含裁剪缩放、光标与色深处理。AMD 复用 VA-API，实机测试按本次验收范围豁免。跨机交付率按[稳态验收](../testing/2026-12-24-1080p59-acceptance-floor.md)单独测量。

## Consequences

1920×1080 的 60×34 个标记共 8,160 字节。读取结果仍需同步，图集占用额外的硬编会话和纹理。设备不支持导入时必须释放采集缓冲并重协商共享内存，避免长期占住生产者。Mac 硬件不可用时，当前流需要恢复硬件会话才能出图。

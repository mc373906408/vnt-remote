# Agent Note: 桌面会话统一请求编码速度档

Status: implemented

## Problem

在 60 Hz 桌面上，一帧约有 16.67 ms。编码器在链路恢复或内容静止时切到平衡档，可能使下一次拖动等待更久。减少编码耗时也可能损伤刚连接时的小字，需要在相同输入、同码率下定位差异出现的时刻。

## Decision

桌面会话在初始化、重建、拥塞恢复和静帧补清时都请求 `QualityTier::Speed`。网络控制独立调整码率、发送节拍和持续拥塞下的分辨率。Windows 原生后端把请求映射到 QSV Best Speed、NVENC P1 或 AMF Speed。MF 创建实例时请求 `QualityVsSpeed=0`，VideoToolbox 维持实时速度优先提示。后端能力与驱动决定实际生效范围。保留 Balanced 供显式对照实验使用。

## Testing

使用 `cargo run --release --locked -p vnt-codec --example encoder_quality -- <source.bgra> <out> hevc speed 14000`。以同一 1920×1080 BGRA 测试卡替换参数中的素材，分别选择 h264、hevc，speed、balanced 和 8000、14000、30000 kbps。每组按 60 fps 生成 360 个时间戳，帧 0–59 静止，60–239 每帧移动 5 像素，240–359 保持尾帧。每次编码检查输出数量和时间戳。吞吐用后 330 次编码调用的总耗时计算，包括 BGRA 上传与 GPU NV12 转换。

两台 UHD 630 使用驱动 31.0.101.2140，各 12 组均输出 360 帧，逐组 SHA-256 一致。这批 HEVC 预设对照使用一帧 VBV。14 Mbps 下 HEVC 速度档与平衡档的编码吞吐在 10.17.0.73 为 101.35 和 56.60 fps，在 10.17.0.74 为 142.06 和 72.96 fps。按 BT.709 有限范围转换参考帧，FFmpeg 逐帧比较亮度，首帧 SSIM 分别为 0.7952 和 0.8365，滚动区间全画面均值为 0.999406 和 0.999495。首帧字边破碎，滚动时两档小字均可辨。该序列持续送帧，真实静止桌面的去重会改变恢复时间。14 Mbps 速度档首帧 SSIM-Y 在四帧 VBV 下为 0.845622，在当前六帧预算下为 0.899912，复现实验需要标明缓冲条件。

两机设备号为 0x9bc5 和 0x3e98。`qsv.cpp` 对这两类 Intel 设备的整幅 H.264 在 60 fps 及以上强制 Best Speed，三个码率的两种预设请求均产生完全相同的码流。实际双机呈现见[物理屏验收](../testing/2026-12-24-1080p59-acceptance-floor.md)。

## 关联笔记审计

[原生媒体链路](2026-12-05-uu-media-pipeline.md)持有设备与回退规则。[MF 桌面画质](../bug-fix/2026-12-10-mf-hevc-desktop-quality.md)保留低帧率录屏实验，本篇接管预设。[静止恢复](../bug-fix/2026-12-20-static-quality-recovery.md)和[分辨率与补清](../bug-fix/2026-12-22-uulan-style-resolution-sharpness.md)继续持有码率恢复、预算和过渡画面规则。桌面视频策略的 QSV 低功耗路径、Mac 主机吞吐的实时属性与本篇一致。码控、反馈样本保护、uulan 基线研究及 Metal 清理各自处理码率、拥塞、历史实验和显示资源。

## Alternatives considered

低帧率 MF HEVC 在 14 Mbps 及以下使用 50 可以改善录屏中的部分噪点，14 Mbps 的 SSIM 由 0.9844 增至 0.9851。该轮未限速转码的吞吐由约 103 降到 47 fps。静止后临时切到 Balanced 可以为文字补细节，但切换档位可能重建编码器并打断参考链。桌面会话采用统一速度请求，补清由码率恢复与关键帧控制。

## Consequences

速度档释放了这两台机器的 HEVC 编码时间。低码率首帧、突然换页和重建后的文字质量需要单独检查。全段均值容易掩盖首帧损失，复测需保留首帧、滚动、停下后的同帧原图及解码图。QSV HEVC CBR 的首关键帧缓冲由[首关键帧 VBV](2026-12-24-qsv-initial-idr-vbv.md)持有。NVENC、AMF、MF 与 VideoToolbox 的可见差异仍需各自的实机样本。

# Agent Note: Android 主控通过 QUIC 接收整幅视频

Status: implemented

## Problem

安卓 0.2.0 与桌面端共用协议 5 和 QUIC 核心。模拟器连接合成服务时，普通被控入口在认证前按 Android 系统类型拒绝握手，Windows 服务入口也有同一判断。直接删除判断会让共享客户端为 Android 声明桌面图集能力，Mac 被控端可能下发 MediaCodec 无法合成的区域帧。

## Decision

Android 使用真实系统标识。共享客户端构造 Hello、普通被控端和 Windows 服务接收 Hello 时都通过 `system::video_capabilities` 将 Android 的扩展视频能力置零。区域、分档和双图集需要持久画布，当前手机解码器直接输出到 Surface，只接收整幅 SDR 4:2:0 视频。编码格式、帧率、VNT 选路及文本剪贴板独立协商。

控制端和被控端都使用协议 5。外部会话继续校验 QUIC、FEC 版本、访问密码和会话参数。Android 的旧协议版本仍须升级。桌面接收端按已声明的能力协商。

## 关联笔记审计

[区域视频](../architecture/2026-12-23-uulan-region-video.md)中拒绝 Android 握手的决定由本篇取代，桌面图集和提交规则继续适用。[媒体](../architecture/2026-12-05-uu-media-pipeline.md)与[网络](../architecture/2026-12-05-uu-network-control.md)分别覆盖解码代次和链路约束。其他命中涉及发布附件、平台实测和研究记录。活跃提案与驳回记录中没有相同决策。

## Alternatives considered

直接放行所有能力可复用桌面的 Hello，但手机缺少区域画布。仅在 Android 侧限制能力改动更小，但共享核心的早期构建会发送桌面能力位，主机也需在分配每屏编码器前约束格式。

## Testing

系统能力单测用同一份桌面能力校验 Android、Windows 和 macOS。使用 `android_fixture` 与安卓 `Desktop020InstrumentedTest` 验证实际 QUIC 连接、H.264 解码、Surface 重建和前后台恢复。静音合成服务只验证普通被控路径，真实 Mac 和 Windows 安装服务的采集及音频需要另测。

## Consequences

安卓可与桌面端使用同一版本标签。手机接收局部变化时仍需解码整幅画面。未来启用图集或扩展色彩需要补齐 Android 合成、参考帧恢复及色彩验证，并同步修改两端能力约束。

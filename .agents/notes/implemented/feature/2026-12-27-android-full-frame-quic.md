# Agent Note: Android 主控通过 QUIC 接收整幅视频

Status: implemented

## Problem

安卓 0.2.0 与桌面端共用协议 5 和 QUIC 核心。模拟器连接合成服务时，普通被控入口在认证前按 Android 系统类型拒绝握手，Windows 服务入口也有同一判断。直接删除判断会让共享客户端为 Android 声明桌面图集能力，Mac 被控端可能下发 MediaCodec 无法合成的区域帧。

## Decision

移动端会话包边界与 iOS 接入见[共享移动核心与界面](../architecture/2026-12-30-shared-mobile.md)。本篇的 Android 整帧、SDR 4:2:0 和 QUIC 握手约束继续适用。

Android 使用真实系统标识。共享客户端构造 Hello、普通被控端和 Windows 服务接收 Hello 时都通过 `system::video_capabilities` 将 Android 的扩展视频能力置零。区域、分档和双图集需要持久画布，当前手机解码器直接输出到 Surface，只接收整幅 SDR 4:2:0 视频。编码格式、帧率、VNT 选路及文本剪贴板独立协商。

控制端和被控端都使用协议 5。外部会话继续校验 QUIC、FEC 版本、访问密码和会话参数。Android 的旧协议版本仍须升级。桌面接收端按已声明的能力协商。

## 关联笔记审计

[区域视频](../architecture/2026-12-23-uulan-region-video.md)中拒绝 Android 握手的决定由本篇取代，桌面图集和提交规则继续适用。[媒体](../architecture/2026-12-05-uu-media-pipeline.md)与[网络](../architecture/2026-12-05-uu-network-control.md)分别覆盖解码代次和链路约束。其他命中涉及发布附件、平台实测和研究记录。活跃提案与驳回记录中没有相同决策。

## Alternatives considered

直接放行所有能力可复用桌面的 Hello，但手机缺少区域画布。仅在 Android 侧限制能力改动更小，但共享核心的早期构建会发送桌面能力位，主机也需在分配每屏编码器前约束格式。

## Testing

Legion Y70（Android 16、ARM64）通过局域网连接 Ubuntu 24.04 SDK 的独立 Xvfb 桌面。隔离测试包加载 0.3.0 原生库，硬解使用 `OMX.qcom.video.decoder.avc.low_latency`，软解使用 `OMX.google.h264.decoder`。默认、历史 TCP、混合、QUIC 四种配置均协商 QUIC 和 H.264。每次首次连接、Surface 重建和后台停留 4.2 秒后返回时，用 PixelCopy 检查 640×360 画面交替出现红、绿两色。两种解码器各 12 次检查通过。新 Surface 尚无缓冲时等待首帧再试，旧解码计数无法证明新 Surface 已经显示。

点击测试通过 Android Instrumentation 向窗口分发触摸，切换键盘会重置输入，因此分开执行点击与切换。X11 收到的左键按下和释放分别位于 (160, 90)、(479, 269)、(320, 180)，对应可见区域宽高减一后按 25%、75%、50% 取整。接着收到 A 和 Ctrl+C，Ctrl 在 C 抬起后释放。单独的 PipeWire 会话向虚拟输出播放 997 Hz 测试音，三种历史连接配置都读到非静音 PCM，AudioTrack 播放头均推进至少 4800 帧。证据见本机 `target/verify030-resume/` 下的 `y70-qa-hw-life.log`、`y70-awake-sw-life.log`、`y70-taps-real-xevents.txt` 与 `y70-current-audio.log`。

协议回归用真实 Android 系统标识完成握手，核对整帧能力和 SDR 4:2:0 格式。手工构造的主控发送 SessionEnd 后保留 QUIC 端点，等待主机回收会话，再启动桌面主控。直接丢弃控制流会走断线重挂路径，影响后续的会话数断言。

0.3.0 的 Ubuntu 24.04 SDK 被控端在 Xvfb 上发送变化中的 640×360 H.264 画面。x86_64 模拟器使用调试 APK 加载本次编译的 Android 原生库。Desktop020InstrumentedTest 对默认、历史 TCP、混合和 QUIC 四种配置逐一断言实际协商 QUIC、编码器状态、Surface 重建和相同会话继续出图。模拟器内用 run-as 在首次完整后台切换时暂停进程，两次读取状态均为 T。请求硬解和软解时 STOPPED 到 RESUMED 分别间隔 4.509 秒和 4.511 秒，两组均通过。模拟器的硬解选项只验证请求路径。原始记录在本机 target/verify030-resume/stopped-hw.log、stopped-sw.log 及对应的生命周期日志。

系统能力单测用同一份桌面能力校验 Android、Windows 和 macOS。使用 `android_fixture` 与安卓 `Desktop020InstrumentedTest` 验证实际 QUIC 连接、H.264 解码、Surface 重建和前后台恢复。静音合成服务只验证普通被控路径，真实 Mac 和 Windows 安装服务的采集及音频需要另测。

## Consequences

安卓可与桌面端使用同一版本标签。手机接收局部变化时仍需解码整幅画面。未来启用图集或扩展色彩需要补齐 Android 合成、参考帧恢复及色彩验证，并同步修改两端能力约束。

# Agent Note: Linux 图形会话、采集和视频边界

Status: implemented

## Problem

Linux 的显示器身份、坐标系、共享授权与图形会话绑定。XWayland 只能看到部分窗口。仅凭驱动名称或 FFmpeg 编译选项也无法确认会话能产生可用画面。

## Decision

由 vnt-linux 为采集、输入和光标提供同一份显示器信息。X11 用 XRandR 定位，在本机尝试 MIT-SHM，失败时改用普通 XCB。Wayland 共用一次 RemoteDesktop 与 ScreenCast 授权，按返回设备和流开放能力，并随会话撤销。保留现有发布队列和协议 5 的输入代次。Linux 首版协商 SDR 4:2:0 整帧和文本，硬件编解码需通过实际帧验证。

PipeWire 按顺序提交两个格式。第一个必须匹配线性 DMA-BUF 修饰符，第二个只请求可读的普通内存。可选修饰符会让仅提供共享内存的生产者匹配到第一个格式，错误地走进 DMA-BUF 分配分支。

按授权节点 ID 监听 PipeWire 注册表。源移除时终止共享并通知被控端停止监听。流只进入暂停状态时，最后一张缓存画面仍可能存在，静止桌面也会长时间没有新帧，超时无法区分这两种情况。

独占虚拟屏通过[原屏采集交接](../bug-fix/2026-12-30-wayland-exclusive-capture-handoff.md)替换内部 Portal 会话：先取得虚拟源画面，确认原屏会话关闭后切换布局，恢复布局后重新请求原屏授权。统一被控的授权对象保持稳定，真实撤销仍停止共享，旧代次的受控结束不撤销新源。

剪贴板沿用同一个获授权的 Portal 会话。SelectionOwnerChanged 的 mime_types 接受字符串数组 `as` 和 GNOME 46 实际发出的单字段结构 `(as)`。ashpd 的强类型监听会在返回事件之前丢弃后一种消息。因此在原代理上解析这一条信号，核对会话路径与所有者，仅在对方声明纯文本时请求 SelectionRead。会话撤销、其他会话的通知和自己写入的文本均不能触发读取。

VA-API 和 NVDEC 仅将硬件帧交给最新画面槽。SDK 在取帧任务中按需将该画面读入独立的 NV12 池，窗口、预览和 SDK 共用同一画面的回读结果。池按硬件分配尺寸创建，公开可见尺寸和真实步长。三张外部租约之外预留当前画面、在途回读和窗口使用的空间。旧租约延迟释放时只占用主存。

NVENC 和 libx264 调整 CBR 时在同一编码线程更新 FFmpeg 上下文的平均码率、上限和 VBV 大小。仅峰值变化时 CBR 参数保持不变。VA-API 调整平均码率或编码尺寸变化时重建编码器并刷新视频代次。DMA-BUF 导入与共享内存上传见[编码输入](2026-12-28-gpu-encoder-input.md)。被控端的首次输入成功回执只确认当前桌面，桌面身份变化、暂停和重连仍使旧输入失效。

## 关联笔记审计

按 X11、Wayland、PipeWire、VA-API 和 vnt-linux 检索活跃笔记。[核心与动态库](2026-12-27-engine-sdk.md)约束两端共享会话，本文负责平台接口。沿用[完整帧协商](../../implemented/feature/2026-12-27-android-full-frame-quic.md)及[低延迟验收](../../implemented/testing/2026-12-24-1080p59-acceptance-floor.md)的协议与实测口径。

## Alternatives considered

XWayland 复用 X11 的接口简单，却无法表达用户对整个 Wayland 桌面的授权。固定软件编解码部署方便，但无法利用本机显卡，也无法达到硬件路径验收条件。

在解码线程直接下载每一张硬件帧可以尽早归还解码表面，但空闲的取帧端也要支付传输成本，传输等待会阻塞后续参考帧解码。

## Testing

在 WSL 的 Ubuntu 24.04 中，单独设置 `XDG_SESSION_TYPE=x11` 仍会继承 WSLg 的 `WAYLAND_DISPLAY=wayland-0`，触发 Wayland 授权。隔离的 D-Bus 会话缺少 ScreenCast Portal，四项桌面视频用例曾在启动时失败。Wayland 授权用例单独在有 Portal 的桌面执行。X11 工作区回归按以下命令隔离环境。

```sh
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET XDG_SESSION_TYPE=x11 XDG_RUNTIME_DIR="$(mktemp -d)" \
  dbus-run-session -- xvfb-run -a -s '-screen 0 1920x1080x24 -noreset -nolisten tcp' \
  cargo test --workspace --locked --no-fail-fast -- --test-threads=1
```

注入桌面探针的合成测试使用内存剪贴板。此前 `Portable::watch` 仍按执行机上的 Wayland Portal 授权关闭它，导致 `portable_config_changes_apply_only_to_new_sessions` 在原连接写入处超时。仅在 `cfg(test)` 且存在合成探针时，剪贴板可用性跟随探针报告的桌面状态。真实桌面仍检查 Portal 授权，各连接仍按接入时保存的控制和剪贴板配置决定读写。加长等待时间无法取得缺失的 Portal 授权。

`target/verify040/dual74/rtx29/fps201/compare-wayland.log` 记录同一 Release 测试程序交替清除和设置 `WAYLAND_DISPLAY`，修复前两次无头通过、两次带变量失败。修复后的 `test-suite.log` 中相同顺序四次通过，随后带变量及无头的完整被控库回归各通过 107 项、忽略 6 项。两次均保留原会话的三秒写入断言和新会话禁止同步的断言。模拟环境覆盖配置快照和测试隔离，实体桌面授权另测。

在 Ubuntu 24.04 的独立 Xvfb 上，SDK 保留 960×540 I420 租约并用 XRandR 重建同名屏幕。相同连接的流 1 从代次 2 变为 4，收到 800×600 画面，新旧步长分别为 896/448/448 与 1024/512/512。再次读取旧帧的完整可见字节，SHA-256 与重建前相同。独立光标事件报告 16×16 形状和 (7, 7) 热点。移出共享区域后隐藏，返回后显示，重建后 (251, 248) 对应新尺寸和代次。

Ubuntu 构建环境串行执行工作区测试，767 项通过、35 项按配置忽略。校验同批 41 个测试程序的哈希后，在另一个 Ubuntu 24.04 图形测试会话运行，结果相同。原始 UDP 接收缓冲受限时的关键帧突发测试见[收包与恢复时序](2026-12-05-uu-network-control.md)。

Ubuntu 24.04 的 Xvfb 运行 SDK 的 sdk-x11 用例。Sway 无显卡测试使用支持共享内存的 wlr 0.8.1 测试后端。1280×720 取帧后关闭后端会话，监听端口关闭，重连无法取到缓存帧。该环境的发行版原装 wlr 后端无法从合成器取得屏幕格式。

Ubuntu 24.04 使用 Mutter 46.2 嵌套 Wayland、发行版 GNOME Portal 46.2 与 PipeWire。对话框授予键鼠和剪贴板，主控在独立 Xvfb 连接。800×600 屏幕的归一化位置 (0.32, 0.65) 在 GTK 应用收到 (256, 389)，点击有按下与释放，扫描码 30 对应键码 38。修复前可以粘贴到 Wayland，反向复制时可观察到 SelectionOwnerChanged，缺少 SelectionRead。修复后的 Release 动态库在一次授权下连续三次连接，再用四个全新桌面分别授权，七轮均收到输入并双向传递带中文和希腊字母的文本。单测 portal_text_accepts_plain_and_gnome_mime_lists 覆盖两种列表和非文本输入。

在 NVIDIA 机器上运行 vnt-render 的 linux_deferred_readback_recycles_without_pinning_decoder_surfaces，H.264 和 HEVC 均覆盖硬件表面的延迟读取、单帧多次复用、六槽用尽、归还和解码器销毁后的有效性。

在 Ubuntu 24.04.5、Intel UHD 770（8086:a780）和 iHD 24.1.0 上解压 [Linux SDK](https://github.com/mc373906408/vnt-remote/actions/runs/52185666187)。Xvfb 的 1920×1080 移动画面经 QUIC 回环，两端实际使用 FFmpeg VA-API。每轮预热 4 秒，再交付至少 60 秒。H.264 与 HEVC 分别取得 3584、3558 张独立 NV12，交付率为 59.733、59.299 fps，准备时间 P95 为 7.977、7.841 ms。两轮显式读取并释放每张帧，结束时无租约，停顿为零。原始统计在本地 `target/verify030-resume/intel-uhd770-vaapi-1080p60.json`。本次免除 AMD 实机验收。

[原屏采集交接修复](../bug-fix/2026-12-30-wayland-exclusive-capture-handoff.md)保留两次修复前无头 Mutter 46.2 崩溃的证据。新交付 SDK 已通过统一被控的独占出图、同一连接恢复新代次原屏画面，以及异常断线后的原生拓扑恢复。真实源撤销仍停止共享，完整 GNOME 登录会话和实体显示器仍需独立验收。

## Consequences

静止画面可在授权期间保持。任一共享源撤销会结束这次共享，重新启动需要重新授权。显存里的硬解帧在被消费时才占用主存读回槽，首次绘制仍需完成传输。虚拟显示器可验证像素与输入，硬件吞吐和真实显示延迟需要独立证据。

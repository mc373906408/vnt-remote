# Agent Note: Metal 使用三张 drawable 隔离合成器交接

Status: implemented

## Problem

完整 macOS 便携包在发送与解码接近 60 fps 时，纯 TCP / 混合传输仅提交 52.28 / 55.15 fps。扩大正常 AppKit 事件循环回归到 1280×800 的 Retina 窗口后，双 drawable 配置在一个可见阶段解码 367 帧、提交 339 帧；GPU 绘制约 0.6 ms，而一次获取 drawable 的采样接近 18 ms。GPU 完成并不表示系统合成器已归还上一个 drawable。

## Decision

`CAMetalLayer.maximumDrawableCount` 为 3，保留 `displaySyncEnabled=YES`、GPU 完成检查、取得 drawable 后选择最新帧和四槽解码展示纹理池。第三张系统表面吸收合成器交接时的占用；应用仍然只允许一个 GPU 未完成的展示提交，不预先为多帧排队。

本决定取代[呈现通知修复](2026-12-06-metal-present-pacing.md)中的双 drawable 资源配置，继续遵循其不等待呈现通知的调度规则。提交率、GPU 完成和屏幕实际扫描分别报告，`actualDisplayUs` 保持空值。

## 关联笔记审计

按 drawable、Metal、展示提交检索活跃笔记：

- [呈现通知修复](2026-12-06-metal-present-pacing.md)：部分重叠，保留独立的回调等待根因、修复及基线；仅双 drawable 配置由本篇接管。
- [原生 Metal 清理](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)：部分重叠，资源配置同步为三张，其跨平台架构及未验收边界继续保留。
- [媒体链路](../architecture/2026-12-05-uu-media-pipeline.md)：部分重叠，仍持有 GPU 租约与最新帧契约；增加相对链接。
- 网络控制、输入光标：无关，不改变协议或控制租约。

## Alternatives considered

- 双 drawable、开启同步：资源最少、理论排队较短，但实际窗口仍有获取等待和最新帧替换。
- 双 drawable、关闭同步：不增加表面即可减少等待；正常事件循环对照仍有帧替换，且改变同步呈现语义，未采用。
- 三 drawable、开启同步：增加一张目标纹理，但保留垂直同步与单个 GPU 未完成提交，在相同回归的四个可见阶段均提交全部已解码帧，采用此方案。

## Testing

`macos_display_probe` 使用正常 AppKit 事件循环、独立帧投递、1280×800 窗口，覆盖隐藏恢复和原生全屏往返。展示损失阈值从 10% 收紧至 2%，不以短窗口累计统计替代完整客户端固定 60 秒提交率。双表面、关闭同步和三表面对照分别在 `target/macos-lifecycle-fix-20261206/fullscreen-before.log`、`unsynchronized-probe.log`、`three-drawable-probe.log`。

完整连接与便携包结果统一由[本机验证记录](../../../../docs/macos-validation-20261206.md)持有。

包含后台关闭与输入锁顺序修复的完整便携包，固定 60 秒 TCP / 混合提交率为 59.98 / 59.82 fps；对应收包至提交 P95 为 5.37 / 19.16ms。测量使用 release 合成服务，无音频；不把单次多项修复后的结果解释为第三张表面的独立收益。

## Consequences

系统合成器交接期间可以继续取得目标，减少在展示端替换已解码帧。代价是一张与窗口像素尺寸相同的 BGRA 表面，且表面数量本身不能证明低延迟；必须同时检查固定窗口提交率和收包至提交分位。全屏、系统负载及物理屏幕刷新仍受系统调度影响，合成测试不代替双机或输入到显示验收。

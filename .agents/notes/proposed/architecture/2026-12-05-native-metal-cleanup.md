# Agent Note: 原生 Metal 媒体链路与双平台旧实现清理

Status: proposed

## Problem

Windows 已采用 D3D11，macOS 仍通过 wgpu 导入 VideoToolbox 参考帧，采集和编码间还复制 CPU BGRA。用户要求 macOS 同步低延迟机制，并明确授权删除两端旧实现。保留两套渲染抽象会增加生命周期和恢复分支。

## Proposal

两端共用 Rust 原生渲染接口，Windows 使用 D3D11，macOS 使用 Metal。删除 wgpu、WGSL 和仅服务旧实现的构建补丁；保留同格式软解及 MF 等有效回退，使它们通过同一原生显示接口工作。

Metal 使用四槽独立纹理池隔离解码参考帧，单个未完成展示提交，获得 drawable 后选择最新帧。CAMetalLayer 的双 drawable 资源配置不等于允许应用积压两帧。GPU 完成时间不能报告为屏幕实际显示时间。

ScreenCaptureKit 保存有界原生 CVPixelBuffer 引用，VideoToolbox 接收 GPU 裁剪、缩放和颜色转换结果。重配结果区分热应用和重建，能力探测必须编码样本。共享协议 v3、输入租约、网络预算与音频独立调度继续使用现有实现。

## 实现状态与验证

源码已切换为共用 Rust `gpu.rs`、Windows `d3d11.cpp` 和 macOS `metal.mm`。Windows 旧 D3D12/wgpu 接口、Mac wgpu 导入器、WGSL 和仅由旧渲染器使用的 Cargo 依赖已删除。D3D11/Metal 解码导入均释放原解码 AVFrame，复制任务独立保持原图引用直至 GPU 完成。

macOS `media.mm` 接管采集复制和编码。ScreenCaptureKit 系统帧先复制到最多四个应用 CVPixelBuffer，慢消费者占满时丢弃新展示候选；不会无限保留系统缓冲。编码器复用有界 NV12 池和 CPU 兼容上传纹理；帧率调度继续在原始帧侧完成。码率设置返回成功才标为 Applied；画质属性拒绝时能力及 Rebuilt 结果均为 false，不能缓存为已应用。GPU 转换的等待上限为 5 秒，异常实例不再复用。GPU 时间与 CPU 观测时间保持区分。

Windows 全工作区 check/Clippy 通过，前端 254 项测试、lint、构建和格式检查通过。采集 34 项、编码 46 项、主机 154 项批量通过；主机吞吐项批量运行基线不足，独立运行不修改阈值后通过（基线 12.5fps、重复关键帧请求 14fps）。原生渲染 7 项通过；桌面颜色采样项暴露边缘附近小范围平坦判定问题，改为以输出像素为单位检查 17×17 邻域后通过，24 级颜色容差保持不变。失败和复核日志均保留在 `.cache/uu-low-latency/native-cleanup-*.log`。采样修复只改变测试选择，不据此声称编码色差全部解决。基准报告增加运行标识，避免重复运行覆盖先前原始结果。

新的 Windows 便携包和安装包均已构建；便携包内运行库启动及原配置不变检查通过。安装包 EXE 仅有 Tauri 将 UNK 改为 NSS 的 3 个标记字节不同，其余逐字节一致；服务、DLL 和许可证哈希通过。没有运行安装器。旧 v3 包和原报告保留，[本次交付身份](../../../../docs/native-cleanup-20261205.json)独立记录。没有可用 Mac/Xcode 或已配置 Mac 连接，Metal/VideoToolbox 源码尚未经过目标平台编译及设备验证；本笔记保留 proposed，待该项完成再转 implemented。新增 `scripts/test-macos-native.sh` 与原生测试覆盖采集租约、GPU 编码、码率重配、颜色和解码池恢复；常规 CI 只运行无需权限的编译与测试，硬件测试必须显式执行。

Mac 被控仍输出画面内光标，Mac 主控支持协议光标合成；不调用私有全局光标形状 API。Mac 相对输入复用 Pointer Lock 的累计位移，Windows 保留 Raw Input。原有音频队列、控制租约及其他业务能力未新增第二套实现。

实现参考 Apple 的 [drawable 池数量约束](https://developer.apple.com/documentation/quartzcore/cametallayer/maximumdrawablecount)、[drawable 获取与超时](https://developer.apple.com/documentation/quartzcore/cametallayer/nextdrawable%28%29) 和 [编码速度提示属性](https://developer.apple.com/documentation/videotoolbox/kvtcompressionpropertykey_prioritizeencodingspeedoverquality)。drawable 池为 2；应用等待完成及呈现回调，遮挡时最多 250ms 后重试。呈现回调不被伪报为物理扫描显示时间。

## 历史审计

- [原生视频迁移](../../implemented/architecture/2026-12-04-native-video-rendering.md)：部分重叠。替代 wgpu 后端选择，保留原生进程持有 GPU 资源、透明 WebView 和多屏归属理由。
- [CrossDesk 调度](../../implemented/bug-fix/2026-12-04-crossdesk-frame-pacing.md)：部分重叠。最新帧、有界队列和参考链恢复仍成立。
- [Windows 媒体链路](../../implemented/architecture/2026-12-05-uu-media-pipeline.md)：部分重叠。替代 macOS 保留 wgpu 的决定，Windows D3D11、厂商编码及测量边界继续成立。
- [网络控制](../../implemented/architecture/2026-12-05-uu-network-control.md)及[输入光标](../../implemented/feature/2026-12-05-uu-input-cursor.md)：共享契约继续成立，不复制网络控制器或输入租约。

## Alternatives considered

- 保留 macOS wgpu：共享着色器和成熟封装降低原生代码成本；用户选择统一原生后端，减少多层导入与同步。
- 只换显示、不改采集编码：变更较小，但仍有每帧 CPU 回读和 BGRA 复制，不能满足同步优化要求。
- 删除所有回退：代码最少，但损失硬件不可用时的连接能力；保留仍由新链路使用的回退，删除失去调用者的路径。

## Acceptance criteria

运行路径、Cargo 依赖和构建脚本不再使用 wgpu/D3D12；共享颜色、裁剪、光标及生命周期测试继续通过。Windows Rust、Clippy、前端和原生渲染检查通过。macOS CI 包含构建及原生测试，真实 Mac 的编译、显示、GPU 采集编码与热重配必须单独记录，缺少设备时保持待验收。

## Risks

Metal drawable、命令回调及 CVPixelBuffer 生命周期需要独立保护；显示不可用时不能无限保留解码参考。当前本机为 Windows，不能将条件编译检查或代码审阅冒充 macOS 运行验证。历史包不包含本次改动，只有重新构建后才能更新交付身份。

# Agent Note: CPUI 桌面与 GPUI 视频窗口的生命周期

Status: implemented

## Problem

主窗口同时持有浏览器本地存储、命令入口和窗口生命周期。主控、服务通知和本机控制面各自都可以打开窗口。替换应用框架时，这些入口需要共享会话、线程和退出顺序。

## Decision

CPUI 0.4.3 在主线程管理配置、设备、连接和托盘。应用持有 Tokio 运行时、服务连接与进程内状态，工作线程通过消息和唤醒器回到主循环。GPUI 在 Windows 和 Linux 复用独立窗口线程，macOS 从主线程嵌入。每个远控窗口在同一交换链绘制视频与控件。Linux 的 wgpu 回调借用当前编码器，仅在成功绘制后保留颜色附件。窗口销毁时注销回调。

设备与画面偏好按应用身份从旧版数据目录迁入。被控服务继续经原有配置存储处理密码，安装版经过服务。应用内更新沿用已发布的签名格式和空闲检查。

## 关联笔记审计

[核心与 SDK](2026-12-27-engine-sdk.md)持有会话与帧出口。[远控窗口](../../implemented/architecture/2026-12-10-gpui-remote-windows.md)保留原生合成和输入约束，[签名更新](../../implemented/process/2026-12-22-signed-in-app-updates.md)保留服务交接与载荷约束。[本机控制面](../../implemented/feature/2026-12-21-agent-control-plane.md)继续复用已注册窗口。其余匹配项涉及旧版打包、平台媒体或历史验证。Metal 提案约束 Mac 视频实现，Linux 使用独立后端。

## Alternatives considered

CPUI 一次绘制所有内容可以减少事件循环数量，但高帧率视频需要重复回读和 CPU 重绘。独立视频子窗口可以减少渲染器改动，却要协调两套窗口的裁剪、输入和缩放。

## Testing

在 [旧偏好导入](../../../../desktop/src/preferences/legacy.rs) 中用独立样本检查设备覆盖项与全局默认值，Windows 用真实 LevelDB 的副本检查 UTF-16 数据。签名和安装检查分别由更新模块及打包脚本负责。三端的全屏、断开、重连、退出、原位升级和实机性能分别验收。性能采用[独立帧门槛](../testing/2026-12-24-1080p59-acceptance-floor.md)。

## Consequences

主界面和视频窗口可以独立刷新，应用承担两套事件循环的协调。旧窗口事件与新连接并发时沿用会话代次检查。主程序退出时停止接收新请求并回收被控和主控会话。无托盘宿主时保留退出入口。

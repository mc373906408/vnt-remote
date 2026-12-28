# Agent Note: CPUI 桌面与 GPUI 视频窗口的生命周期

Status: implemented

## Problem

主窗口同时持有浏览器本地存储、命令入口和窗口生命周期。主控、服务通知和本机控制面各自都可以打开窗口。替换应用框架时，这些入口需要共享会话、线程和退出顺序。

## Decision

CPUI 0.4.3 在主线程管理配置、设备、连接和托盘。应用持有 Tokio 运行时、服务连接与进程内状态，工作线程通过消息和唤醒器回到主循环。GPUI 在 Windows 和 Linux 复用独立窗口线程，macOS 从主线程嵌入。每个远控窗口在同一交换链绘制视频与控件。Linux 的 wgpu 回调借用当前编码器，仅在成功绘制后保留颜色附件。窗口销毁时注销回调。

设备与画面偏好按应用身份从旧版数据目录迁入。被控服务继续经原有配置存储处理密码，安装版经过服务。应用内更新沿用已发布的签名格式和空闲检查。

## Mac 被控权限

「访问本机」按系统能力选择入口。ScreenCaptureKit 的共享源请求在工作线程等待。支持按应用授权的系统上，键鼠权限只提供「打开系统设置」，点开「系统与 App 保护覆盖」后从主列表添加应用。授权范围在添加时选择，信息面板里的加号用于选择受控 App。手动添加时，访达选中当前进程的 `NSBundle.mainBundle.bundleURL`，避免选错同名副本。未打包的开发进程不能代表应用请求授权。

macOS 27.3 起，普通 `AXIsProcessTrusted` 对只获单个 App 许可的客户端也可能返回真。远程桌面的键鼠控制跨越窗口，检查时指定 `kAXTrustedCheckTargetAllApplications`。运行时解析系统公开的目标键和值，较早 SDK 构建的应用也能在新系统使用。缺少这两个常量时保留原有的主线程授权请求，弹窗异步出现。部分许可与整机许可分别显示。观看模式只需屏幕录制。[Apple 平台变更](https://developer.apple.com/news/?id=oqng0zjk)

授权或设置操作发生后，主窗口离开再返回时复查一次。请求仍在处理就等它完成，平时只读[启动快照](../bug-fix/2026-12-08-macos-host-throughput.md)。系统要求重启时仍需重新打开应用。

## 关联笔记审计

[核心与 SDK](2026-12-27-engine-sdk.md)持有会话与帧出口。[远控窗口](../../implemented/architecture/2026-12-10-gpui-remote-windows.md)保留原生合成和输入约束，[签名更新](../../implemented/process/2026-12-22-signed-in-app-updates.md)保留服务交接与载荷约束。[本机控制面](../../implemented/feature/2026-12-21-agent-control-plane.md)继续复用已注册窗口。其余匹配项涉及旧版打包、平台媒体或历史验证。Metal 提案约束 Mac 视频实现，Linux 使用独立后端。

## Alternatives considered

直接请求辅助功能授权在旧系统中能拉起系统弹窗。在 macOS 27.3.1 的本地签名版本中，系统收到整机请求后记录 `notEntitled` 和 `recentlyDenied`，用户点击后看不到弹窗。把同一操作再放到设置入口旁会让人误以为仍可以直接批准。每次窗口激活时重新读取权限能立即显示手动更改，代价是普通窗口切换也承担同步查询开销。现在保留手动刷新，授权返回只触发一次读取。

CPUI 一次绘制所有内容可以减少事件循环数量，但高帧率视频需要重复回读和 CPU 重绘。独立视频子窗口可以减少渲染器改动，却要协调两套窗口的裁剪、输入和缩放。

## Testing

Apple M2、macOS 27.3.1 上，未打包进程的请求和访达定位均返回错误。`native_queries_preserve_json_boolean_types` 检查授权标志的 JSON 类型，避免 Objective-C 比较表达式变成数字 0 或 1。`scoped_accessibility_uses_settings_even_with_an_empty_app_list` 覆盖未授权、部分授权、整机授权和旧系统的按钮选择。`permission_prompt_rechecks_once_after_return_and_completion` 覆盖普通切窗、对话框先返回和请求完成后只复查一次。实机系统设置首次保存了逐应用许可和拒绝整机访问。改从主列表授权后，系统记录整机访问已允许，Windows 和 Linux 主控各在同一测试窗口的 (410, 280) 发送左键和左 Shift，窗口均收到完整的按下和释放事件。[实机配置方法](../../../../docs/macos.md)

在 Ubuntu 24.04 安装 [Checks 52177268932](https://github.com/mc373906408/vnt-remote/actions/runs/52177268932) 的 DEB，逐字节核对安装后的主程序。两个独立 Xvfb 桌面分别运行同批 SDK 的示例被控与 CPUI 主界面。主界面输入地址后连接，GPUI 窗口接收 960×540 色块，F11 进入 1440×900 全屏。退出全屏、关闭远控窗口、从主界面重新连接，第二轮同样读到 RGB (217, 48, 32)。此项检查窗口生命周期与实际像素，硬件性能另测。

在 [旧偏好导入](../../../../desktop/src/preferences/legacy.rs) 中用独立样本检查设备覆盖项与全局默认值，Windows 用真实 LevelDB 的副本检查 UTF-16 数据。签名和安装检查分别由更新模块及打包脚本负责。三端的全屏、断开、重连、退出、原位升级和实机性能分别验收。性能采用[独立帧门槛](../testing/2026-12-24-1080p59-acceptance-floor.md)。

## Consequences

主界面和视频窗口可以独立刷新，应用承担两套事件循环的协调。旧窗口事件与新连接并发时沿用会话代次检查。主程序退出时停止接收新请求并回收被控和主控会话。无托盘宿主时保留退出入口。

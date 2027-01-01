# VNT Remote 0.4.0

0.4.0 增加虚拟屏、键盘映射和浏览器主控，并让 Android 与 iOS 接入共享移动会话与界面。桌面与移动客户端通过 QUIC / VNT 连接，浏览器通过 WebRTC 连接同一套被控核心。

## 新增功能

- 虚拟屏支持无头自动创建、扩展和独占模式，以及跟随主控、1080p、2K、4K、宽屏、自定义尺寸、方向和缩放设置；系统按实际支持能力开放刷新率与显示模式。
- Windows 安装包集成签名虚拟显示驱动，区分自有设备与第三方设备，处理占用、超时回滚、服务停止和异常退出后的布局恢复。macOS 与 Linux 提供各自的虚拟显示适配。
- 键盘映射支持内置预设、自定义组合键、录制与冲突检查，并在断线、切屏和控制权变化时释放按住的按键。
- Web 主控优先协商 H.265，不支持时自动回退 H.264；支持 Opus 系统音频、DataChannel 输入、切屏、动态分辨率和连接恢复。
- 独立信令程序提供设备登记、邀请授权与断线恢复，附带 Docker Compose、HTTPS/WSS 和 coturn 配置。
- Android 与 iOS 0.4.0 使用共享移动会话和离线界面，接入虚拟屏、键盘映射和连接恢复；iOS 提供未签名设备 IPA、Apple Silicon 模拟器应用和 Xcode 工程，实体 iOS 验收继续保留。
- C SDK 继续使用 ABI 1，追加虚拟屏和键盘映射入口，并提供三端 SDK 与 C++ 示例。

## 下载与安装

桌面安装包及 SDK 从 [VNT Remote Releases](https://github.com/vnt-dev/vnt-remote/releases/tag/v0.4.0) 下载，Android APK 从 [Android Releases](https://github.com/vnt-dev/vnt-remote-app/releases/tag/v0.4.0) 下载。

- Windows x64：使用 Inno Setup 安装包；服务和驱动安装需要管理员授权。
- macOS 14+ Apple Silicon：打开 DMG，将应用拖入“应用程序”；首次共享需要屏幕录制和辅助功能权限。
- Ubuntu 24.04 x86_64：安装 DEB，在已登录的 X11 或 Wayland 会话使用；Wayland 共享与控制需要系统 Portal 授权。
- Android 7.0+：按设备选择 arm64-v8a 或 x86_64 Release APK，沿用既有发行证书签名。
- iOS / iPadOS 17+：设备 IPA 需要使用自己的 Apple 开发者身份重新签名后安装；模拟器 ZIP 用于 Apple Silicon Mac。设备包没有 Apple 发行签名，不是 App Store 或 TestFlight 发行。安装与源码构建见 [iOS 说明](../mobile/ios/README.md)。

自建浏览器入口见[部署说明](../deploy/README.md)，原生集成见 [C SDK](../sdk/README.md)。

## 验证范围与已知限制

本次按当前已验证实现发布，实体设备与测量条件不足的项目继续验收。

- Windows 11 来宾已覆盖签名驱动安装、升级、卸载及强杀、停服、S3/S4、正常断开和副屏状态变化后的恢复。实体屏休眠、热插拔和遮黑恢复仍需单独实测。
- Windows 10 19045 上，Virtual Display Driver 26.12.3 存在设备启动却没有虚拟显示输出的问题；本版保留占用保护和超时回滚。虚拟屏首帧等待[上游修复 #486](https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/486)。
- 当前版 Android 真机视频与输入、iPhone/iPad Safari 真机触摸和系统键盘仍待验收，模拟器结果单独记录。
- 实体 GNOME 桌面、高刷新率实际呈现与物理输入至出光仍需相应环境。采集至提交的数据不作为实体出光延迟。
- 4K 记录实际帧率，60 fps 作为请求档位。Mac 新包的新增运行测试暂缓。
- 保留 Android、跨公网、高刷以及部分 TURN 逐秒窗口的未达标结果，不把整窗平均值写成每秒全部通过。

性能窗口、安装与恢复证据及失败对照见[跨平台验收记录](../.agents/notes/implemented/testing/2026-12-28-cross-platform.md)。

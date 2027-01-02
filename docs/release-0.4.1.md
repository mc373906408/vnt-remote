# VNT Remote 0.4.1

0.4.1 改善弱网下的文字清晰度和首帧恢复，修复两处可能使 VNT 会话持续使用中继的问题。建议控制端和被控端都更新到 0.4.1，再重新连接。

## 画面与连接

- 带宽不足时优先保持分辨率和每帧画质，降低发送帧率。网络恢复后逐步提高帧率。多屏会话按实际打开的屏幕分配带宽。
- 首次连接时给正常到达的大关键帧留出重组时间。切换窗口后，静止区域在一轮补清结束时统一显示，减少逐行刷新的现象。打字和拖动仍会立即更新。
- 远程窗口顶部和「详情」显示 QUIC 直连、VNT P2P 直连或 VNT 中继。上下行路径不一致时，↓ 表示接收，↑ 表示发送。
- VNT 优先为当前会话探测直连，最后一条会话结束后释放辅助套接字。对称 NAT 下持续查询通信端口的公网映射，并向对端同步辅助端口。Windows 探测到不可达端口后可继续接收其他 UDP 数据。

## 下载与兼容性

[桌面、iOS、SDK 与完整交付包](https://github.com/vnt-dev/vnt-remote/releases/tag/v0.4.1) · [Android 签名安装包](https://github.com/vnt-dev/vnt-remote-app/releases/tag/v0.4.1)

- Windows x64 使用 Setup 安装包，macOS 14 及以上的 Apple Silicon 设备使用 DMG，Ubuntu 24.04 x86_64 使用 DEB。Windows 安装版和 macOS 支持应用内签名更新。Mac 应用采用临时签名，尚未公证。
- Android 7.0 及以上按设备选择 arm64-v8a 或 x86_64。iOS / iPadOS 17 及以上的设备 IPA 需要使用自己的 Apple 开发者身份和描述文件重新签名。另提供 Apple Silicon 模拟器应用。[iOS 安装说明](https://github.com/vnt-dev/vnt-remote/blob/v0.4.1/mobile/ios/README.md)
- 继续使用协议 5 和 C SDK ABI 1。完整交付包包含三端 SDK、C++ 示例、Web 主控、Windows 与 Linux 信令程序、部署配置和对应源码。[自建服务说明](https://github.com/vnt-dev/vnt-remote/blob/v0.4.1/deploy/README.md)

## 已知限制

Windows 与 Linux 在内网双机测试中建立了双向 UDP 直连，完成 120 轮心跳。断开后，双方诊断进程的 UDP 套接字都从峰值 10 个回到 2 个。跨公网的直连效果仍待实测，具体取决于两端的 NAT 映射、防火墙和网络策略。无法建立直连时会继续使用中继。

Windows 10 19045 上的虚拟显示驱动仍可能启动后没有画面。[驱动问题 #486](https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/486)

Android、iPhone 和 iPad 的实体设备体验、高刷新率及物理输入到屏幕显示的延迟仍待验收。[跨平台验证范围](https://github.com/vnt-dev/vnt-remote/blob/v0.4.1/.agents/notes/implemented/testing/2026-12-28-cross-platform.md)

# Agent Note: 0.4.0 跨平台验证按会话端点和测量窗口取证

Status: implemented

## Problem

安装包生成、建立连接、解码、提交给合成器以及物理屏幕出图分别发生在不同位置。只检查版本或信令会漏掉旧客户端黑屏、切屏时点击错位和浏览器首帧失败。

## Decision

以协议 5 和 ABI 1 的公开入口建立连接。分别记录发送方版本、接收方版本、协商编码、独立帧数、输出尺寸、渲染错误及未释放的帧。旧版互通按方向取证。浏览器记录选中候选对、实际 RTP 编码、解码计数和呈现计数，同时在操作系统窗口中核对测试标签确实处于前台。自动化会话中的 `document.visibilityState` 和 `document.hasFocus()` 不能独立证明前台呈现。虚拟屏检查操作前后拓扑、实际模式和采集结果。

1080p60 稳态窗口至少 60 秒。HEVC 预算 8–15 Mbps，H.264 预算 12–20 Mbps。原生按非零采集时间去重，全窗独立帧率至少 59 fps，保留逐秒计数定位波动。校正时钟后的采集至提交 P95 ≤ 50 ms、P99 ≤ 80 ms。浏览器 P2P 每秒至少呈现 55 张，按帧回调记录呈现时间及可得的接收、采集时间。局域网 RTT 上限为 5 ms。中继和跨公网另外记录路径、吞吐和延迟。[原生测量口径](2026-12-24-1080p59-acceptance-floor.md)

开启 `VNT_TEST_FRAME_TIMING` 时，浏览器夹具每秒用两次系统时钟读数夹住一次媒体时钟读数。以两次读数的中点换算该时刻的时间差，并保存读数跨度。Linux 媒体时钟从首次调用开始计时，进程启动和设备注册只能给出起点范围。按同一会话的 RTP 时间戳关联采集和提交回调，用相邻校时样本插值，未匹配的帧单独计数。采集到提交包含编码、传输、解码和浏览器排队，物理出光需要独立测量。

## 关联笔记审计

[引擎与 SDK](../architecture/2026-12-27-engine-sdk.md)持有 ABI 约束，已有 4K 和高刷记录反映各自硬件。此处覆盖 [虚拟屏](../architecture/2026-12-28-virtual-display.md)、[键盘映射](../feature/2026-12-28-keymap.md)、[浏览器媒体](../architecture/2026-12-28-webrtc.md)和[信令](../architecture/2026-12-28-web-signaling.md)。过往版本数据保留在各自笔记。

## Testing

本机原始记录位于 `target/verify040/`，构建产物位于 `target/release/bundle/`。以下结果覆盖列明的测试机和窗口。

- Ubuntu 24.04 的 SDK 解包后通过 `sdk-x11`。Windows 0.2.0 和 0.2.1 主控经 QUIC 从 Linux 0.4.0 各收到 150 张独立的 1280×720 H.264 画面，D3D11VA 渲染错误均为零。见 `view020/result.json` 和 `view021/result.json`。
- 反向由 Windows 旧版发送 3840×2160，Linux 0.4.0 SDK 软解。0.2.0 的 H.264 和 HEVC 分别交付 18、22 张，0.2.1 分别为 29、30 张。四次释放后持有数均为零。DXGI 报拒绝访问，回退采集有等待，取帧窗口由 5 秒延至 14 秒。见 `observe020b.log` 和 `observe021.log`。
- Ubuntu 24.04 完成 DEB 从 0.3.0 到 0.4.0 的升级。旧主控连新被控、新主控连旧被控分别交付 295 张 1280×720 H.264 画面，旧调用者换用新 ABI 1 库交付 297 张，持有数均归零。见 `ubuntu-upgrade2.log` 和 `compat030.log`。新版 SDK 解包后通过 `-DVNT_TEST_X11=ON` 重新构建 C++ 示例并执行 `sdk-x11`，见 `linux-new-sdk.log`。
- 隔离的 GNOME Wayland 会话使用 Mutter 46.2、Portal 和 PipeWire。以 1280×720 备用输出为初始布局，逐次比较操作前后的 DisplayConfig 布局。1920×1080 60 Hz 扩展、独占、2 倍缩放，1080×1920 90 Hz 独占，2560×1080 120 Hz 与 2560×1440 144 Hz 扩展均取得整帧并恢复布局。3840×2160 60 Hz 独占首次未出图，随后扩展和 2 倍缩放独占各取得 33,177,600 字节并恢复布局。见 `wayland-{extend,exclusive,hidpi,portrait,uw,144,4k,4k-probe,4k-exclusive}.log`。刷新率来自实际输出模式，持续帧率单独计量。
- Android 0.4.0（versionCode 5）在独立的 qa040 包中测试。Legion Y70 上完成四组共 15 项，含软件 H.264、硬件编码链路、键盘面板、设备规则校验、旋转、Surface 重建、前后台恢复和 5 次重连。x86_64 模拟器的编辑器、工作区、事件、操作和手势共 36 项通过，视频和键盘另有 6 项通过。见 `arm040-retest.log`、`emu040-ed.log`、`emu040-video.log`。真机首轮 Activity 未进入 RESUMED，复测前确认亮屏、前台可用。
- x86_64 模拟器的原版 Android 0.2.0（versionCode 4）连接 Windows 0.4.0 合成被控。首次出现 Surface 连接错误和零帧。复测在新建、已存 TCP、混合和 QUIC 四组配置下均通过解码、实际编码器报告、Activity 重建和原会话恢复。见 `android020-040.log`、`emu020-repeat.log` 及其主机日志。
- x86_64 模拟器从 Android 0.2.0 覆盖升级至 0.4.0 后，36 项界面和会话测试通过。另有 10 项视频、键盘和生命周期测试通过。连续重连 10 次，每次收到新会话的解码画面。原生堆从 48,946,496 增至 89,465,456 字节，线程数从 39 增至 40，均在本次测试的阈值内。见 `dual74/upgrade11.log`、`dual74/androidVideo12.log` 和 `dual74/reconnect12.result`。Debug 与 Release Lint 均报告零问题，见 `dual74/android11.log` 和 Android 项目的 `app/build/reports/lint-results-{debug,release}.txt`。
- Windows 合成被控用 `android_fixture --audio` 发送 Opus 测试音。Android x86_64 分别载入 TCP、混合和 QUIC 三种旧配置，客户端直连均协商 QUIC。每组经 JNI 读到非静音 PCM，`AudioTrack` 各消费至少 4,800 帧。多屏被控端在内部单屏会话将 `hello.transport` 设为 2，对外返回原始握手的传输类型。内部接入日志中的 `Tcp` 描述单屏通道。见 `dual74/audio14.log`、`dual74/audio14-fixture.log`、[多屏路由](../../../../crates/vnt-host/src/screens.rs)和[客户端握手](../../../../crates/vnt-client/src/lib.rs)。
- Android 虚拟屏回填改动后，在 16 KB 页 x86_64 模拟器覆盖安装新版 Debug 包。37 项基础测试覆盖查看实体屏时读取副屏的 2560×1440、120 Hz、HiDPI 规格和移除后的清空。11 项视频、键盘及生命周期测试通过。额外连续重连 10 次均解出新会话画面，预热后原生堆从 50,942,704 增至 89,763,712 字节，线程从 39 增至 41，增量低于 64 MiB 和 8 个线程的测试上限。见 `dual74/base14.log`、`dual74/video14.log`、`dual74/reconnect14.log` 和 `dual74/reconnect14.result`。
- Apple M2 在普通 1600×900 和 1920×1080 HiDPI 间切换，共完成 16 次创建和释放，其中 6 次使用独占分支，系统报告 60 Hz。测试机使用备用输出。远端记录 `virtual18.log` 和 `virtual18.exit`。
- Edge 的 H.264 在主屏和 320×240 区域间往返成功。强制 relay 的 coturn UDP 链路实际解码画面并收到了音频 RTP。Chromium 1248 测试构建开启 HEVC 接收后，实际解码 H.265 并往返切屏。Edge 160 强制开启该特性时页面进程退出。见 `avc1.log`、`relayudp.log`、`chrome1248.log` 和 `hevc5.log`。
- 强制 TURN TCP 后，浏览器选中 relay，收到 1280×720 H.264 画面和 294 个音频包，切换到 320×240 后返回主屏。TLS 尝试出现 ICE 701，等待超时。关闭硬件编码后，自动协商先请求 HEVC，收到拒绝后改用 H.264 并完成两次切换。指定 HEVC 时收到硬件编码要求。见 `relay-tcp4.log`、`relay-tls2.log`、`fallback-host2.log` 和 `forced-hevc2.log`。
- Windows 合成双屏、本机浏览器 P2P，Edge H.264 预算 15 Mbps，61.012 秒内平均接收 56.69、解码 55.89、呈现 49.43 fps，载荷 12.59 Mbps。Chromium HEVC 预算 12 Mbps，61.012 秒内接收 59.41、解码 59.14、呈现 53.94 fps，载荷 11.91 Mbps。两次呈现速率均低于 55 fps。HEVC 收包至合成提交 P95 为 359.4 ms，采集时间缺失。见 `avc60tmp.log` 和 `chromiumHEVC60.log`。

- TURN TLS 后续在强制中继下选中 `relayProtocol=tls`。coturn 记录 351 个 TLS 载荷，浏览器收到 120 个音频包。12.009 秒的 H.264 窗口中解码和呈现均为 59.87 fps，视频载荷 6.01 Mbps，收包到合成提交 P95 为 46.06 ms。该窗口只验证 TLS 传输。见 `tls-present3.log`。
- macOS 合成被控到桌面浏览器的 H.264 和 H.265 分别解码 47、42 帧，Ubuntu 合成被控的 H.264 解码 45 帧。Android 模拟器浏览器连接 macOS、Ubuntu 时分别解码 26、38 帧 H.264，收到 195、271 个音频包。见 `mac-client-{avc,hevc}.log`、`linux-client-avc2.log`、`mac-android-avc3.log` 和 `linux-android-avc.log`。
- Windows 10 19045 借用已禁用的第三方 Virtual Display Driver 26.12.3.103。启用后设备报告正常，10 秒内始终只有原来的 1920×1080 60 Hz 输出，QueryDisplayConfig 没有对应的已连接目标。请求返回超时，复查设备已禁用，借用和安装归属记录均为空，布局一致。见 `dual74/vdd4.result` 和测试机的 `vdd6.out`、`vdd6.err`。
- Windows 11 在 125% 缩放下用 `dual74/permon.rs` 调用驱动管理和采集入口，枚举得到 2560×1440 60 Hz，调用后线程 DPI 上下文一致。借用已禁用的第三方设备创建 1920×1080 60 Hz 扩展屏，首帧读回 8,294,400 字节。正常释放和进程以 42 退出后由独立清理进程恢复两项均通过。异常退出时有两屏及对应借用记录，恢复后只有原屏，原点和模式一致，设备禁用，借用及安装归属记录为空。见测试机的 `frame9extend.out`、`frame9cr.out` 和 `frame9cr-recover.out`。该用例直接调用恢复入口，服务重启调度另测。

Windows 11 26100 使用 `dual74/dpi12.rs` 借用原本禁用的第三方设备，在扩展屏上将 2560×1440、60 Hz 的缩放从 125% 调到 200%。三次采集均读回 14,745,600 字节。首次正常释放后恢复 125%。第二次在采集后以 42 退出，仍有两块屏并保留借用和缩放记录。独立清理进程返回 0，重新打开同一目标时再次读到初始档位 1（125%）。每次清理后仅余原来的 2560×1440、60 Hz 输出，设备禁用，借用、缩放和安装归属记录均为空。见 Windows 11 测试机的 `dpi13standard-extend.out`、`dpi13crash.out`、`dpi13crash-recover.out` 和 `dpi13reopen-extend.out`。本地缩放范围、镜像源和布局等 5 项测试通过，见 `dual74/monitor13.log`。

### 0.4.0 正式发布与 iOS 附件

核心 [PR #26](https://github.com/vnt-dev/vnt-remote/pull/26)与 Android [PR #4](https://github.com/vnt-dev/vnt-remote-app/pull/4)均由维护者合并。[桌面正式版](https://github.com/vnt-dev/vnt-remote/releases/tag/v0.4.0)和 [Android 正式版](https://github.com/vnt-dev/vnt-remote-app/releases/tag/v0.4.0)均已公开为稳定版。桌面发布工作流 `53138321316` 的三个桌面构建及发布清单均成功，成品来源为 `48198dfaa11b1354474f82388e92787d0fcc71a3`；后续 lint 与排版提交没有移动标签。完整 PR Checks `53140264835` 通过。

`target/verify040/release040/core-assets-verified.json` 记录 10 项桌面附件的独立下载摘要，以及使用 `desktop/updater.pub` 对 Windows 安装包和 macOS 更新载荷的验签。Linux 100 与本地离线复核均通过；更新清单的版本、平台、签名文本和规范 URL 均对应同一组附件。本轮没有新增 Mac 桌面应用运行测试。

新增 iOS 从 `1e85670634e2d4da4e9f79271f5948c0931eb08b` 构建，Xcode 27.3，版本 0.4.0、构建号 5，最低系统 17.0。arm64 设备与 Apple Silicon 模拟器 Release 原生构建均成功，应用标识为 `com.rustvnt.remote`。设备 IPA 为 4,725,598 字节，SHA-256 为 `7dcd231a6e1527259592dca4896959a4ac34dc8adf51152ee7e24a7d6d4a2021`；模拟器 ZIP 为 4,748,202 字节，SHA-256 为 `14adfa325fbbdc0ce0a24e9906b5412fbe4f488bb03c2ef831d8cb491c02c94c`。两包通过身份、版本、平台、架构、设备族、12 项共享资源、测试附件缺席、CRC 和执行位检查；模拟器临时签名严格验证通过。回传后再次核对摘要与归档属性，见 `ios544-result.json` 和 `ios-assets-verified.json`。这不是实体 iOS 视频、触摸、键盘或恢复的新增验收。

完整交付 ZIP 更新为 223,009,120 字节，SHA-256 为 `40ab3f67cb78ddc029ccf149cda9b0990b5ce46f9837ab8de217d7a300c51ee8`，根清单覆盖 1,148 个文件，ZIP 共 1,149 项。桌面安装包、SDK、Android 签名 APK 与正式 Release 一致，新增 iOS 成品、更新元数据及三个精确来源的源码快照，包内不再存在未签名 Android Release APK，Linux 信令执行位保留。`delivery-final-verified.json` 记录包内摘要和 CRC；原第 501 轮 ZIP 另存为 `target/release/bundle/vnt-remote-0.4.0-delivery-501-pre-formal.zip`。

新增流程由正式 [PR #27](https://github.com/vnt-dev/vnt-remote/pull/27)持有。下载表 13 项回归、定向 lint、格式、Shell 语法和 Python 编译检查通过。首轮 GitHub iOS 与 macOS 作业没有取得 hosted runner，15 分钟后取消，注释报告 macOS arm64 容量不足；没有开始构建，不能描述为代码检查通过或失败。实际 iOS 成品由上述 Mac 构建机验证。末次笔记门禁收据保存在 `release040/notes-final.json`。Apple 正式分发仍需要有效身份和描述文件，其余实体验收缺口不因公开 Release 清除。

### Windows 第三方设备占用与独立安装

Windows 10 19045 的 74 上，`dual74/conflict207.rs` 直接引用当前驱动、布局、缩放和枚举模块。用户卸载 UULAN 之前，测试进程将最初禁用的 `ROOT\UULANVDD\0000` 置于已启动状态。该设备运行 26.12.3.103，尚无对应显示目标。扩展和独占两个入口均在 1 ms 内报告该实例已被占用。调用恢复入口后，该设备仍为 `CM_PROB_NONE`，原屏位置、1920×1080 60 Hz 模式及数量一致。测试进程随后释放设备，重新借用时等待 10.149 秒仍无目标，完成超时回滚。六次采样均无借用、缩放和安装归属记录，服务持续运行。测试进程、计划任务和临时目录已清理。`dual74/conflict207/observations.zip` 的 SHA-256 为 `11462b7ec7623dc5ba6b4b8eec5447ad2091728675768f92cbfbbc68b37fd9bf`。此处模拟启动设备的另一使用者，覆盖了已启动但尚未出图的窗口。

用户卸载 UULAN 后，74 上的该实例、驱动包和 `VDDPATH` 均已清除。Oray 和 GameViewer 适配器仍在运行。`dual74/own208.rs` 使用安装包暂存目录内的 INF、DLL 和签名有效的 CAT，通过 VNT 自身安装入口创建 `ROOT\VNTREMOTEVDD\0000`，安装后设备禁用，配置目录和 `oem146.inf` 归属均匹配。首次 1080p60 扩展等待 10 秒仍无目标，后续独占、异常退出和其他规格的用例未执行。独立清理和卸载均成功，系统复查自有设备及驱动仓库内匹配项均为零，仅余原有屏幕，两块其他适配器状态仍正常。原有 0.2.0-beta.7 客户端及服务运行。`dual74/own208/observations.zip` 的 SHA-256 为 `31d0112e3e3d33db58c0e8ec9fd1edf992fa9184a529333ca1b57c29c103d478`。

诊断复测使用同一份 26.12.3.103 包。驱动日志在 09:17:39 记录 `Adapter Initialization Status: 0` 和 `InitAdapter called successfully`，随后没有初始化完成回调记录。设备启用期间 8 次采样均为 `CM_PROB_NONE`，12 次全程采样均只有原来的一块屏幕。两轮测试期间，Windows 错误报告分别在 09:13 和 09:17 记录 `LiveKernelEvent 193 / 801 / C0000182`，与[上游 Windows 10 报告](https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/486#issuecomment-7893564508)一致。该机的虚拟屏首帧待上游修复后复测，当前只计入设备生命周期、占用保护和超时回滚。[驱动版本取舍](../architecture/2026-12-28-virtual-display.md#alternatives-considered)

`dual74/own208/diagnostic209.zip` 的 SHA-256 为 `400d8a1ca1c6b50f690158e8f0d56a801ffab32cb0505743f47f01214e639708`。归档和首次安装记录均与远端副本逐字节核对。74 的诊断目录、脚本和上传包已清理，复查测试任务与进程数均为零，原客户端和服务运行，系统仍枚举到一个显示器。

### 显示变更的控制循环回归

外层会话在显示变更完成前仍处理控制消息。可控等待的协议回归覆盖心跳应答、旧修订号输入丢弃、并发拓扑请求拒绝、失败后恢复当前屏幕输入及主动断开。初轮心跳与断开用例均在修复前失败，修复后通过。补齐合法的输入序号后，`cargo test -p vnt-host --lib -- --nocapture --test-threads=1` 完整串行运行得到 193 通过、0 失败、9 忽略；原始记录为 `windows-clean34/host45-serial.log` 和 `host45-serial-result.json`。此前并行运行的七项失败保留在 `host45-full.log`，不作为最终通过结果。

Windows 安装构建显式选择 `vnt-remote`、`vnt-sdk` 和 `vnt-host`，与 `npm run build:installed` 的目标一致。服务入口位于 `crates/vnt-host/src/bin/vnt-service.rs`。只选桌面和 SDK 会保留同版本的旧服务，主程序版本与安装暂存目录一致不能排除此情况。来宾在运行前分别核对安装后的主程序、服务以及 SDK 的 SHA-256。`windows-clean34/attempt49-artifacts/` 保留漏编服务的安装包和输入回执；`attempt49-guest-evidence.zip` 仍记录旧服务下的控制队列拥塞，该次结果不用于评价异步显示变更修复。

Windows 11 LTSC 26100 的一次性来宾使用旧安装包快照，SHA-256 为 `93337ed3ff1a562cc5cf3354abb26a8a01d9737ac233ab5f4d298e1950f732a9`。首次连接因来宾下载 x264 超时而在创建虚拟屏前失败。测试随后离线放置与 `tools/x264-worker/runtime.json` 一致的运行库，DLL 的 SHA-256 为 `a58995b5af6d0fcf5d17f354bfa54bb05d99056ed167eec9c8e86a3a63478ec1`；此步骤仅准备运行环境，不改变产品的按需下载策略，也不证明无人值守安装。

旧包在基线阶段收到 5 张独立的 1280×800 画面，请求 1920×1080、60 Hz 扩展屏后断开，整个探测耗时 5.879 秒。服务日志记录 `application control queue congested`，客户端收到会话过期。停止服务后的 0、5、20 秒采样中，自有虚拟显示设备仍处于启用状态。结果及日志位于 `windows-clean34/attempt48-guest-result.json` 和 `attempt48-guest-evidence.zip`，归档 SHA-256 为 `990ba6faa9df6aa5add5b69444a7afeeebd1a6a8d3960c76d20a377aeb3eb125`。这组只证明旧包复现，包含修复的新包及实际驱动恢复另行核验。

包含新服务的 Windows 安装包及 SDK 记录在 `windows-clean34/windows50-artifacts.json`，构建前后的 349 项输入哈希一致。`attempt51-guest-result.json` 中，同一扩展请求返回“虚拟显示器 10 秒内没有出现”，SDK 仍能查询会话并取得显示错误和屏幕状态，主动断开及引擎销毁均返回 0。设备最终恢复禁用，服务日志重新取得原屏关键帧。这组证明超时错误和清理可返回到会话，不证明虚拟屏创建或恢复后持续交付已通过。

同一来宾停止服务后直接启用自有设备，12 秒后的系统枚举同时列出 1280×800 原屏和 1920×1080 副屏。诊断只临时开启驱动日志开关，最终按原始字节恢复配置并禁用设备。`attempt52-guest-result.json` 和 `attempt52-guest-evidence.zip` 保留配置恢复断言、设备绑定及系统显示列表；归档 SHA-256 为 `8e5bb7549bd4a11d597cbdba743cfbda1d0981055fe6bb923dec9b32aedf273e`。这排除“该来宾始终无法创建任何虚拟输出”的判断，应用枚举、设备关联和创建时序仍需独立定位。

`windows-clean34/attempt54-guest-evidence.zip` 用静态链接的原生探针同时调用应用的原始枚举源码、DXGI 和 DisplayConfig。全局 SetupAPI 启用及 PowerShell 启用均取得自有设备对应的活动目标；副屏由 `flags=2` 的 Microsoft Basic Render Driver 暴露，设备目标 LUID 对应另一适配器。原应用枚举始终只有原屏，等待 12 秒也不改变结果。当前枚举保留软件适配器上的已连接输出，身份仍由 GDI 名称与 DisplayConfig 关联。最初的 `attempt53` 探针缺少 VC 运行库，退出码为 `0xC0000135`，不作为启用或枚举证据。长驻 PowerShell 的 `Screen.AllScreens` 还可能缓存上次布局，逐次原生查询作为本组显示状态的依据。

修复后的同一原生探针在 `attempt56-guest-evidence.zip` 中，从启用后的第 1 秒起持续列出原屏及 1920×1080 虚拟屏，虚拟标识和 `ROOT\VNTREMOTEVDD\0000` 归属均正确，结束时设备恢复禁用。`windows55-build-result.json` 的完整安装目标构建成功，349 项输入在构建前后保持一致。相对上一组输入仅有 Windows 输出枚举和浏览器夹具的格式调整；安装包会话内的实际创建、视频及恢复结果单独核验。

同一磁盘恢复启动后，`attempt57-guest-result.json` 与 `attempt57-guest-evidence.zip` 记录完整安装包的四阶段 SDK 测试。安装后的主程序、服务分别匹配 `windows55-artifacts.json`，ABI 为 1、版本为 0.4.0。基线、扩展、竖屏、独占和关闭阶段分别收到 16、50、37、36、5 张独立时间戳画面，尺寸依次为 1280×800、1920×1080、1080×1920、1920×1080、1280×800。屏幕状态报告扩展 60 Hz、竖屏 90 Hz、独占 60 Hz；这里的刷新率不表示虚拟机实际持续交付率。四次可用状态转换分别约为 0.74、1.39、1.01、0.47 秒。独占时仅发布虚拟屏，关闭后重新发布原屏。原生枚举的测试前后拓扑完全一致，停机后 0、5、20 秒的设备状态均为禁用，SDK 断开和引擎销毁返回 0。归档 SHA-256 为 `896bce6a59a5a72587ed65b654ace16e2ee1376fb97fd61385bbced1eb50795a`。显示管理 5 项串行定向测试另通过，见 `windows55-monitor-tests.json`。

本次枚举修复后的完整被控核心串行回归为 193 通过、0 失败、9 忽略，耗时 250.88 秒，命令及摘要保存在 `windows55-host-tests.json`。其中包含慢速显示变更期间的心跳、旧输入过滤及主动断开回归。

`attempt60-guest-result.json` 和 `attempt60-guest-evidence.zip` 覆盖真实安装服务的客户端进程崩溃与服务进程崩溃。两组先在独占屏实际解出 1920×1080 画面。强制结束客户端后，第 0、8、23 秒采样保留虚拟屏，第 45、70 秒采样与原始拓扑一致。此窗口包括传输断线识别时间，只证明实际保留及最终恢复，不把它解释为 15 秒重连计时的精度测量。服务进程从 PID 5680 被强制结束后自动以 PID 1720 运行，第 5、12、30 秒采样均已恢复原始拓扑。最终只余 1280×800 原屏，自有设备禁用。归档 SHA-256 为 `01240fb408af56b6f2967893f76cee97a08a5c8df3758ee4edde87e4033ca006`。

首轮 `attempt58` 在结束客户端后第 23 秒便要求恢复，断言未通过且停止了后续服务崩溃用例。该观察窗口未覆盖外层会话退出后的完整重连等待；原始结果保留。之后 `attempt59-guest-result.json` 核对启动恢复入口，设备禁用且只余原屏，才执行上述延长观察窗口的复测。

`attempt61-guest-result.json` 的 SDK 探针通过 2560×1440 144 Hz、3840×2160 60 Hz HiDPI、2560×1080 120 Hz 和 3840×1080 90 Hz 四组扩展模式。每组约 4 秒的采集中分别收到 19、15、20、21 张独立时间戳画面，尺寸均与请求一致；关闭后收到 15 张 1280×800 原屏画面。状态中的 HiDPI 与请求一致，SDK 主动断开及引擎销毁均返回 0。`attempt61-guest-evidence.zip` 的原生枚举最终仅余原屏，自有设备问题码为 22（已禁用）；归档 SHA-256 为 `e6b60c4bf3e150ee2c5017830db94442e73d109bd7c5fc73094ba36a3248d9a5`。本组客户端请求 10 fps、20 Mbps，只证明高分辨率模式、HiDPI 状态和实际出图，不证明所列刷新模式的持续交付率，也不把状态回填当作系统 DPI 档位的独立测量。

### 无头自动建屏与 SDK 主动断开

原始来宾磁盘的独立启动副本安装 source70 新包，安装程序返回 0，主程序、服务和 SDK 动态库分别匹配 windows70 构建哈希。安装回执与归档位于 `target/verify040/windows-clean34/attempt76-guest-result.json` 和 `attempt76-guest-evidence.zip`，后者 SHA-256 为 `abe1a85521b849d662d40d51f973ae4ab8e0d16fdd23b56fd951b23913df1e55`。测试代理在该一次性来宾内按登录启动，自动登录计数和防空闲休眠设置仅属于测试环境。

移除 VGA 后，系统最初提供 640×480 的 BasicDisplay 备用桌面。`attempt77-guest-result.json` 中，跟随主控自动模式实际取得 11 张 1600×900 独立时间戳画面，断开后设备禁用且应用枚举为空；随后默认自动模式从无输出状态取得 4 张 1920×1080 画面。两组媒体窗口各约五秒，不作为持续帧率验收。第二组的断开、引擎销毁均返回 0，但五秒后虚拟设备仍启用，测试因此停止，未执行剩余权限用例。最终停止服务后设备恢复禁用。归档 `attempt77-guest-evidence.zip` 的 SHA-256 为 `fcee3027ec67eb0d4e0925cb997f45a516c499e0e381f94a96a33d411a1d5849`。

相同产品二进制在 `attempt79` 诊断中仅把引擎在断开后的寿命延长三秒，两组分别取得 6 张对应尺寸的画面，结束后设备均禁用；归档 SHA-256 为 `f0ab8a6d68adc83639f7e1135f9b1b60905ae0a145cdbf053e358e50081dce6b`。这是定位 SDK 异步结束任务与运行时销毁竞争的对照，不能替代原调用顺序验收。[SDK 生命周期契约](../architecture/2026-12-27-engine-sdk.md)使用有界结束条件，测试延迟不进入产品实现。

source80 修复后，Windows 主控核心与 SDK 的 27 项库测试通过，新增的一字节慢速通道回归验证终止消息和剪贴板注册寿命，Clippy 无警告；命令及结果见 `windows80-client-sdk-checks.json`。修复后的完整安装包、无延迟断开及备用桌面权限路径另外取证。

`attempt82-guest-result.json` 记录 source80 安装程序返回 0，安装后的主程序、服务和 SDK 分别匹配 `windows80-artifacts.json`；归档 `attempt82-guest-evidence.zip` 的 SHA-256 为 `905650d2e79c6dd9ecc16a0af13db4fec1004fe53ca7259d0321fcc4f246641c`。不带 VGA 的独立副本在 `attempt85-guest-result.json` 中通过只读、显式关闭及三轮自动规格切换，共八项；各组先实际解码，再主动断开并立即销毁引擎，五秒后均无虚拟输出且设备禁用。未轮询连接用例在设备启用后约 0.16 秒就取消，此时输出仍为前一组的 1920×1080，而请求是 1600×900，不能把设备启用解释为握手已经完成。该组的断开仅约 1.35 毫秒，五秒后设备仍启用，服务没有对应结束消息；完整脚本因此失败。停止服务后设备恢复禁用，失败归档 `attempt85-guest-evidence.zip` 的 SHA-256 为 `e6857213e1bec5db1c1d711d7383637342baacf6cfd35d57300880da872e0a34`。握手中取消和已完成但未接管的连接分别回归。

握手取消修复使用 `windows-clean34/source86-inputs.json` 固定 349 项输入，涉及共享主控、引擎、SDK、桌面调用点与 Android 调用点六个文件。`cancel86-red.log` 先记录直接丢弃握手时对端未收到 `SessionEnd` 的失败；修复后 Windows 与 macOS 的完整库回归各为 33 通过，Linux 的两项定向关闭回归通过。Windows Clippy 和三模块格式检查通过，初轮 Clippy 的两项局部建议及各次回执保留。安装级复测把已枚举到虚拟输出时的握手取消，与收到两次会话统计但尚未调用 `vnt_client_ready` 的完成状态分开，夹具为 `headless89.cs`；前者另以服务日志确认握手时序，这两组不能互相替代。

`attempt87-guest-result.json` 核对 source86 安装程序返回 0，已安装主程序、服务和 SDK 的哈希分别对应 `windows86-artifacts.json`。无 VGA 独立副本的 `attempt89-guest-result.json` 十项全部通过：只读和显式关闭先各取得 24、26 张 640×480 备用桌面画面；三轮跟随主控 1600×900 和默认 1920×1080 自动建屏分别取得 14/6、4/5、4/19 张独立时间戳画面。各媒体窗口约五秒，只证明对应规格可出图。随后未轮询连接在约 0.225 秒看到虚拟输出后取消，断开耗时约 59 毫秒，紧接着的引擎销毁约 0.7 毫秒；服务在 19:25:54.430 UTC 收到 `PEER_END session_id=0`，早于 19:25:54.807 UTC 的认证完成记录，证明取消进入远程握手清理。最后一组先取得两次会话统计，仍未调用 `vnt_client_ready`，断开与立即销毁也均返回 0。十组五秒后的原生枚举均无虚拟输出，自有设备问题码均为 22。原始结果和归档已回传并核对哈希，`attempt89-guest-evidence.zip` 的 SHA-256 为 `ded8b46c457b398970744ba8cfef335e1210a044b6bd488833828c3c4f36da0f`；包内结果与单独回执逐字节一致。

### Windows 双屏的休眠与拓扑变更

Windows 74 编译安装包和 SDK。Linux 101 上的 Windows 11 来宾使用两块独立的 VirtIO 显示适配器。系统保存的主屏为 1440×900，副屏为 1600×900。测试先把主屏临时改为 1024×768，副屏横坐标随之改为 1024，再从同一会话请求 1920×1080、60 Hz 虚拟屏。通过 SDK 解码帧的时间戳去重，并在关闭虚拟屏后读取原屏画面。原生查询比较目标 ID、适配器 LUID、尺寸及位置。最终检查设备问题码 22、服务停止和被控开关关闭。

第 403 轮独占屏从 S4 唤醒后，原屏已经恢复，新连接却收到上一次代理的“显示拓扑已变化，虚拟屏会话已关闭”。第 407 轮最后的布局也正确，第二次连接却在关屏前报告会话关闭。两例都要求在布局之外检查客户端结果。第 409 轮在休眠关机后额外等待 50 秒，旧连接心跳超时，新连接取得 67 张独立虚拟屏画面，关屏后取得 43 张 1024×768 画面。第 410 轮扩展屏重新连接后分别取得 9 张和 41 张。第 410 轮恢复脚本曾因上一次来宾的进程退出状态尚未收取而停止，核对进程退出后从原休眠磁盘恢复。

第 404、405 轮 Windows 电源事件的目标状态为 4，有效状态为 5，属于混合睡眠。从第 411 轮起，纯 S3 组在一次性来宾内关闭混合睡眠，核对目标状态和有效状态均为 4，并记录 QEMU 的挂起与唤醒。S4 组核对两项均为 5、启动类型为 2，以及原进程在同一磁盘上继续执行。第 414 轮第二次建屏时系统自动进入混合睡眠，唤醒后 SDK 报“虚拟屏无法采集”。第 415 轮调长来宾无人值守睡眠计时后完成扩展、关闭和再连接。这两轮的触发时机不同。[Windows 电源状态](https://learn.microsoft.com/en-us/windows-hardware/drivers/kernel/irp-mn-set-power)

第 416 轮 QEMU 8.2.2 拒绝在线移除 `virtio-gpu-pci`。后续在来宾内停用和启用副屏适配器，主屏始终在线。第 417 轮移除副屏后，服务向已消失的目标提交布局，返回错误 87。第 418 轮进入独占时报错误 5。第 419 轮接入副屏后桌面恢复为两块屏，服务仍记录停用自有设备失败（`0x8007000D`）。第 427、428 轮分别保持一块和两块原生输出，重新连接和关闭后均取得画面，服务日志中的两项恢复错误均未再出现。以上结果覆盖来宾显示设备的状态变化，实体接口插拔和面板亮度仍待实测。

第 423 轮独占屏从 S3 唤醒，Windows 在 07:43:19.809942 UTC 记录原布局和备用布局提交均返回错误 50，电源事件的唤醒时间为 07:43:19.8619793 UTC。两块原屏都在线，主屏却恢复为 1440×900，副屏横坐标也回到 1440，重连关闭后实际帧尺寸仍为 1440×900。第 429 轮同一旧包复测恢复了临时布局，说明故障与唤醒时序有关。原始失败、重试和来宾退出记录保存在 `dual74/qa212/hw224/audit408.zip` 和 `audit420.zip`。两轮来宾空闲检查完成后，由运行器在关机等待期满时结束 QEMU，基盘大小和修改时间一致。[租约与恢复规则](../architecture/2026-12-28-virtual-display.md#decision)

第 430 轮来宾首次启动时，Windows 图形组件限制了 S3。第 433 轮在申请睡眠前中止，立即停止服务后虚拟设备仍启用。被控开关保持关闭，重启服务后 0.813 秒观察到设备已停用。重启来宾后 `powercfg /a` 重新列出 S3。第 434 至 437 轮的扩展和三次独占均恢复 1024×768 主屏及副屏位置。第 440 至 443 轮两次停用、两次启用副屏适配器，退出独占后活动输出依次为 1、2、1、2，四次均能重新建屏和关屏。

第 444 轮在独占画面已解出 6 张时直接停止服务。1.033 秒后服务报告停止，随后 15 秒清理期结束仍有三块输出，虚拟设备问题码为 0。再次启动服务后 0.791 秒观察到设备已禁用，主屏却仍是系统保存的 1440×900。第 451、452 轮改为等待租约恢复后再关闭代理池。独占、扩展各在客户端进程存活且已经出帧时停服，用时分别为 1.053、1.051 秒，服务返回后的首次查询均为设备问题码 22、主屏 1024×768、副屏从横坐标 1024 开始。第 454 轮扩展屏从 S4 唤醒后恢复了原布局，再次建屏和关屏分别取得 4、43 张独立画面，但服务在 08:43:11.018281 UTC 记录恢复管道提前结束。此轮保留为回执失败。原始结果位于 `audit430.zip` 和 `audit450.zip`。[关停与代理回执](../architecture/2026-12-28-virtual-display.md#decision)

第 490 轮在独占屏出帧后强杀服务，自动重启虽停用了虚拟设备，主屏仍回到系统保存的 1440×900，未恢复临时 1024×768。失败保留在 `audit470.zip`。[跨进程恢复记录](../bug-fix/2027-01-01-windows-desktop-crash-snapshot.md)在启用前持久保存目标身份和临时布局，补上服务和代理同时退出的恢复路径。

同一份 Windows 74 构建成品在新来宾完成第 516 至 529 轮。四次独占或扩展强杀、两次正常停服、两次 S4、两次纯 S3、两次正常断开，以及副屏停用和重新启用共 14 项，由 `audit501.zip` 内的 `verify501.py` 逐项核验。停服分别用时 1.042、1.052 秒；强杀后以新进程自动重启分别为 10.647、30.726、30.736、30.692 秒。目标集合未变的组均恢复 1024×768 主屏及横坐标 1024 的副屏，重连取得 1920×1080 虚拟屏画面，关屏后取得 1024×768 原屏画面。拓扑变化组保留一块或两块当前输出，均完成后续建屏和关屏。全部结果中恢复记录已清除，虚拟设备问题码为 22，服务日志没有本轮恢复失败。

S4 电源事件的目标与有效状态均为 5，纯 S3 均为 4。第 502 轮读取缺失记录的脚本异常及第 520 轮恢复脚本路径摘要不匹配均保留；后者核对脚本后从原休眠磁盘继续。最终 `idle531.json` 确认服务停止、无服务或代理进程、临时双屏布局正确、无恢复记录。QEMU 与 TPM 均以 0 退出，运行器句柄消失，基盘大小和修改时间未变。`audit501.zip` 含 231 项证据，SHA-256 为 `0ad96b09aecaaafe91bdf00bb3ab0b69c3ee4748b05c5619c6ace3fb9e8e92f2`。本组覆盖来宾拓扑和解码画面；实体接口、面板亮度、遮黑和物理出光仍待验收。

### 安装与交付验证

第 501 轮整包为 170,739,092 字节，SHA-256 为 `03476ebb5f26f709a0659a834e43a0b3d0a76c81566652c9158b72b086e785e4`。相对第 470 轮只替换 Windows 安装包、Windows SDK、`display_off.rs`、`vdisplay.rs` 及根校验清单；其余成员和 Unix 执行位均保持一致。`delivery501-candidate.json` 核对 25 项成品，Windows 的 1,191 项输入对应 `source501.json`，Linux 成品继续对应 `source470.json`，两者源码差异仅为上述两个 Windows 文件。

`roundtrip501.json` 来自 Linux 100 对工作区回传 ZIP 的独立复核：`unzip` 解压后通过 1,133 条校验和、25 项交付文件、两份 Android 内部校验清单、25 个 Cargo 成员、WebAssembly 有效性及两套 Compose 配置。包内 Linux 信令程序为 `100755`，直接执行后通过注册、重启和设备码持久化。Windows 成品与 `audit501.zip` 的安装结果一致，强杀恢复及同包回归见上节。Mac 新包按用户要求暂缓测试，Android Release APK 的发行签名仍待提供。

安装回归可通过 `-BaselineInstaller` 指定预先取得的官方 0.2.1 安装包；省略时仍从同一官方发布地址下载，两条路径统一执行既定 SHA-256 校验。这样隔离来宾的外网下载故障不会改变被测安装内容或放宽干净状态检查。一次性 KVM 来宾已确认管理员权限、Secure Boot 和 TPM 均可用；首次回归因 GitHub 基线下载连接中断而在安装前退出，原始失败结果保留。无人值守启动命令使用 Python 原始字符串保存 Windows 路径，避免 `\v`、`\b` 变成控制字符。

[Windows 升级回归](../../../../scripts/test-windows-upgrade.ps1)在没有既有驱动的托管机或明确标记为 `disposable-vm` 的一次性 Windows 虚拟机中执行。一次性虚拟机须同时通过系统虚拟化状态和机型检查，并使用新建专用磁盘；安装目录、服务、注册表和已有显示驱动的干净状态检查保持一致。先验证当前版本的干净安装和卸载，再从 0.2.1 验证运行中升级、停机重装和最终卸载。首次安装生成的配置、设备标识和被控开关先备份，再逐文件移除，避免它们改变旧版本基线。各次安装单独记录 Inno 日志。服务允许驱动单独安装失败后保留主控能力，仅核对服务进程会遗漏此类失败。运行中升级及停机重装均检查驱动文件、目录签名、系统 INF 绑定、设备唯一性和禁用状态。静默卸载后核对服务、设备、驱动包和显示配置清理。本地用实际签名文件及驱动库 INF 验证检查逻辑，覆盖模拟自有设备及五个异常分支。包含驱动发布者交互确认的完整安装生命周期已通过下述 KVM 来宾复测。

Windows 11 Enterprise LTSC 26100 的一次性 KVM 来宾启用 Secure Boot 和 TPM 2.0。`windows-clean34/lifecycle37-evidence.zip` 及 `audit37.json` 记录完整回归：0.4.0 干净安装与卸载、0.2.1 自动启动的运行中服务升级至 0.4.0、停止服务并改为手动后的同版本重装、最终卸载。四次安装日志均记录成功且无需重启；两次状态迁移均保留配置、设备标识、被控开关和 16 个暂存二进制，三次通过目录签名、INF 绑定、自有设备唯一性及禁用状态断言，两次卸载通过服务、设备、驱动包和生成配置清理检查。原始结果、归档和交互记录回传后逐项核对 SHA-256。

首次驱动绑定弹出发布者为 SignPath Foundation 的 Windows 确认框；本次完整回归在两处确认该驱动，均取消“始终信任”，没有通过预置发布者信任来跳过确认。先前未及时确认导致安装超过 120 秒的失败保留于归档的 `result36.json` 和 `transcript36.log`，网络下载失败另保留于 `attempt36-network-evidence.zip`。本组证明带显式驱动确认的安装生命周期，不证明全程无人值守静默安装，也不替代实体屏恢复。

Windows 11 26100 上的静默安装使用 Linux 101 的一次性 KVM 磁盘，启用 Secure Boot 和 TPM 2.0。基盘已信任签名有效的 SignPath Foundation 发布者。每轮先卸载基盘中的测试版并移走测试状态，核对服务、安装目录、注册表、系统 INF 和自有设备均已清空。安装和卸载使用 `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`，安装器另加 `/SP-`。首次需要用户批准发布者的情形仍按上面的交互流程验收。

第 384 轮使用交付包中 SHA-256 为 `1295e488919dfc343668e4311fa049dcf72009b80e8b64db4ee0f49fd2756ed0` 的安装程序。首次安装用时 7.12 秒，19 个文件的哈希全部匹配。卸载后重装，SetupAPI 报告驱动绑定成功，系统却在停用自有实例时返回 `0x8007000D`。服务处于停止状态，设备仍为问题码 0，`VddError` 记录了停用失败。安装器退出码为 0，升级回归在首次驱动检查处失败。随后原地重装一次，再卸载重装四次，第 4 次操作复现相同错误。`dual74/qa212/hw224/before384.zip` 保留两次失败、设备状态、系统安装日志和清理回执。来宾未在关机等待期内退出，运行器最后通过 SIGTERM 结束 QEMU，基盘大小和修改时间一致。

第 385 轮在 Windows 74 复核 1,191 项构建输入，重新生成安装包和 SDK。`rustfmt` 和被控端 Clippy 通过，`vnt-host` 串行库测试通过 203 项，失败 0 项，忽略 9 项。0.3.0 的原始 C++ 示例先后加载旧版和新版 DLL，分别读出 0.3.0 和 0.4.0，ABI 均为 1。安装包 SHA-256 为 `0bd753d872183329565d74abb6bc6c3927fb256eb584117f71c5aac2c914275e`。

新建的 Windows 11 来宾按原脚本完成 0.4.0 首次安装与卸载、0.2.1 运行中升级、停止并切换手动启动后的同版重装和最终卸载。两次迁移均核对配置、设备标识、共享开关和 16 个二进制文件。随后连续装卸 12 次，每次比对三个驱动文件和 16 个二进制文件，共 228 次哈希比对。每次安装均只有一个自有实例，问题码 22、绑定的 INF 和设置路径符合预期，服务处于手动停止状态。12 次卸载均清除设备、驱动包、服务和对应注册项。合计 16 份安装日志均报告成功且无需重启。

第 11 次连续安装在 03:12:02.606 至 03:12:11.416 之间写入 Inno 日志。服务于 03:12:11.106 UTC 记录首次停用返回 `0x8007000D`，随后[重新枚举同一自有实例](../architecture/2026-12-28-virtual-display.md#decision)。本次安装进程耗时 9,048 ms，最终 `VddError` 为空，`ROOT\VNTREMOTEVDD\0000` 绑定 `oem0.inf` 且已禁用。其余 11 次安装耗时 2,909 至 4,344 ms。来宾关闭前仅余原显示适配器，QEMU、TPM 和运行器退出，基盘大小和修改时间一致。

Linux 100 从回传的完整 ZIP 解压，复核 1,133 条校验和、25 项交付文件、两套 Compose 配置、WebAssembly 模块与两组 Android 校验清单。信令程序的权限为 `0755`，启动和重启后的设备码一致。完整包 SHA-256 为 `1c6093e6492f3d1a7bf75b3fadd7dca7ffe329c150d35f08ae08d2c20cb64839`。`dual74/qa212/hw224/audit385.zip` 收录前后两轮原始记录、构建和测试日志、回传校验结果及复算脚本。

三端构建按 `dual74/rev13.json` 核对 346 项输入。Windows 的 `dual74/win13.log`、`dual74/sdk13.log` 和 `dual74/inno13.log` 记录编译与打包。安装包包含 MttVDD 的 INF、DLL 和签名有效的 CAT。解包后比较 SDK 头文件、示例源码和 DLL，C++ 示例返回 0.4.0，DLL 返回 ABI 1。Ubuntu 24.04 解包后比较程序与构建输出，重编 C++ 示例并通过 `sdk-x11`，见 `dual74/linux13.log`。Mac 上 `package13.log` 记录应用临时签名检查和 DMG 校验，解包后的 arm64 示例返回 0.4.0。三端 SDK 均导出虚拟屏、键盘映射、查询及事件接口。回传的 DEB、DMG 和对应 SDK 的 SHA-256 与构建端一致。

Web 主控生产构建通过。Edge 在 390×844 触屏视口下使用模拟控制通道，验证了 Windows 的 2560×1440 虚拟屏回填、HiDPI 开关请求、Linux 的 HiDPI 请求、右修饰键与 Esc 录制、中英文混输及旧屏幕代次过滤。见 `dual74/web13b.log`、`dual74/edge-dpi13.log` 和 `dual74/edge-ime13.log`。真实浏览器媒体链路另测。H.264 会话在同一 PeerConnection 上重启 ICE 后继续解码，断开信令重连后新连接解码 57 帧、呈现 56 帧，再从 1280×720 切到 320×240 并返回。见 `dual74/ice11.log` 和 `dual74/lifetime11.log`。

Android 的 `dual74/android14.log` 记录双架构构建。23 项单测通过，Debug 和 Release 的 Lint 均报告零问题。两个架构的 Debug 和未签名 Release 包均为 0.4.0、版本码 5，核对 JNI 导出、MediaCodec 链接、ELF 和 APK 的 16 KB 对齐。Debug 签名与前一批一致，正式签名待发行环境执行。

RTX 发送修复后的三端 Release 构建使用 `dual74/rtx29/source-inputs.json` 的 348 项输入，构建后再次核对源码哈希。Windows 的 `windows-release30-build.log`、`windows30-inno.log`、`windows30-sdk.log`，Linux 的 `linux-release-build.log`、`linux30-package.log` 及 Mac 的 `macos30-package.log` 均记录成功退出。Mac 另通过全部 11 项 WebRTC 测试。该轮六份桌面安装包和 SDK 的文件大小、SHA-256 及验证范围记录于 `dual74/rtx29/artifacts30.json`；Web 生产构建仍为逐项核验的四个文件。Android 直接依赖主控核心，不依赖该轮修改的被控 WebRTC 发送模块，该轮沿用上列 Android 构建证据。

握手取消修复后的安装回归使用 `windows-clean34/source86-inputs.json` 的 349 项输入。`windows86-artifacts.json`、`macos86-artifacts.json`、`linux86-artifacts.json` 记录安装包与 SDK；本机 `delivery90-verified.json` 再次逐项核对六份交付文件的大小和 SHA-256，源码无漂移。Windows 安装及无 VGA 断开清理由上述 `attempt87`、`attempt89` 取证。Mac 的应用签名和 DMG 校验通过，解包 SDK 的 arm64、ABI 1、导出、头文件、C++ 示例、签名与重新编译结果记录于 `macos86-sdk-check.json`、`macos86-sdk-cpp.log`；Linux 的 `linux86-verify.log` 和退出码 0 覆盖 DEB、ABI 1、重编 C++ 示例及 `sdk-x11`。Android 使用同一份核心输入与固定的 67 项应用输入重建两个 ABI 的 Debug 和 Release，`android86-artifacts.json` 记录成功退出及两组输入哈希不变。四份 APK 都通过 JNI、MediaCodec 链接、ELF 和 APK 16 KB 对齐、版本 0.4.0 与版本码 5 检查；两份 Debug 签名有效，Release 仍未配置正式签名。此前下载和 Gradle 回环通信失败的两轮日志保留，使用已安装的 Gradle 与既有 JDK 通信目录设置后完成构建。

新 x86_64 Debug APK 在 16 KB 页模拟器 `emulator-5580` 覆盖安装，`android90-test-result.json` 和 `android90-instrumentation.log` 记录 47 项全部通过，未省略依赖合成服务的视频与键盘用例。覆盖取消不可达连接、三类旧连接配置、视频解码、旋转和 Surface 重建、前后台恢复、十次连续重连、会话事件、映射编辑、手势、键盘、只读动作和工作区。连续重连后的原生堆为 46,923,264 → 87,208,768 字节，线程为 40 → 41，分别低于 64 MiB 和 8 个线程的增量上限。合成服务使用同一源码重新构建的 `android_fixture`，SHA-256 为 `b0a6d06da8471b75d1e50e4b937546f4752301e119160cba48bb20784fadc698`。随后以同一程序的 `--audio` 模式执行 `RemoteAudioInstrumentedTest`，`android91-audio-result.json` 和 `android91-audio-instrumentation.log` 记录额外 1 项通过，三类配置均检查非静音 PCM 及 AudioTrack 播放进度。两轮测试服务均已退出。该批运行结果覆盖 x86_64 模拟器，arm64 新包的真机运行另需在线设备。

`mac93-sdk-compat-result.json` 使用当前 Windows SDK ZIP 解包后的公开 C++ 示例连接 Mac 上已运行的 0.3.0 原生被控。四组均为只读，关闭剪贴板和音频，协商 QUIC。H.264 的默认 NV12 与 BGRA 分别交付 13、14 张 1280×720 画面，HEVC 分别交付 25、29 张；四组首帧都逐平面对照紧密副本，结束时持有数均为零，实际解码器为 D3D11VA。各组取帧窗口五秒，只覆盖真实桌面采集、格式读取和旧版互通，不作为持续帧率或 0.4.0 Mac 被控已经验收的证据。Mac 原生宿主与 SSH Python 的权限归属不同，不能用后者的录屏、辅助功能返回值推断前者。

Windows 构建运行器直接将 Cargo 的标准输出和标准错误写入文件，并以进程退出码判定成败。Windows PowerShell 5.1 的重定向与 `ErrorActionPreference=Stop` 会把 Cargo 写入标准错误的 PDB 同名警告变成脚本终止；修正运行器后相同构建成功。PDB 同名警告仍保留，不能声称该命名冲突已经消除。安装暂存目录的主程序和服务与本次编译输出逐字节相同，Virtual Display Driver 的 CAT 签名有效。当前 Ubuntu 中的 `innoextract` 不识别该安装程序的 loader，安装包解包核验未完成；该工具错误不作为安装包损坏的证据。

Windows SDK 解包后核对 DLL、头文件和 C++ 示例；示例返回 0.4.0，动态库返回 ABI 1，并导出虚拟屏、键盘映射、查询和事件接口。Mac SDK 同样解包核对头文件和示例，执行版本与 ABI 检查，并验证 arm64 与临时签名；应用签名和 DMG 校验通过，回传哈希与构建端一致。Linux DEB 解包后的程序及 SDK 库与构建输出一致；以解包 SDK 的公开 CMake 入口重新构建 C++ 示例，`sdk-x11` 通过真实 Xvfb 采集、输入注入、窗口绘制和帧租约生命周期检查，见 `linux30-verify.log`。这些检查不替代 Windows 干净安装与驱动生命周期验收。

### 共享移动核心接入后的交付核对

`windows-clean34/delivery182-verified.json` 记录 Windows x64 EXE、macOS arm64 DMG、Linux x86_64 DEB 和对应三个 SDK 的大小与 SHA-256。`source181-inputs.json` 使用换行归一化后的摘要核对 1,158 项构建输入。六个交付包、Web 生产目录的四个文件、Windows 信令程序及六个部署文件按原始字节核对。Windows 驱动目录的 `MttVDD.cat` 签名有效。三端 SDK 均返回 ABI 1 并检查 C++ 示例。Mac 的架构、导出与签名见 `macos181-sdk-check.json`，Linux 的 DEB 解包比对、示例重编和 X11 集成测试见 `linux181-artifacts.json` 和 `linux181-sdk-verify.log`。

`windows182-suite.json` 记录 Windows 上的键位映射、信令、WebRTC、客户端、SDK 及引擎测试，共 48 项通过。Linux 平台 9 项通过，被控核心 107 项通过、6 项跳过。跳过项保留在 `linux181-build.log`，安装和实体显示器的运行结果按各自使用的构建记录。

复核 `source181-inputs.json` 时，后续变更集中在 Android 解码、共享移动会话、浏览器测试时钟和 Linux 合成桌面剪贴板。后两项只影响测试路径。三份 SDK 内的公开头文件和 C++ 示例逐字节匹配工作区。六份桌面交付物、Web 的四项产物、Windows 信令及六份部署文件均与 `delivery182-verified.json` 一致。移动端以[共享移动核心的交付回执](../architecture/2026-12-30-shared-mobile.md)为准。四份 APK、模拟器和 iPhoneOS 应用各自的 13 个移动界面资源摘要相同。

Android Chrome 133 模拟器的 `dual74/mobile11.log`、`mac-android-avc3.log` 和 `linux-android-avc.log` 分别覆盖 Windows、macOS 和 Linux 合成被控。三次均通过 P2P 收到 H.264，核对主屏 1080×608、区域 320×240、再返回主屏时的解码计数递增，双指缩放到约 2.086 倍后复位到 1 倍。Legion Y70 上的 55 项回归走原生移动主控。

驱动占用检查合入后的 Windows 构建在 `windows-clean34/source207-inputs.json` 中核对 1,158 项输入。`windows207-artifacts.json` 记录新版 EXE 安装包与 SDK，主程序和服务逐字节匹配安装暂存文件。`delivery207-verified.json` 复核六份桌面包和 SDK、四个 Web 文件、Windows 信令程序、六个部署文件、四份 Android APK 与两份摘要文件。三个 SDK 的头文件及 C++ 示例均匹配工作区。Windows 动态库报告 0.4.0、ABI 1，导出虚拟屏、键盘映射、查询和事件接口。Android Release 仍为未签名包。

`cargo test --locked -p vnt-host --lib windows::virtual_monitor -- --test-threads=1` 通过 9 项。首次全量运行与 Release 构建并行，`quic_streams_all_screens_and_audio_16_bit` 在等待双屏出帧时超时，其余 202 项通过、9 项忽略。原超时条件下单项重跑 8.60 秒通过。随后完整的 `cargo test --locked -p vnt-host --lib -- --test-threads=1` 用时 199.94 秒，通过 203 项、忽略 9 项。`windows207-{driver,retry,suite}.log` 保存各次复测。被控端 Clippy 和工作区格式检查通过。

### 0.4.0 交付复核与 macOS SDK 更新

第 356 至 358 轮在 Linux 100、Mac 46、Windows 74 上验证 0.3.0 旧调用者加载第 344 轮交付库。三端示例换库后都返回 0.4.0。Linux 另以完全相同的旧版测试程序先后加载两份库，前后均通过 X11 视频、输入、并发会话、帧租约和重连。三端头文件逐字节一致。[ABI 1 的复核范围](../architecture/2026-12-27-engine-sdk.md#testing)

第 383 轮交付留档共 170,715,273 字节，SHA-256 为 `5c184486e41c6a4cdc226aca41b115ebcb75cc94a7d8793c50d2fd54690c52a0`。第 383 轮修复[独立信令程序的执行位](../architecture/2026-12-28-web-signaling.md)。相对第 371 轮，仅 `deploy/README.md` 和根目录 `SHA256SUMS` 的内容变化，只有 `vnt-signal` 的权限从 0644 变为 0755。Linux 100 用 `unzip` 从工作区回传包解压，直接启动信令，两次 WebSocket 登记均正常关闭，重启后设备码一致且 SQLite 内只有一条设备记录。核对 1,133 条校验和、25 项交付文件、25 个 Cargo 成员、两份 APK 清单、Wasm 和两套 Compose 配置。见 `dual74/qa212/hw224/delivery383.json` 和 `roundtrip383.json`。Android Release APK 仍待发行签名。

第 371 轮的包为 171,381,554 字节，SHA-256 为 `ea299cca92a189650da8a528d331f7f68036fd47fca590dd8fa44e44d5ebf33d`。该轮更新网页选屏逻辑、入口 HTML、编译后的 JavaScript 和根目录校验和。与第 344 轮逐项比对三个安装包、三个 SDK、Android 安装包和两个信令程序，摘要全部相同。旧验证脚本解压后补过执行权限，首次独立启动失败见 `android379/mode644/move379.log`。

第 344 轮整包 SHA-256 为 `47b6467bf017ab326c418968e0794b6aa17d39cc9ec2e7fef830f06c3834d253`。`delivery344.json` 和 `roundtrip344.json` 记录三端重建和从工作区回传到 Linux 100 的复核。相对第 331 轮整包，差异为 `crates/vnt-webrtc/src/peer.rs`、三个桌面安装包、三个 SDK 和根目录校验和。

Windows 74 检查 1,191 项输入，主程序、服务和 x264 工作进程与安装载荷一致，VDD 目录包含签名目录文件。Linux 100 核对 amd64 DEB 和动态依赖，SDK 的 `sdk-x11` 通过，用时 3.73 秒。`dpkg-shlibdeps` 仍提示 diversions 和包目录，另以 `ldd` 核对解包文件。Mac 46 核对 271 项公共输入、DMG 校验和、arm64 应用、只读挂载和卸载，SDK 提供 27 个导出。三端示例均返回 0.4.0，调用 `vnt_abi_version` 均返回 1，并检查虚拟屏、键盘映射、画面提交、查询和事件轮询五项导出。安装生命周期、显示授权和实体设备仍按各自的操作记录验收。

Windows 构建时 Cargo 提示 SDK 与桌面程序的调试符号文件同名，CMake 提示多配置生成器忽略 `CMAKE_BUILD_TYPE`。另行核对了安装载荷与 SDK 库的摘要、Release 示例版本和实际 ABI。Windows SDK 压缩包中没有 PDB。Linux 100 运行当前被控测试二进制，默认 107 项通过、6 项按环境或显式开关跳过。单独运行合成视频的关键帧刷新基准，正常段和每 100 ms 请求关键帧的测量段均为 30 fps。见 `feedback339/host355.json` 和 `refresh355.json`。

第 331 轮整包共 171,207,536 字节，SHA-256 为 `11ceda72567923017f02ac35303e7c4c037165d80450be18502bd7c79ef0ccec`。`dual74/qa212/hw224/delivery331.json` 核对 25 项交付文件。与第 320 轮逐项比对，差异共 10 项，包含三个桌面安装包、三个 SDK、`vnt-webrtc` 的发包、协商、重传测试三份源码和根目录校验和。两份 Android Release APK 待发行签名。

Windows 74 核对 1,191 项输入，安装载荷中的桌面程序、服务和 x264 工作进程与构建输出一致，驱动目录含一份签名目录文件。Mac 46 核对 271 项公共输入，验证 DMG、arm64 应用、只读挂载及卸载，SDK 含 27 个导出。Linux 100 解开 amd64 DEB 核对桌面程序、动态依赖和版本，从 SDK 重新编译 C++ 示例，`sdk-x11` 用时 3.66 秒。`dpkg-shlibdeps` 提示包目录与 diversions 可能影响分析，解包后通过 `ldd` 复核程序、动态库与示例的依赖。三端示例均返回 0.4.0，`vnt_abi_version` 均返回 1，并核对虚拟屏、键盘映射、画面提交、查询和事件轮询五项导出。

`roundtrip331.json` 记录工作区回传到 Linux 100 的交付包。验证 1,133 条校验和、25 项交付文件、25 个 Cargo 成员、两份 Android 校验清单和 WebAssembly 模块。两种 Compose 配置都解析出 web、signal、turn 服务。Linux 信令通过注册、关闭、重启和 SQLite 持久化，Windows 二进制与此前完成重启验证的文件摘要一致。

第 320 轮整包共 171,190,914 字节，SHA-256 为 `8ab1eca1ce3e530a47c6cf5af3a335eebff773298b71256299eb6ed4fad8a689`。`dual74/qa212/hw224/delivery320.json` 核对 25 项交付文件。`roundtrip320.json` 对应从工作区回传到 Linux 100 的 ZIP。解包后校验 1,133 条 SHA-256、两份 APK 清单、WebAssembly 模块和 25 个 Cargo 成员。两种 Compose 配置均解析出 web、signal、turn 三项服务，构建目标分别为 `web`、`signal` 和 `bundle-web`、`bundle-signal`。包内 Linux 信令程序通过 WebSocket 注册、关闭、重启与 SQLite 复核。两份 Release APK 待发行签名。

第 320 轮同步网页反馈和 Rust 被控端，重建三端安装包与三个 SDK。Windows 74 核对 1,191 项输入，运行 Inno Setup 打包，核对 0.4.0 主程序、服务、x264 工作进程、驱动目录中的签名目录文件和 SDK 动态库。Mac 46 核对 271 项公共输入，通过 DMG 校验和只读挂载，验证 arm64、应用版本、临时签名及 SDK 的 27 个导出。Linux 100 解开 DEB 核对 amd64、版本、主程序和动态依赖，解开 SDK 重编示例并通过 `sdk-x11`，用时 3.71 秒。三端示例均返回 0.4.0，调用 `vnt_abi_version` 均返回 1。`feedback314/win324-abi.json` 另记录从 Windows SDK 解包加载的 DLL 摘要和虚拟屏、键盘映射、画面提交、查询、事件轮询五项导出。Windows 安装生命周期和 macOS 实体屏授权的范围见各自的测试窗口。

`delivery305.json` 和 `roundtrip305.json` 记录通道修正后的整包，共 171,366,791 字节，SHA-256 为 `4a1c4cc828f8ca275a16fc912895a6b8c9ec27cfd06cf7e747cfc64318a02248`。第 320 轮逐项比对这份归档，变化集中在六个桌面成品、`crates/vnt-webrtc/src/peer.rs`、`web/src/connection.ts`、生产 HTML 和 JS，以及根目录摘要。

`delivery292.json` 和 `roundtrip292.json` 记录通道修复前的整包，共 171,366,641 字节，SHA-256 为 `595dca7adf1083fa935c65d928dd57bb66805c312d99ff19342ab92869add309`。第 305 轮逐项对比该包，差异为 `web/src/connection.ts`、生产 HTML、生产 JS 内容和文件名，以及根目录的 SHA256SUMS。Linux 100 通过类型检查和生产构建。首次完整源码构建把 Cargo 产物写到了脚本查找范围以外，恢复默认目录后通过。交付沿用已验证的键盘模块，另从源码重建的 Wasm 摘要不同，两份模块各通过 21 组映射与 6 组补充用例。

`delivery288.json` 和 `roundtrip288.json` 记录更早的回传，整包 SHA-256 为 `e98dc72c159181344d56920632c77a2495d90976a523254c53b9307d514bc908`。第 292 轮新增 `deploy/compose.bundle.yaml`，更新同目录的 Dockerfile、Dockerfile.dockerignore、README.md 以及根目录的 SHA256SUMS。四个 APK 的验收沿用第 288 轮的 `apk288.json` 和模拟器记录。

`delivery273.json` 和 `roundtrip273.json` 保存 Android 窗口修正前的回传记录。两版解包后逐文件比对，变化集中在四个 APK、两份 Android 摘要和根目录摘要。新 Debug APK 中的两个原生库仍以未压缩形式存放。旧的两包在 ZIP 条目之间分别有约 12.9 MB 和 14.2 MB 间隔，新包最大间隔均小于 9 KiB。整包由 198,524,278 字节减至 171,365,909 字节。

独占租约修正后的 arm64 DMG 摘要为 `885ad5342cf3230fee447f40e6fe0e570cba57ad169fe9a3319390b58e2fb6a1`，SDK 摘要为 `cca8661f9e99e41fc69f73a57187365e6e099030a9ec0ba3c6f999c0569428c2`。`display272.zip` 中的 `mac273.json` 记录 DMG 校验和只读挂载后的主程序、签名、版本与 SDK 检查。挂载主程序 SHA-256 为 `d92ebe80b5b5ebfb4aebb2dda7fe348396ffcb0169841b19387f81d8945dccd4`。Mac 的显示回归通过 7 项，另 1 项限 Windows 交互桌面。Linux 的授权和显示变更两组共通过 7 项。

此前 `delivery267.json` 记录无头识别修正后的构建。DMG 摘要为 `9536ffbbdbca03b7bf95020d6d04aa6736abb9f950a2c14d84cb69007055e35c`，SDK 摘要为 `7f4853a4e329d04c713166eacb074639248048b1a18630e1d6d740b95296ebb6`。经 `hdiutil verify` 和只读挂载，应用的临时签名、arm64 架构、0.4.0 版本和主程序内容均通过检查。SDK 中的 C++ 示例和动态库验证架构、签名和 ABI。Linux 100 用该轮源码重建 SDK，授权保护和显示切换、重连期限共 7 项通过。开发头文件首次缺少 xcb.h，补齐包含路径后，重建库和交付库分别通过 `sdk-x11`。Mac 的同一授权保护用例通过。

`dual74/qa212/hw224/` 中的 `delivery.json` 记录基线 23 项，覆盖三份安装包、三份 SDK、Windows 信令程序、六项部署文件、四个 Web 生产文件、四个 APK 和两份校验清单。Linux 100 从工作区传入的原始文件复核全部摘要和 15 个 Web 输入。`source230.json` 的 1,191 项基线输入全部匹配。`mobile232-inputs.json` 的 1,214 项中仅 `MobileUiTests.swift` 有后续变动，当前文件与 `mac243-evidence.zip` 内的 `MobileUiTests241.swift` 逐字节相同。iPhone 和 iPad 模拟器均用该版本各通过 3 项。[移动端验证](../architecture/2026-12-30-shared-mobile.md)

`delivery259.json` 记录 Metal 修正后的 23 项交付文件及源文件差异。更新的 macOS SDK 压缩包 SHA-256 为 `cc95788e0abe9b6768be84bc0790df554566d13cf2ac6c1007e3fe4c515959dd`，其中 16 个文件里变更的是动态库和重编的示例程序。Mac 上逐项核对 arm64 架构、签名和 ABI 1，示例返回 0.4.0，导出包含虚拟屏、键盘映射、绘制、查询和事件接口。`vnt-sdk` 自身的 Rust 单测数为 0，窗口行为以解包后的 C ABI 测试为准。

### 自建服务容器验证

Linux 100 以 Docker 29.5.0、Compose 5.0.1、Buildx 0.30.1 验证回传的部署源码。`audit290.zip` 中的 `container275/` 保存各阶段记录。第一次运行器在子进程结束后才收集日志，中止时无法确定所在步骤。开启实时输出重跑后，信令镜像用原 Dockerfile 编译通过。Web 的 Rust 依赖下载出现 HTTP/2 流重置，运行器在 1,450 秒停止在线构建。前两次缓存尝试缺少 `wasm-bindgen-cli` 自身的索引或包。补齐并核对锁定依赖、0.2.129 工具包及同一 Rust 1.101.0 提交的 wasm32 标准库后，`offline280.log` 记录 Wasm 编译、类型检查和 Vite 构建通过。

三轮均使用独立内部网络、临时域名和测试证书，容器端口只在内部可达。测试覆盖层指定 coturn 的桥接地址和 Caddy 的内部地址。`smoke278.json`、`smoke281.json` 使用交付的 `web/dist`，四个 HTTPS 响应逐字节匹配。`smoke280.json` 使用缓存重建的 Web 镜像。三轮均验证证书、三个响应头、WSS 注册与挑战转交、授权、SDP 消息转交、关闭码 1000 及同一设备重连。分别用信令分配的临时凭据建立 TURN UDP、TCP、TLS 连接，检查中继端口范围，每种连接收发 8 组不同长度的数据，逐包核对来源及内容，累计 72 次往返。此次通过 Pion TURN 计量中继数据，浏览器媒体和跨公网按各自的实测窗口记录。

三轮信令重启耗时依次为 290、290、291 ms。每次重启前后设备、已兑换邀请表均各 1 行，原设备码恢复，已用邀请被拒绝。后两轮 Docker 退出事件记录信令为 143、Web 与 coturn 为 0。Caddy 启动时提示 UDP 接收缓冲区从 208 KiB 增至 416 KiB，低于请求的 7 MiB。三轮退出后，项目容器、网络和卷均已回收。

两套页面的 CSS 相同，HTML 和脚本归一化资源文件名后相同。Wasm 分别为 138,150 和 137,958 字节。`assets281/keyboard282.json` 记录逐个模块调用的结果，各执行 21 组键位序列与 6 个非法输入检查，事件输出逐项一致。[键位预设与组合规则](../feature/2026-12-28-keymap.md)

Docker 28.5.1、Compose 2.40.3 和 Buildx 在 WSL Debian 的独立守护进程中从源码构建 Web、信令镜像，`deploy16-build.log` 和 `deploy16-build.exit` 记录成功退出。coturn 使用部署指定的 4.6.3 镜像。测试使用独立数据卷、临时密钥和证书；构建采用 host 网络，运行保留 Compose 的服务网络，另将信令端口映射到本机回环地址供合成被控连接。

独立工具环境最初缺少 iptables，Docker 内置 DNS 因此没有启动。补齐独立工具目录并重建测试容器后，Caddy 通过服务名连接信令。HTTPS 返回 200，响应包含 no-referrer、nosniff 和 DENY，显式信任临时证书的 curl 与 OpenSSL 校验通过。此处没有验证公开证书签发或公网端口映射。

Edge 通过 HTTPS/WSS 完成设备登记、挑战和证明转交、授权、SDP 转交及短期 TURN 凭据获取。信令作为容器 PID 1 时，停止日志记录等待 10 秒后以 137 强杀；启用 Compose init 后完整重启耗时 1,106 ms。重启后同一身份得到原设备码，已兑换邀请仍被拒绝。见 `dual74/deploy16-smoke.json`。

测试域名只在浏览器启动参数中映射地址，初次 UDP ICE 获取返回 701。保留此结果于 `deploy16-smoke-domain.json`。媒体测试将收到的 ICE URL 中测试域名映射到同一实际网卡地址，授权凭据保持不变；UDP、TCP、TLS 均取得 relay 候选。以下为使用信令容器和真实浏览器的 H.264 短连接采样，尺寸均为 1280×720，计数为累计帧数，不能作为稳态性能结论。

| 路径     | 解码帧 | 呈现帧 | 音频包 | 原始结果                  |
| -------- | -----: | -----: | -----: | ------------------------- |
| P2P      |     59 |     59 |    311 | `deploy16-media-p2p.json` |
| TURN UDP |     60 |     59 |    303 | `deploy16-media-udp.json` |
| TURN TCP |     67 |     54 |    907 | `deploy16-media-tcp.json` |
| TURN TLS |     56 |     46 |    880 | `deploy16-media-tls.json` |

coturn 原生客户端初次用回环地址连接、同时发布网卡转发地址，三种传输均出现 24 包全丢；返回码仍为 0。改用实际网卡地址后，UDP 和 TCP 各发收 24 包、零丢包，TLS 发 24、收 18。相应日志保留在 `dual74/deploy16-turn-*.log`。浏览器 TLS 的选中候选对报告 relayProtocol 为 tls，并实际收到视频与音频。短时解码成功不替代丢包恢复和持续交付验收。

### 交付包和源码两种部署入口

第 371 轮在 Linux 100 从新交付成品构建镜像，构建 0.92 秒，拉取 coturn 11.03 秒。HTTPS 返回的四个网页文件和容器内信令程序与包内摘要一致。WSS 注册、挑战、SDP 转发、邀请兑换和重启及重建后的重复兑换拒绝均通过。TURN 的 UDP、TCP、TLS 各完成 8 次回传。信令重启和重建分别用时 318、360 ms。注册记录和邀请记录各 1 条。回收后项目容器、网络、卷均为空，已移除临时证书和本轮测试镜像。见 `release371/smoke371.json`、`cleanup371.json`。

第 344 轮在 Linux 100 从交付成品构建镜像，用时 0.87 秒，拉取 coturn 用时 8.23 秒。`release344/smoke344.json` 核对四个 HTTPS 文件和信令二进制。以 UID 10001 运行的信令通过 WSS、邀请兑换与 SDP 转发。TURN UDP、TCP、TLS 各完成 8 次双向回传。重启和重建分别用时 302、376 ms，设备登记和已兑邀请各一条，重复兑换被拒绝。三次信令停止的退出码均为 143。Caddy 请求 7,168 KiB 的 UDP 接收缓冲区，系统提供 416 KiB。`cleanup344.json` 记录测试镜像、容器、网络、卷、临时证书和测试程序回收。

第 331 轮在 Linux 100 使用交付入口构建，镜像构建用时 0.92 秒，拉取 coturn 用时 9.23 秒。`release331/smoke331.json` 核对四个 HTTPS 文件和信令二进制。信令以 UID 10001 运行，WSS、邀请兑换、SDP 转发和 TURN UDP、TCP、TLS 各 8 次双向回传通过。重启和重建分别用时 301、381 ms，两次均保留一条设备登记和一条已兑邀请，拒绝重复兑换。三次信令停止的退出码均为 143。Caddy 请求 7,168 KiB 的 UDP 接收缓冲区，系统提供 416 KiB。`cleanup331.json` 记录测试镜像、容器、网络、卷、临时证书和测试程序回收。

第 320 轮在 Linux 100 重新构建交付入口，`release320/smoke320.json` 记录四个 HTTPS 文件及信令二进制与该轮整包逐字节一致。信令进程以 UID 10001 运行。WSS、邀请验证、SDP 转发和临时凭据下的 TURN UDP、TCP、TLS 各 8 次往返通过。重启用时 310 ms，重建用时 410 ms，设备登记和已兑邀请始终各一条，重复兑换被拒绝。信令停止时退出码 143。Caddy 收到的 UDP 缓冲区为 416 KiB。`cleanup320.json` 记录测试镜像、容器、卷、网络、临时证书和测试程序回收。

第 305 轮在 Linux 100 从更新后的成品构建，`release305/smoke305.json` 记录信令以 UID 10001 运行，信令和四个 HTTPS 文件与交付包逐字节一致。WSS 注册、邀请兑换和 SDP 转发通过，临时凭据下 TURN UDP、TCP、TLS 各回传 8 次。重启和重建分别耗时 288、387 ms，设备和已兑换邀请始终各 1 条，重复兑换被拒绝。信令停止时退出码 143。Caddy 请求 7,168 KiB UDP 接收缓冲区后实际取得 416 KiB。`cleanup305.json` 核对本轮容器、网络、卷、三个测试镜像和临时证书清理结果。

Linux 100 用交付包中的七份部署文件执行[部署说明](../../../../deploy/README.md)。`dual74/qa212/hw224/audit297.zip` 中的 `release292/make292.log` 记录 `compose.bundle.yaml` 选择的两个构建目标。已有 Debian、Caddy 基础镜像时，`build --no-cache` 用时 0.72 秒，单独拉取 coturn 4.6.3 用时 37.57 秒。`smoke292.json` 核对信令二进制 SHA-256 为 `ca14db92095770c87e168a6285709c87e77adb6fa755e9d93f1e4f5f20a142b4`，与包中可执行文件一致。Caddy 提供的首页、脚本、样式和 Wasm 响应也逐字节匹配。

旧部署文件在 Git 依赖拉取重试后构建成功，见 `deploy291/source291.log`。当前默认入口的 `release292/source295.log` 记录在线执行 `build --no-cache`，Rust 信令与 Wasm、wasm-bindgen、类型检查和 Vite 构建全部完成，用时 591.37 秒。BuildKit 显示基础镜像、工作目录和部分共享 COPY 步骤命中缓存。`smoke295.json` 记录第二套运行结果。对两个镜像从 `/srv` 提取的四份文件分别校验 HTTPS 摘要，CSS 相同，HTML 和脚本归一化资源文件名后相同。`assets297/keyboard297.json` 中两个 Wasm 的 21 组按键序列和 6 组非法输入结果逐项一致。

两套容器都在独立内部网络使用临时证书，信令 UID 为 10001。通过 HTTPS 校验证书和响应头，经 WSS 验证登记、挑战、证明、SDP 转交和正常关闭码 1000。各用临时凭据完成 UDP、TCP、TLS 各 8 次不同长度的中继数据往返。交付入口重启和强制重建信令分别用时 300、406 ms，源码入口分别为 284、360 ms。每次恢复原设备码，已兑换邀请再次使用均遭拒绝，SQLite 两张表各保留 1 行。每组信令退出码三次均为 143。两组 Caddy 均提示 UDP 接收缓冲区只达到 416 KiB，低于请求的 7 MiB。项目容器、卷、网络及本轮镜像的回收记录见 `cleanup297.json`。

### Android 共享界面的系统栏和输入法

Linux 100 两台独立 Android 16 x86_64 模拟器使用 720×1280、280 dpi、4 KiB 页和 SwiftShader。`mobile284/bounds285.json` 记录横屏三键导航栏占用 x=1196 至 1280，原生键盘的「关闭」范围为 x=1175 至 1273。`tap285.json` 确认点中心 (1224, 294) 后启动器获得前台。首次切出超过 30 秒，回前台后会话结束。第二次立即切回可以恢复画面。

`mobile287/bounds288.json` 中键盘、WebView 和原生视频共同避开左侧 128 像素开孔、顶部 42 像素系统栏和右侧导航栏。按钮移至 x=1091 至 1189。点击 (1140, 321) 后仍在会话 3，原始比例、适应窗口和全屏往返后继续交付。首次切换全屏遇到系统的全屏手势说明，确认后继续复测。断开后重新输入地址，新会话 7 第二次关键盘后帧数从 123 增至 438。两次主动断开均回到连接表单。`actions288.json` 保存视口内 4×4 合成像素采样及帧计数。解码器为模拟器的 `c2.goldfish.h264.decoder`。竖屏初次输入法可见标志为真但高度为零；重新启动并显示 LatinIME 后，`systemIme289.json` 记录输入法上界 y=680，地址框下界 383、连接按钮下界 509，收起后恢复原位置。

`apk288.json` 核对 4 份应用的实际包名、启动入口、版本码 5、每份 7 个 JNI 入口、MediaCodec 链接、12 项共享资源和 APK、ELF 的 16 KiB 对齐。Debug 沿用原测试证书，x86_64 由前一版覆盖安装后读回摘要一致。`full287/result.json` 中 54 项全部通过，十次重连的原生堆从 39,585,936 增至 59,375,872 字节，线程数保持 36。另有 23 项单测通过，Debug 与 Release Lint 均为零问题。两种 ABI 的 Release 副本用一次性证书验证签名和对齐，每包 535 项原内容一致，仅 x86_64 实际安装启动。临时签名材料及安装副本已清理，发行签名与 arm64 实机回归待验收。[共享核心与界面](../architecture/2026-12-30-shared-mobile.md)

### Android arm64 真机的交付内容复核与重连回归

Legion Y70（Android 16、API 36、arm64-v8a）使用独立包名 `com.rustvnt.remote.qa145`。`windows-clean34/android145-build-result.json` 核对测试包与当前交付 Debug APK：两种 ABI 的六份 DEX 和两份原生库分别逐字节相同，资源定义在归一化包名后完全一致，载荷差异仅为 Manifest 和资源包标识。用户原有应用的 APK 路径、版本与哈希在测试前后完全一致。

原始逐项输出记录 37 项界面、手势、工作区和映射模型测试全部通过；视频、键盘与生命周期组另有 9 项通过、1 项失败，未跳过测试。失败为现有十次连续重连用例的原生堆增长超过 64 MiB，不计作 arm64 资源回落验收通过。首轮只有格式化汇总的运行器失败另保留于 `android145-device-attempt1/`；逐项结果与实际内存失败见 `android145-instrumentation.log`、`android145-video-lifecycle.log` 和 `android145-device-result.json`。

真机日志主缓冲区仅 256 KiB，结束后读取已丢失首个失败组的原生堆测量行。`android146` 诊断在隔离测试 APK 中补充每次重连的分配量和含数值的失败信息，并按应用 PID 连续回收日志；产品 DEX、JNI 与既有 64 MiB、8 线程和等待窗口保持原值。十次重连的诊断样本为原生堆 44,791,392 → 62,456,928 字节、线程 36 → 39，此次通过。该通过样本没有产品修复，不能消除 `android145` 的原始失败。共享移动改造的[原生表单资源修正](../bug-fix/2026-12-30-android-form-native-allocation.md)记录完整分配栈、产品修正、三轮未采样器十次重连和完整 53 项真机回归；四轮均通过原有 64 MiB、8 线程与等待窗口。历史失败继续保留，新的资源验收仅覆盖记录中的 Legion Y70。

同组另有硬件解码、软件解码和音频三项独立测试全部通过。连续原生日志分别确认 `c2.qti.avc.decoder` 与 `c2.android.avc.decoder`；两组均覆盖新建及三类旧连接配置、Surface 重建和前后台恢复。音频在三类配置下检查非静音 PCM 与 AudioTrack 播放进度，不声称扬声器实际发声。`windows-clean34/verify-android145-146.py` 逐项复核原始状态码、两批包内容、源码与清理记录，并为 55 项证据文件生成哈希，结果为 `android145-146-verified.json`，状态明确为 `mixed-memory-regression-unresolved`。两批隔离测试包均卸载、合成被控退出，用户原应用 APK 保持一致且前台恢复，清理回执无错误。

### Android 真机的刷新模式与视频交付

Windows 独立合成被控使用 `VNT_TEST_RESOLUTION` 选择 1920×1080、2560×1440 或 3840×2160。保留 `VNT_TEST_1080P` 兼容入口，默认 1280×720。采集源、区域校验和公告尺寸共用 `synthetic_monitor`。独立示例链接的是常规库，Rust 单元测试条件下的分辨率分支覆盖不到它。`target/verify040/android202/probe1/` 中的 H.264 请求为 1080p120，实际公告与主控读回均为 720p120。测试逐组对照启动参数、被控首次流配置和主控每秒读回的尺寸及帧率，任一不符即剔除该窗口。

使用 `cargo build --release --locked -p vnt-remote --example android_fixture` 构建合成被控。Legion Y70 的独立包名使用 [Android 交付构建](../architecture/2026-12-30-shared-mobile.md)的 arm64 Debug 载荷，复核 639 项核心输入、70 项 Android 输入及 21 个 DEX、原生库和资源文件。真机从共享界面连接、全屏，取 67 份相隔约一秒的状态，去掉首尾各两秒。全窗检查主屏幕、焦点、可见性、QUIC、硬件编解码和会话代次。H.264 预算 15 Mbps，H.265 预算 12 Mbps，音频和剪贴板关闭。

测试窗口通过 `preferredDisplayModeId` 选择同分辨率的内屏模式。以每秒 `Display.Mode` 和 SurfaceFlinger 的刷新周期核实系统选择。只读本次全屏视频 SurfaceView 的 BLAST 图层，按 Android 16 `FrameTracker` 的 `actualPresentTime` 列去重，排除零和未完成的时间。每对相邻快照须有相同记录，首尾须包围单调时钟窗口。缺少重叠时另开完整会话复测。帧数按该图层独立呈现时间统计，应用 `framesTotal` 在 MediaCodec 提交输出后累加，两项各自计数。物理出光仍需独立仪器采集。

下表在被控发送与内屏刷新设置同档的窗口计量。系统周期依次为 11,111,111、8,333,333、6,944,444 ns。发送帧率和视频码率取去重后的被控遥测均值，提交帧率取原生计数差，呈现帧率按系统时间去重。CPU 为各进程按逻辑核数归一的占用，Windows GPU 取被控进程最忙引擎的样本均值，Android GPU 取 KGSL 整机忙时占比。资源按主机收到测量状态的时刻对齐。每组 Windows 有 44–56 份样本，手机 GPU 有 53–58 份样本。

| 记录       | 编码与 Hz | 发送 / 提交 / 呈现 fps | 呈现次数 |  Mbps | RTT 峰值 ms | 队列重置 | Windows CPU / GPU % | Android CPU / GPU % |
| ---------- | --------- | ---------------------: | -------: | ----: | ----------: | -------: | ------------------: | ------------------: |
| `panel`    | H.264 90  |  83.93 / 61.87 / 50.50 |    3,131 | 10.35 |          83 |       53 |        6.22 / 40.00 |         8.70 / 2.01 |
| `panel2`   | H.265 90  |  76.29 / 61.89 / 54.23 |    3,362 |  7.72 |          38 |       42 |        5.05 / 57.93 |         8.42 / 2.01 |
| `panel2`   | H.264 120 | 102.40 / 70.03 / 60.11 |    3,727 |  9.60 |          45 |       63 |        5.41 / 50.61 |         8.64 / 1.99 |
| `panel`    | H.265 120 |  53.83 / 45.02 / 40.77 |    2,528 |  4.03 |          63 |       33 |        4.38 / 37.84 |         7.82 / 1.98 |
| `full1080` | H.264 144 | 100.36 / 65.74 / 61.02 |    3,783 |  7.78 |          16 |       65 |        6.66 / 51.02 |         8.56 / 1.98 |
| `full1080` | H.265 144 |  73.25 / 53.50 / 50.95 |    3,159 |  4.77 |          30 |       49 |        6.44 / 47.46 |         8.15 / 2.02 |

`full1080` 的六组都运行在 144 Hz，H.264 90 fps 的三个采样缺口和其余非同档测量保留在原目录。`panel` 的 H.265 90 与 H.264 120 各有两处和三处缺口。`panel2` 改用同一条 ADB 连接在设备端每隔约 120 ms 采样，分别重新取得完整窗口。每个入表窗口长 61.997–62.003 秒，六组都出现队列重置，发送、提交和呈现均低于请求帧率。测试期间 Windows 还有其他构建或测试进程，单次运行不能给出设备的吞吐上限。运行 `python report.py full1080 panel panel2` 可从 `android202/` 的原始记录复核各组窗口和清理回执。

### Windows 74 到 Android 的逐帧计时

被控端为 `10.17.0.74` 的 UHD 630，使用独立合成源和 QSV。主控端为 Android 16 的 Legion Y70，使用 QUIC 和高通硬解。本机通过 ADB 调度手机并收集记录。Windows 采样器在 74 上核对程序摘要和 UDP 39875 的进程归属。每组采集 67 次前台状态，首尾各去掉两秒，18 个连续窗口长 61.985–62.010 秒。发送预算为 H.264 15 Mbps、H.265 12 Mbps，表中 Mbps 为被控实际视频码率均值。

计时包用 MediaCodec 的输出 PTS 关联采集、编码结束及组帧记录，在释放输出缓冲后读取单调时钟。与交付 Debug 的 21 项运行载荷相比，计时包只替换 `libvnt_remote_android.so`。按媒体代次和采集时间去重后计算提交率，按该帧的有效时钟偏移换算采集至提交耗时。56,859 个提交样本均有配对记录，各组校时误差估计的 P99 为 1.98–2.95 ms。系统呈现按上节图层独立时间计数，共 47,478 次。发送取去重遥测均值，采样边界与逐帧窗口可能相差一部分帧。

Windows 进程按被控端 QPC 对齐，每组 57–63 次采样。手机按 ADB 状态到达时刻截取 41–61 份 KGSL 样本。CPU 均按逻辑核数归一，Windows GPU 取被控进程最忙引擎，手机 GPU 取整机忙时占比。

| 规格             | 编码  | 发送 / 提交 / 呈现 fps | 提交 / 呈现次数 |  Mbps | RTT 峰值 ms | 提交 P95 / P99 ms | 队列重置 | Windows CPU / GPU % | Android CPU / GPU % |
| ---------------- | ----- | ---------------------: | --------------: | ----: | ----------: | ----------------: | -------: | ------------------: | ------------------: |
| 1080p60          | H.264 |  59.82 / 54.66 / 41.31 |     3389 / 2561 | 11.03 |          57 |    77.77 / 135.45 |       14 |        5.00 / 31.45 |         8.61 / 2.01 |
| 1080p60          | H.265 |  59.80 / 52.35 / 40.93 |     3245 / 2537 |  9.10 |          29 |    77.04 / 138.94 |       25 |        5.95 / 50.92 |         8.40 / 1.99 |
| 1440p60          | H.264 |  51.94 / 48.76 / 40.37 |     3023 / 2503 |  9.84 |          58 |   101.74 / 162.68 |       15 |        8.83 / 48.39 |         8.38 / 2.06 |
| 1440p60          | H.265 |  43.69 / 40.56 / 35.19 |     2515 / 2182 |  6.54 |          90 |   103.04 / 159.99 |       13 |        9.59 / 49.33 |         7.86 / 2.01 |
| 2160p60          | H.264 |  25.05 / 25.20 / 23.04 |     1562 / 1428 |  7.58 |          61 |   144.10 / 191.97 |        0 |       15.72 / 46.82 |         7.55 / 2.01 |
| 2160p60          | H.265 |  19.39 / 19.76 / 18.36 |     1225 / 1138 |  4.95 |          47 |   145.83 / 198.99 |        0 |       15.85 / 43.46 |         7.25 / 2.03 |
| 1080p90          | H.264 |  88.19 / 65.30 / 53.07 |     4049 / 3291 | 10.63 |          60 |     62.83 / 99.21 |       54 |        7.62 / 48.05 |         8.61 / 1.99 |
| 1080p90          | H.265 |  70.50 / 56.79 / 51.45 |     3521 / 3190 |  7.17 |          41 |    71.53 / 115.02 |       35 |        7.91 / 59.79 |         8.36 / 1.99 |
| 1080p120         | H.264 |  90.92 / 64.03 / 57.81 |     3970 / 3584 |  8.64 |          58 |     47.79 / 92.38 |       55 |        9.78 / 50.02 |         8.37 / 1.98 |
| 1080p120         | H.265 |  61.94 / 53.61 / 49.61 |     3324 / 3076 |  4.73 |          66 |     72.74 / 98.32 |       26 |        9.69 / 53.18 |         7.94 / 1.97 |
| 1080p144         | H.264 |  88.74 / 61.40 / 57.94 |     3807 / 3592 |  7.07 |          36 |     41.07 / 88.99 |       57 |       11.38 / 49.66 |         8.16 / 1.95 |
| 1080p144         | H.265 |  51.90 / 45.95 / 42.73 |     2849 / 2649 |  3.77 |          46 |    78.76 / 105.79 |       19 |       10.53 / 47.84 |         7.61 / 1.99 |
| 1080p60 持锁     | H.264 |  59.79 / 53.70 / 41.37 |     3329 / 2565 | 10.68 |          18 |    76.41 / 137.26 |       21 |        5.31 / 32.84 |         8.50 / 2.02 |
| 1080p60 持锁     | H.265 |  59.82 / 53.53 / 43.16 |     3319 / 2676 |  9.11 |          44 |    72.21 / 128.92 |       21 |        5.81 / 50.72 |         8.40 / 1.96 |
| 1080p60 高频探测 | H.264 |  59.81 / 53.29 / 41.07 |     3304 / 2546 | 11.41 |          57 |    79.01 / 137.05 |       21 |        5.29 / 33.05 |         8.99 / 1.98 |
| 1080p60 高频探测 | H.265 |  59.69 / 52.77 / 42.48 |     3272 / 2634 |  9.07 |          40 |    79.22 / 139.08 |       26 |        6.10 / 50.38 |         8.78 / 1.96 |
| 1080p60 短时扩容 | H.264 |  59.84 / 58.52 / 41.81 |     3628 / 2592 | 11.43 |         148 |    88.96 / 147.65 |        6 |        5.24 / 32.91 |         9.08 / 2.03 |
| 1080p60 短时扩容 | H.265 |  59.74 / 56.90 / 44.10 |     3528 / 2734 |  9.10 |          41 |    86.41 / 145.33 |       10 |        5.68 / 50.86 |         8.91 / 1.97 |

1080p60 基线的 H.264 和 H.265 分别有 23 和 21 个完整秒的提交数低于 59。两组采集至编码结束的 P95 为 13.81 和 18.07 ms，编码结束至手机完成组帧的 P95 为 55.37 和 49.87 ms，组帧至提交的 P95 为 15.83 和 15.54 ms。超过 80 ms 的 297 帧中，294 帧仅编码结束至组帧一段已超过 50 ms。这段包含主机发送、传输和接收组帧。4K 的两组发送均值低于 26 fps，采集至编码结束的 P95 达 55.28 和 69.45 ms，窗口内没有队列重置。

持锁对照使用独立测试清单和测试代码。两组各 67 次状态均报告 `WifiLock.isHeld`，但 `WifiLockManager` 的 14 次采样都返回 `Current operation mode: 0`。结束后系统记录低延迟锁申请和释放各两次。内屏为 ON 时该服务仍报告 `Screen state: false`，一次熄屏唤醒后复核结果相同。[Android 的低延迟模式](https://developer.android.com/reference/android/net/wifi/WifiManager#WIFI_MODE_FULL_LOW_LATENCY)要求已关联接入点、亮屏和应用在前台。该对照只能验证申请和释放，评估模式效果还需观察系统实际进入模式 4。

另外两个隔离包各自从计时基线构建。`timing74Pulse` 尝试每 10 ms 在心跳队列有余量时多发一次时间戳为零的 Ping，保留 50 ms 校时。两份诊断日志均缺少 `VNT_QA_PULSE` 计数，无法量化实际发送频率。`timing74Burst` 仅在最老帧等待不超过 8 ms 时将压缩队列从 3 帧放宽至最多 8 帧，仍受 16 MiB 和 100 ms 限制。重置从基线的 14、25 次降至 6、10 次，提交 P95 却分别增加 11.19、9.37 ms。两组共 478 次提交超过 80 ms，其中 470 次从编码结束到组帧已超过 50 ms。实际呈现均低于 45 fps，交付版本沿用原队列上限。

在 `target/verify040/android202/` 执行 `python verify74.py timing74Base timing74QHD timing74UHD timing74High timing74Lock timing74Pulse timing74Burst`，逐组检查远端归档、窗口连续性、逐帧分位数、资源采样和恢复回执，汇总见 `verified74.json`。各批次采样器退出码为 0，合成服务已退出且测试端口已释放。手机已卸载隔离包，原有应用摘要和主屏前台页面均恢复。

手机无测试视频时，从同一台 Legion Y70 每 210 ms 向 74 发送一次 ICMP 请求。`idle74-208.json` 在 38.324 秒内记录 180 次请求、179 个应答，中位数 11.9 ms，P95 为 68.5 ms，P99 为 118 ms。21 个应答超过 50 ms。此窗口在媒体测试之外，说明无视频时也能观测到往返延迟尖峰。归因仍需用同步采样核对同一时刻的网络和组帧时间。

### Linux 100 到 Apple M2 的原生 QUIC 实测

第 352、353 轮分别使用第 344 轮重建的 Linux 和 macOS SDK，保留同一 Xvfb 动态画面、NVENC、VideoToolbox 和 1920×1080 可见窗口。每组至少 60 秒。`visible352.json` 中四组 1080p60 均满足整窗要求。反序 H.264 第 45、47、49 秒各提交 58 张，其余整秒至少 59 张。`visible353.json` 的两组 4K 均按 3840×2160 解码，每个整秒至少 57 张。六组的管线停顿计数均为零，Metal 回调的有效呈现时间为零，延迟测到提交。`visible352-evidence.zip`、`visible353-evidence.zip` 保存逐帧记录。

| 视频源与编码     | 独立帧 | 提交 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ---------------- | -----: | -------: | --------: | ----------: | ----------------------: | ----------------: | --------------: |
| 1080p 正序 H.264 |  3,601 |   60.001 |    13.698 |           1 |         39.720 / 39.935 |      18.94 / 2.08 |   22.12 / 16.58 |
| 1080p 正序 H.265 |  3,575 |   59.583 |     9.408 |           1 |         41.001 / 41.190 |      16.91 / 2.07 |   19.56 / 15.64 |
| 1080p 反序 H.265 |  3,600 |   60.000 |     9.421 |           0 |         30.057 / 30.269 |      17.28 / 2.07 |   26.48 / 17.79 |
| 1080p 反序 H.264 |  3,576 |   59.599 |    13.697 |           0 |         41.118 / 41.354 |      18.70 / 2.08 |   21.43 / 15.60 |
| 4K H.264         |  3,535 |   58.917 |    36.120 |           1 |         55.536 / 60.098 |      60.09 / 8.90 |   38.96 / 18.20 |
| 4K H.265         |  3,495 |   58.249 |    26.178 |           1 |         49.817 / 60.313 |      62.58 / 9.00 |   33.91 / 18.15 |

第 332、333 轮使用第 331 轮重建的两份 SDK，Linux 100 从 Xvfb 采集，经 NVENC、QUIC 发送到 Mac 46 的 VideoToolbox 和 Metal。主控窗口可见且无遮挡，尺寸为 1920×1080。各窗口预热后连续采样至少 60 秒，同流同代次按采集时间去重。四个 1080p60 窗口的独立提交率、载荷、RTT、采集至提交 P95 和 P99 全部达标。反序 H.265 第 35 秒和 H.264 第 1 秒各提交 58 张，其余整秒均至少 59 张。4K 按源尺寸解码，H.264、H.265 最低单秒分别提交 56、57 张，管线停顿分别为 1、0 次。六组的 Metal 回调都没有提供有效呈现时间。下表记录到提交为止的延迟，原件见 `visible332-evidence.zip`、`visible333-evidence.zip`，结果为 `visible332.json`、`visible333.json`。

| 视频源与编码     | 独立帧 | 提交 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ---------------- | -----: | -------: | --------: | ----------: | ----------------------: | ----------------: | --------------: |
| 1080p 正序 H.264 |  3,601 |   60.000 |    13.698 |           1 |         39.908 / 40.144 |      20.56 / 2.07 |   21.51 / 16.85 |
| 1080p 正序 H.265 |  3,600 |   59.984 |     9.394 |           0 |         29.246 / 29.431 |      19.36 / 2.07 |   26.49 / 16.91 |
| 1080p 反序 H.265 |  3,586 |   59.766 |     9.331 |           1 |         26.399 / 42.734 |      17.54 / 2.08 |   24.27 / 15.72 |
| 1080p 反序 H.264 |  3,601 |   60.001 |    13.698 |           0 |         33.877 / 34.074 |      18.67 / 2.07 |   29.40 / 19.19 |
| 4K H.264         |  3,519 |   58.650 |    35.968 |           2 |         50.870 / 62.398 |      59.96 / 8.80 |   38.95 / 18.52 |
| 4K H.265         |  3,494 |   58.233 |    26.120 |           1 |         49.964 / 61.118 |      61.53 / 8.82 |   34.33 / 18.15 |

第 323 轮直接使用第 320 轮交付包中的 Linux 和 macOS SDK。Linux 100 的独立 Xvfb 持续绘制 1920×1080 动态桌面，发布的 C++ 示例启动只读被控。Mac 46 使用解包后的头文件和动态库重编 Metal 测量程序。每个窗口持续至少 60 秒，采样期间窗口可见且无遮挡。按同一流、同一代次中的采集时间去重。四组每个整秒至少提交 59 张，均达到 1080p60 指标。`visible323.json` 和 `visible323-evidence.zip` 保存逐帧依据。所有回调的呈现时间均为零，延迟终点为提交。

| 顺序与编码 | 独立帧 | 提交 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ---------- | -----: | -------: | --------: | ----------: | ----------------------: | ----------------: | --------------: |
| 正序 H.264 |  3,599 |   59.983 |    13.700 |           1 |         38.770 / 39.017 |      17.42 / 2.08 |   22.02 / 17.08 |
| 正序 H.265 |  3,601 |   60.001 |     9.417 |           1 |         39.264 / 39.477 |      16.49 / 2.07 |   20.11 / 16.98 |
| 反序 H.265 |  3,601 |   60.001 |     9.336 |           0 |         36.170 / 36.392 |      17.78 / 2.08 |   22.95 / 18.74 |
| 反序 H.264 |  3,600 |   59.986 |    13.698 |           1 |         38.093 / 38.305 |      18.99 / 2.07 |   20.93 / 17.38 |

第 325 轮使用同一对 SDK 与 3840×2160 X11 视频源。主控按 3840×2160 解码，提交给 1920×1080 可见窗口。两组均采样 60 秒，每个整秒至少提交 57 张。H.265 管线记录 1 次停顿，H.264 为零。`visible325.json` 记录源尺寸和目标窗口尺寸。4K 只记录实际吞吐，60 fps 为请求档位。下表延迟终点同样为 Metal 提交。

| 4K 编码 | 独立帧 | 提交 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ------- | -----: | -------: | --------: | ----------: | ----------------------: | ----------------: | --------------: |
| H.264   |  3,518 |   58.633 |    35.945 |           4 |         56.439 / 60.716 |      59.49 / 8.85 |   39.25 / 18.26 |
| H.265   |  3,491 |   58.183 |    26.104 |           1 |         52.681 / 60.717 |      65.13 / 8.88 |   34.97 / 17.96 |

`dual74/qa212/hw224/` 保存本组记录。Linux 100 在独立 Xvfb 中持续滚动 X11 桌面，使用发布的 C++ 示例和 FFmpeg NVENC。Mac 用 arm64 SDK、VideoToolbox 和 Metal。下表对应隐藏窗口，分辨率是视频源尺寸。每个窗口预热后采样至少 60 秒，按同一流和代次中的非零采集时间去重。`audit250.py` 在 Linux 100 上从原始逐帧记录复算 13 个窗口的 61,157 张独立画面，并核对采集时钟、硬件路径、传输协议、采样覆盖和清理记录。`audit250.json` 和各轮压缩包保留修订 SDK 前的测量基线。

| 请求档位        | 编码                | 独立帧 | 提交 fps | 实际 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| --------------- | ------------------- | -----: | -------: | --------: | ----------: | ----------------------: | ----------------: | --------------: |
| 1080p60         | H.264               |  3,598 |    59.96 |     13.70 |           1 |           25.32 / 25.48 |      17.92 / 2.07 |    29.12 / 缺测 |
| 1080p60         | H.265，预算 12 Mbps |  3,601 |    60.01 |      7.62 |           1 |           25.79 / 25.92 |      15.62 / 2.11 |    25.85 / 缺测 |
| 1080p60         | H.265，预算 15 Mbps |  3,599 |    59.98 |      9.37 |           0 |           27.78 / 28.29 |      16.34 / 2.05 |    30.55 / 缺测 |
| 1440p60         | H.264               |  3,600 |    59.99 |     21.39 |           0 |           31.56 / 34.86 |      28.62 / 3.93 |   35.03 / 19.15 |
| 1440p60         | H.265               |  3,599 |    59.98 |     14.59 |           0 |           30.94 / 35.16 |      26.10 / 3.98 |   29.52 / 18.08 |
| 4K，申请 60 fps | H.264               |  2,841 |    47.35 |     29.11 |           5 |           77.63 / 95.37 |      77.19 / 8.27 |   34.10 / 21.41 |
| 4K，申请 60 fps | H.265               |  2,289 |    38.15 |     17.14 |           2 |          85.86 / 111.29 |      79.22 / 7.53 |   27.67 / 22.11 |
| 1080p90         | H.264               |  5,256 |    87.60 |     15.23 |           4 |           33.24 / 35.57 |      53.88 / 3.75 |   38.28 / 21.38 |
| 1080p90         | H.265               |  5,311 |    88.51 |      8.91 |           2 |           30.21 / 32.72 |      41.79 / 3.56 |   33.13 / 21.30 |
| 1080p120        | H.264               |  6,424 |   107.05 |     15.22 |           4 |           30.30 / 30.73 |      66.05 / 4.93 |   41.67 / 22.72 |
| 1080p120        | H.265               |  6,892 |   114.85 |     10.59 |           3 |           28.05 / 32.77 |      64.36 / 4.87 |   39.08 / 22.11 |
| 1080p144        | H.264               |  7,088 |   118.12 |     15.23 |           1 |           24.57 / 25.85 |      44.14 / 5.02 |   42.51 / 22.64 |
| 1080p144        | H.265               |  7,059 |   117.65 |     11.06 |           1 |           25.94 / 27.55 |      48.22 / 5.25 |   42.63 / 22.09 |

1080p60 验收采用 H.264 的 18 Mbps 预算和 H.265 的 15 Mbps 预算，两组实际码率均在计划范围内。H.265 首次 12 Mbps 预算的实测码率低于下限，单列留存。4K 按实际帧率记录。两组采集耗时 P95 为 36、46 ms，编码 P95 为 18.03、20.91 ms，停顿计数分别为 36、47。高刷各档记录解码端的独立提交吞吐。CPU 按进程统计，Linux GPU 取 `nvidia-smi` 设备利用率，Mac GPU 取 AGX 的设备利用率。每组取稳态区间内两端均有记录的样本，缺少设备读数时保留缺测。

### macOS SDK 可见窗口的重复提交回归

Linux 100 的隔离 X11 桌面发送 1920×1080、60 fps。Mac 的主显示器在线，系统模式为 1920×1080、60 Hz。测试从 C ABI 1 的 `vnt_client_connect`、`vnt_view_attach` 和 `vnt_view_present` 进入。预热 4 秒后，在每次成功绘制时读取窗口可见性，所有稳态窗口的遮挡计数均为零。单次绘制成功可能重用原有画面，稳态独立帧率按采集时间去重。

| SDK 与可见尺寸   | 编码  | 独立帧 / 成功绘制 | 提交 fps | 最低整秒帧数 |  Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ---------------- | ----- | ----------------: | -------: | -----------: | ----: | ----------: | ----------------------: | ----------------: | --------------: |
| 修正前 960×540   | H.264 |       3601 / 3601 |    60.00 |           59 | 13.70 |           0 |           35.04 / 35.25 |      17.51 / 2.07 |   24.76 / 16.98 |
| 修正前 960×540   | H.265 |       3601 / 3601 |    60.00 |           59 |  9.42 |           1 |           38.34 / 38.59 |      17.58 / 2.07 |   20.80 / 17.04 |
| 修正前 1920×1080 | H.264 |       3596 / 3601 |    59.92 |           58 | 13.70 |           1 |           32.07 / 32.28 |      21.08 / 2.07 |   32.15 / 17.62 |
| 修正前 1920×1080 | H.265 |       3448 / 3601 |    57.45 |           54 |  9.34 |           1 |           42.87 / 43.09 |      18.72 / 2.08 |   22.12 / 15.49 |
| 修正后 1920×1080 | H.264 |       3597 / 3601 |    59.93 |           59 | 13.70 |           0 |           29.13 / 29.38 |      19.28 / 2.08 |   31.76 / 16.64 |
| 修正后 1920×1080 | H.265 |       3601 / 3601 |    60.00 |           59 |  9.42 |           1 |           34.79 / 35.03 |      17.46 / 2.08 |   30.20 / 18.72 |
| 复测 1920×1080   | H.265 |       3601 / 3601 |    60.00 |           59 |  9.40 |           1 |           31.28 / 31.49 |      18.16 / 2.08 |   26.83 / 18.15 |
| 复测 1920×1080   | H.264 |       3600 / 3601 |    59.98 |           59 | 13.70 |           1 |           40.15 / 40.38 |      19.06 / 2.07 |   22.22 / 16.92 |

修正前的全尺寸 H.265 窗口有 153 次成功绘制未增加独立画面数。修正后的[SDK](../architecture/2026-12-27-engine-sdk.md)在取得 drawable 前检查画面标识，两轮按相反的编码顺序测量。四个 60 秒窗口的停顿和逐帧记录丢弃均为零。`addPresentedHandler` 每组回调 3,601 次，`presentedTime` 全为零。上表延迟终点为提交，合成器实际呈现时间和实体出光仍缺独立测量。

低帧率回归在解码计数保持 1 的窗口内重复提交相同画面、隐藏至零尺寸、恢复原尺寸并重新绑定。H.264 和 H.265 均在前两步返回 `VNT_AGAIN`，后两步分别取得新 drawable，独立画面数保持 1。首次探针给首帧和重绘共用 120 ms 等待，首帧超时。`resizeB` 允许首次出图等待 4 秒，保留重绘的 120 ms 限制。6 秒短测 `pilot` 仅用于检查采样器。

`dual74/qa212/hw224/visible256-evidence.zip`、`visible259-evidence.zip` 保存原始记录。`audit-visible259.py` 检查两版全尺寸测试源相同、逐帧时钟、窗口可见性、重绘行为、两端资源和进程退出。`visible259.json` 保留 8 个窗口。两轮 Linux 被控和绘图进程已退出，临时 X11 显示与监听端口均已释放。

### 交付版 macOS SDK 的原生窗口

独占租约修正后，Linux 100 到 Apple M2 以 1920×1080 可见窗口复测交付 SDK。`visible273-evidence.zip` 内 `sdk273/checked.json` 和 `delivery273.json` 中的动态库摘要一致。`audit-visible273.py` 按原始逐帧记录复算 `visible273.json`，四窗 14,402 张独立画面，追踪丢弃与停顿均为零。首轮两窗各有 1 个整秒为 58 张。14,404 次呈现回调的 `presentedTime` 全为零，延迟截止于 Metal 提交。两种编码各测一次停止送帧后的同尺寸轮询、隐藏、尺寸恢复与重绑，均只新增两次绘制。

| 窗口     | 独立帧 | 提交 fps | 最低整秒帧数 |  Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| -------- | -----: | -------: | -----------: | ----: | ----------: | ----------------------: | ----------------: | --------------: |
| first264 |   3600 |    59.99 |           58 | 13.69 |           0 |           32.91 / 33.18 |      17.91 / 2.08 |   30.56 / 18.64 |
| first265 |   3600 |    59.98 |           58 |  9.41 |           0 |           28.24 / 28.46 |      17.50 / 2.07 |   27.29 / 16.79 |
| last265  |   3601 |    60.00 |           59 |  9.45 |           1 |           39.20 / 39.41 |      19.46 / 2.08 |   20.30 / 16.87 |
| last264  |   3601 |    60.00 |           59 | 13.70 |           0 |           33.54 / 33.77 |      19.84 / 2.12 |   28.58 / 18.89 |

此前无头识别修正后的 SDK 另有两组低帧率重绘检查和六个 1080p60 可见窗口。测试机为 Linux 100 与 Apple M2，采集、编码、时钟与前述可见窗口相同。`visible264-evidence.zip` 记录前四个窗口，`visible265-evidence.zip` 记录编译任务结束后追加的两个窗口。`audit-visible264.py` 和 `visible264.json` 按原始记录复算，所有窗口均为 60 秒以上，逐帧追踪丢弃和停顿均为零。所有呈现回调的 `presentedTime` 仍为零。

| 窗口       | 独立帧 | 提交 fps | 最低整秒帧数 |  Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Mac CPU / GPU % |
| ---------- | -----: | -------: | -----------: | ----: | ----------: | ----------------------: | ----------------: | --------------: |
| final264   |   3576 |    59.60 |           58 | 13.70 |           1 |           26.46 / 42.62 |      20.34 / 2.07 |   25.94 / 15.38 |
| final265   |   3600 |    59.98 |           59 |  9.26 |           0 |           35.22 / 35.38 |      19.95 / 2.10 |   26.27 / 18.60 |
| reverse265 |   3599 |    59.98 |           59 |  9.41 |           1 |           30.08 / 30.32 |      22.87 / 2.11 |   26.38 / 17.02 |
| reverse264 |   3600 |    59.98 |           59 | 13.70 |           1 |           36.74 / 36.88 |      20.23 / 2.11 |   24.60 / 18.19 |
| clean264   |   3599 |    59.97 |           59 | 13.70 |           1 |           39.84 / 40.04 |      17.83 / 2.13 |   21.23 / 16.98 |
| clean265   |   3572 |    59.53 |           58 |  9.38 |           1 |           41.42 / 41.66 |      17.62 / 2.07 |   19.59 / 15.42 |

`final264` 有 7 个整秒交付 58 张，`clean265` 有 4 个整秒交付 58 张。两个窗口按原生全窗门槛均超过 59 fps。其余四个窗口的 60 个整秒均至少交付 59 张。

### Windows 双机稳态窗口

局域网被控使用 Intel QSV，接收端使用独立的 Windows 机器。原生用 D3D11VA，按非零采集时间去重。网页使用独立光标，浏览器按连续两次 `presentedFrames` 读数之差计算交付率。下表取自 `target/verify040/dual74/` 的原始窗口，分辨率为 1920×1080，目标为 60 fps。预算单位为 Mbps。延迟从采集算到原生提交或浏览器合成提交，物理上屏时间另测。

| 记录               | 链路和编码       |    秒 | 预算 | 交付 fps | RTT 峰值 ms | 延迟样本 |  P95 / P99 ms |
| ------------------ | ---------------- | ----: | ---: | -------: | ----------: | -------: | ------------: |
| `rtx7-h264.json`   | QUIC H.264       | 60.00 |   15 |    59.80 |           3 |     3588 | 19.11 / 22.29 |
| `rtx1-hevc.json`   | QUIC H.265       | 60.00 |   12 |    59.47 |           4 |     3568 | 20.94 / 25.48 |
| `cursor1-h264.log` | WebRTC P2P H.264 | 61.01 |   15 |    55.81 |           3 |     3377 | 40.59 / 45.72 |
| `cursor1-hevc.log` | WebRTC P2P H.265 | 61.02 |   12 |    55.85 |           1 |     3377 | 43.91 / 50.76 |

原生两组渲染错误均为零。H.264 在 `rtx1`、`rtx4` 和 `rtx6` 的独立帧率分别为 43.60、56.45、58.88 fps，未达门槛。仅看总提交数会把后两组判为达标。浏览器两组都报告零丢包，实际接收和解码分别为 60.02、60.03 fps，实际视频载荷 3.78、8.35 Mbps。测试脚本额外监听 DataChannel 时尝试解析二进制光标块，产生 JSON 错误。网页控制器按 ArrayBuffer 分流，帧率窗口仅覆盖媒体交付。

浏览器没有给出采集时间。按 `*.frames` 中的 RTP 时间戳关联同组 `*.media` 的 `capture_us`。用前后两次校时各自 RTT 最小的样本，按合成时刻线性插值两机时钟差，只统计成功关联的回调。分位数取升序中秩为 ⌈p × n⌉ 的值。回调缺失时帧计数可以跳变，延迟样本数与交付帧数分别统计。

#### Linux 100 到 Windows 74 的原生窗口

Linux 100 用 NVENC 发送全帧合成源，Windows 74 在交互会话的可见窗口中使用 D3D11VA 接收。播放探针对应 `dual74/qa212/hw224/source470.json`，播放、编解码和 Linux 采集源码与当前工作区一致。后续 Windows 被控恢复改动由安装包回归另行覆盖。每次运行 68 秒，去掉预热后独立统计 65 个整秒，以非零采集时间去重。接收端显示为 Intel UHD 630、60 Hz。

第 498、499 轮按两种编码的正反顺序复测。下表的延迟来自整窗逐帧采集时间至 Present 返回时间，载荷取成功提交之间的编码字节数及实际间隔，排除启动流量。

| 窗口          | 分辨率与编码 | 请求 Mbps | 实收载荷 Mbps | 独立提交 fps | 每秒最低独立帧 | RTT 峰值 ms |    P95 / P99 ms |
| ------------- | ------------ | --------: | ------------: | -----------: | -------------: | ----------: | --------------: |
| `run498/h264` | 1080p H.264  |        18 |        13.698 |       60.000 |             59 |           2 |   5.789 / 6.814 |
| `run498/hevc` | 1080p H.265  |        12 |         9.069 |       60.000 |             59 |           2 |   6.101 / 6.796 |
| `run499/hevc` | 1080p H.265  |        12 |         9.069 |       60.000 |             60 |           2 |   6.113 / 6.870 |
| `run499/h264` | 1080p H.264  |        18 |        13.697 |       60.000 |             60 |           1 |   5.915 / 6.864 |
| `run492/h264` | 4K H.264     |        15 |         8.417 |       44.338 |             39 |           2 | 13.059 / 14.372 |
| `run492/hevc` | 4K H.265     |        12 |         8.910 |       58.954 |             52 |           2 | 15.402 / 16.600 |

四个 1080p 窗口各有 3,900 张独立采集画面，260 个逐秒分段全部达到 59 帧，实际载荷分别落在 H.264 12–20、H.265 8–15 Mbps 区间。六组均无渲染错误或管线停顿，收到的视频尺寸均匹配请求规格。4K 指视频源 3840×2160，只记录实际帧率，不套用 1080p 的 59 帧门槛。第 488、489 轮的 H.264 请求 15 Mbps，实际只有 11.389 / 11.390 Mbps，保留为载荷不足的对照，不据此宣称通过计划负载条件。

Windows 按接收进程采样。四个达标窗口的平均 CPU 为单个逻辑核的 9.11%–11.58%，该机共 8 个逻辑核；平均 3D 引擎为 14.25%–15.00%，解码引擎为 11.20%–12.03%。4K H.264 / H.265 的平均 CPU 为单核 12.21% / 11.38%，3D 引擎为 36.33% / 38.40%，解码引擎为 34.67% / 29.23%。Linux 发送进程在四个达标窗口平均占单核 31.74%–32.71%，首块 GPU 的整卡编码引擎平均为 8.76%–12.32%；4K 两组分别占单核 123.91% / 128.75%、整卡编码引擎 24.00% / 42.20%。资源按会话进程的 UTC 生存区间取样，与媒体校时独立。

`native498.zip` 与 `native498-linux.zip` 保存逐帧、退出、编码载荷、资源及清理记录；`verify-native487.py` 重算字节率、65 个整秒、去重数量和资源覆盖，结果为 `native498-verified.json`。DXGI 统计与 Present 返回可用于检查系统提交，物理输入至出光另验。本组原生窗口、采样及构建任务已清理，Linux 合成被控已退出，UDP 39875 已释放。

### 浏览器长连接、切屏和信令重连

[合成被控测试](../../../../crates/vnt-host/src/server/browser_fixture.rs)默认在 300 秒后结束。只读合成会话可通过 `VNT_TEST_SESSION_SECONDS` 指定正整数秒数。实屏测试保留原来的 300 秒。延长测试进程寿命后，浏览器可以在同一条连接上连续取样，排除把多次短连接合并为长连接的情况。

本机 `soak211/run.mjs` 使用独立的回环信令服务、调试版合成被控和两个无头浏览器。每组先选定 1920×1080 主屏，每 10 秒读取一次浏览器的媒体和连接统计。各 90 个窗口均保持同一个 PeerConnection、同一条信令连接、两个打开的数据通道及只读状态。每个窗口的接收、解码、呈现和 Opus 收包数均有增加。两组加载的是触控修正前的 Web 构建，保存在 `soak211/prior-dist/`。

| 浏览器与编码       |     秒 | 解码帧 | 呈现帧 | 冻结计数增量 | Opus 收包 | 音频采样增量 |
| ------------------ | -----: | -----: | -----: | -----------: | --------: | -----------: |
| Edge 160 H.264     | 901.14 |  8,427 |  8,426 |           22 |    76,843 |   43,255,680 |
| Chromium 156 H.265 | 901.41 |  8,950 |  8,950 |            1 |    76,801 |   43,268,160 |

呈现帧取自 `requestVideoFrameCallback` 的 `presentedFrames`，冻结取自入向视频的 `freezeCount`。两组丢包增量均为零，最慢的 10 秒内分别呈现 25 和 58 帧。两组都能在持续连接后切到 320×240 再返回主屏，关闭测试代理的信令连接后由网页自动恢复只读会话，视频和音频 RTP 计数继续增加，主动断开后浏览器连接关闭。这里验证长时间连接与恢复，调试版并行运行的呈现速率低于 1080p60 性能门槛。

### 当前 Web 构建的双编码播放和恢复

本轮测试使用 Windows 74 的 Tabbit 2.2.29.0、Linux 101 的双屏只读合成被控和独立信令服务。Linux 100 负责编译、结果复核和笔记校验。排除 10.17.0.73 整机及其回环、WSL 和虚拟机。测试目录为 `target/verify040/dual74/qa212/`。每组先在同一连接测 60 秒，再从 1920×1080 切到 320×240 并返回，最后由测试代理断开信令。三段分别检查，重连前后的 RTP 计数器分别取差。

| 自动协商与实际编码器 |  持续秒 | 接收 / 解码 / 呈现 fps | 最低窗口 帧 / fps | 载荷 Mbps | 最大 RTT ms | 采集至提交 P95 / P99 ms |
| -------------------- | ------: | ---------------------: | ----------------: | --------: | ----------: | ----------------------: |
| H.265 → H.264，x264  | 60.0375 |  60.01 / 60.01 / 58.55 |        56 / 56.01 |     13.10 |           2 |           57.49 / 59.58 |
| H.265，FFmpeg VA-API | 60.0206 |  59.90 / 59.88 / 58.35 |        56 / 56.02 |     10.87 |           3 |           63.03 / 65.17 |

两组均在自动模式开启音频，目标 60 fps，预算分别为 15 和 12 Mbps。关闭被控硬编的第一组收到一次 `fallback`，在同一条信令上重新协商 H.264。启用硬编的第二组首次协商就解出 H.265。两组选中 UDP 直连，60 个一秒窗口均达到 55 帧与 55 fps，音视频净丢包和冻结增量为零。每组 62 次浏览器检查均为测试标签活动、窗口未获焦点，页面报告可见且有焦点。只计入该窗口状态的测量。按逐帧 RTP 时间戳和两端校时样本，分别匹配全部 3,473 和 3,494 次呈现回调，终点为浏览器提交。

Opus 为 48 kHz 双声道。H.264 和 H.265 两组各收到 6,007、6,004 个音频包，抖动缓冲输出与播放采样增量分别同为 2,883,360、2,881,920。播放时间各增加 60.057、60.037 秒，音频能量分别增加 0.66143、0.66115，隐藏丢包的采样增量为零。每对相邻样本的音视频计数均增长。切屏往返复用同一对通道，恢复连接走 `resume`，协商顺序与首次一致，画面和声音继续播放。主动断开后 PeerConnection 关闭，Tabbit 任务结束，两端采样器退出，临时连接文件和监听已清理。

`h264b` 和 `h265a` 各有 Windows、Linux 两份原始 ZIP。`python3 summarize.py` 核对四份哈希、协商顺序、通道属性、逐秒窗口、音频采样、切屏、重连、逐帧计时和资源覆盖，`summary.json` 保留逐秒记录及 CPU/GPU 均值。`h264a` 在连接前因 Tabbit 的焦点策略结束，后续运行器选用任务自己的页面并独立检查前台窗口。

`delivery.json` 核对 23 项交付文件和 15 项 Web 输入。1,158 项核心输入与交付基线相比只有测试模块 `browser_fixture.rs` 变化。本轮从源码重编 Linux Release 被控与信令，主机库串行执行 107 项通过、6 项按环境忽略，另 10 个包合计 178 项通过。解包 Linux SDK 后 C++ 示例与 `sdk-x11` 通过，三个 SDK 的头文件和示例与源码一致。Web 的 4 项回归、ESLint、类型检查通过，复用已核对的 WASM 后 Vite 重建产物逐字节一致。`evidence.zip` 保存构建、测试和复核记录。

### Tabbit 系统前台窗口复测

Linux 101 向 Windows 74 发送 1920×1080 60 fps，Tabbit 2.2.29.0 以自动模式访问只读双屏。`dual74/qa212/hw224/tab254.py` 从八份压缩包复核 Web 文件和服务程序哈希、信令、通道、音视频和逐帧校时。`tab254.json` 保留四组结果。前台检查覆盖整个稳态区间，要求 Windows 前台 PID 属于同一浏览器、浏览器窗口获焦、测试标签活动且页面可见。每个采样分段同时检查帧数和按实际时长换算的帧率。

| 窗口       |  持续秒 | 接收 / 解码 / 呈现 fps | 最低分段帧数 | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ---------- | ------: | ---------------------: | -----------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| h264tab254 | 60.0540 |  60.01 / 60.00 / 58.58 |           55 |     12.26 |           7 |           57.60 / 59.81 |       5.79 / 8.66 |        8.06 / 14.93 |
| h265tab254 | 60.0374 |  59.95 / 59.91 / 58.51 |           54 |     11.95 |           2 |           62.59 / 65.20 |      1.86 / 31.45 |        6.82 / 14.84 |
| h264tab255 | 60.0179 |  60.02 / 60.00 / 58.18 |           55 |     12.80 |           2 |           57.62 / 59.96 |       5.94 / 8.47 |        7.50 / 14.77 |
| h265tab255 | 60.0376 |  59.99 / 59.98 / 58.60 |           56 |     12.03 |           2 |           63.58 / 66.03 |      1.85 / 31.66 |        6.79 / 14.82 |

首轮 H.264 的 RTT 超限，H.265 的第 2 个分段只有 54 帧。相同配置复测后，两个窗口各 117 次系统前台采样、62 次浏览器检查和 60 个分段均通过。H.264 关闭被控硬编，H.265 协商触发一次回退后由 x264 发流。H.265 使用 FFmpeg VA-API。两组均为 UDP 直连，匹配采集时间的回调分别为 3,449 和 3,503 个。浏览器丢弃的解码帧分别为 108 和 82 张，音视频网络净丢包、冻结与音频隐藏采样增量均为零。

两组 Opus 48 kHz 双声道分别播放 2,882,400 和 2,883,360 个采样，播放时长增加 60.034 和 60.057 秒，音频能量持续增长。切换到 320×240 再返回主屏后中断信令，均通过 `resume` 恢复原协商顺序并继续播放。被控、采样器、时钟服务和浏览器测试任务都已退出。

### 交付版信令和浏览器复测

`dual74/qa212/hw224/` 中的 `signal267-windows.zip`、`tab267.json` 和 `tab267.py` 对应[信令关闭握手修正](../architecture/2026-12-28-web-signaling.md)。Windows 74 和 Linux 100 分别验证了重启服务前后的正常关闭与登记持久化。Windows 首次脚本使用本机 Node 18 启动器，未能读到注册结果。改用 .NET ClientWebSocket 后两次都收到 `1000`。Linux 100 把打包的 `vnt-signal` 交给 Linux 101 运行。Windows 74 用 Tabbit 测试，Web 生产文件、合成被控、采样工具和测试配置沿用第 255 组，核对更新后的信令摘要。

| 自动协商   |  持续秒 | 接收 / 解码 / 呈现 fps | 最低分段帧数 | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ---------- | ------: | ---------------------: | -----------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| 回退 H.264 | 60.0375 |  60.01 / 59.98 / 58.46 |           55 |     12.91 |           3 |           57.06 / 59.75 |       6.23 / 8.41 |        7.63 / 14.70 |
| 优先 H.265 | 60.0208 |  59.96 / 59.93 / 58.66 |           55 |     11.85 |           2 |           62.34 / 64.83 |      1.88 / 31.12 |        7.01 / 14.90 |

两组各有 117 个 Windows 前台样本和 62 次浏览器焦点检查。分别匹配 3,486 和 3,508 个采集时间戳。两组 Opus 播放时间各增加 60.073 和 60.039 秒，能量持续增加，音视频净丢包和冻结增量为零。完成主屏、区域、主屏往返，再中断信令，两组都以 `resume` 恢复音视频。复查任务、进程和端口均已释放。

### 交付版程序的 TURN TLS 媒体

第 533 轮使用第 501 轮完整交付包中的 Linux 信令程序及 Web 生产文件。Linux 100 的 HTTPS/WSS 测试代理逐文件提供这四份 Web 资产，coturn 固定为 `4.6.3`，镜像摘要与此前交付部署一致。Linux 101 运行由 Linux 100 重建的双屏合成被控，Windows 74 的既有 Tabbit 实例在系统前台播放。发送夹具由 `source470.json` 的 1,191 项输入构建，与当前 `source501.json` 的差异只有两份 Windows 显示恢复文件。本组的服务入口是交付版信令程序和测试 HTTPS/WSS 代理，Compose 部署由容器验收覆盖。

浏览器的 ICE 配置只保留 `turns:10.17.24.100:19549?transport=tcp`，策略为 `relay`。整窗、切屏和断信令恢复后均核对浏览器候选为 `relay`、被控候选为 `host`、`relayProtocol=tls`。候选中的 `protocol=udp` 描述中继到被控的候选传输，不能代替浏览器到 coturn 的 TLS 核验。两组各验证 9 次 HTTPS 响应和 2 次已验证的 WSS TLS 1.3 握手，均完成 Opus 播放、主屏与 320×240 区域往返，以及 `resume` 恢复。H.264 自动回退至 x264，H.265 使用 VA-API。

| 编码  |      秒 |   接收 / 解码 / 呈现 fps | 最低分段张数 / fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | 被控 CPU / GPU % | 主控 CPU / GPU % | coturn 单核 % |
| ----- | ------: | -----------------------: | -----------------: | --------: | ----------: | ----------------------: | ---------------: | ---------------: | ------------: |
| H.264 | 60.0041 | 60.022 / 59.989 / 59.146 |        55 / 55.957 |    13.718 |           2 |         56.119 / 58.748 |      5.25 / 8.22 |     7.87 / 14.82 |          2.88 |
| H.265 | 60.0375 | 59.926 / 59.909 / 58.563 |        55 / 54.995 |    11.972 |           3 |         62.082 / 64.845 |     1.54 / 31.45 |     7.81 / 14.87 |          2.25 |

每组取 60 个完整呈现分段。H.264 全部达到 P2P 的每段至少 55 张且至少 55 fps 对照值。H.265 第 11 段呈现 55 张，实际速率为 `54.99450054994509` fps，不四舍五入判为通过。H.265 的视频丢包计数增加 19、NACK 增加 8、PLI 增量为零；H.264 这三项增量均为零。两组音频丢包、音频补偿采样和视频冻结增量均为零，视频丢帧计数分别增加 51、80。浏览器未提供重传包计数字段，不能用缺失值推断未发生重传。TLS 媒体和恢复功能完成，H.265 的逐秒对照不计作通过。

两组各有 62 次浏览器前台检查和 117 个系统前台样本。分别有 3,497、3,510 个呈现回调与发送端采集记录一一匹配，校时读取跨度最大为 4、1 微秒。呈现按逐帧回调边界计量，RTP 载荷及接收、解码率按相邻统计窗口计算。coturn 分别取 60 个资源样本，常驻内存均值为 18.0、18.5 MiB。以上为合成源至浏览器提交的数据，实体出光与物理输入另验。

测试根证书只用于本组。Windows 当前用户根存储在 SSH 会话中的导入返回不支持操作后，测试将该根临时加入计算机根存储，验证 HTTPS 后运行窗口；根证书私钥在签发服务端证书后即删除。结束时删除临时根和三项测试任务，确认两个根存储均无该证书。Linux 两端的测试进程、端口和临时连接文件均已清理，coturn 容器、镜像及服务端私钥也已删除。启动阶段的空参数提示、默认配置与 PID 文件警告，以及预检关闭 TLS 套接字的记录保留在原始日志中；中继拒绝了不在两台测试机允许列表中的 Docker 网桥候选。

夹具在 Python 3.12 中先关闭监听，停止其持有的被控进程，最后等待代理连接结束。先 `await server.wait_closed()` 会继续等待仍由被控持有的 WSS 连接；[Python 文档](https://docs.python.org/3/library/asyncio-eventloop.html#asyncio.Server.wait_closed)明确该方法从 3.12 起等待所有活动连接结束。H.264 保留原夹具，由其 400 秒期限正常结束；H.265 仅修正收尾顺序，两者的媒体窗口、产品程序和断言相同。首次缺少开发库路径的构建日志保留在归档中，带既有依赖路径的构建退出码为 0。

`dual74/qa212/hw224/audit533.zip` 含四份两端原始归档、构建回执、当前输入清单、复算器及清理证据，共 39 项，SHA-256 为 `1801596618a1404807aa0164061727c69bd160355aea45d299db8404229e8779`。`analyze533.py` 从原始帧、RTP、时钟及资源记录重算 `tls533-verified.json`，核对两种编码均非空、候选确为 TLS，并分别保留功能结果和性能对照。回传后逐项重核归档成员的大小和摘要。

### 交付版服务的局域网 TURN 媒体

Linux 101 的双屏合成被控以只读方式连接 Linux 100 的信令容器，Windows 74 以 Tabbit 2.2.29.0 前台播放 1080p60。测试代理在两端的回环地址接入，独立校验 Caddy 的临时证书。浏览器端每轮核验 9 次 HTTPS 响应和 2 次 WSS 的 TLS 1.3 握手。测试脚本将浏览器 ICE 策略设为 `relay`，从服务返回的配置只选一种传输。全窗和重连后都核对浏览器候选为 relay、被控为 host、候选协议为 UDP。下表 UDP、TCP 指浏览器到 coturn 的 `relayProtocol`。公网路径见[跨公网 TURN 丢包恢复](#跨公网-turn-丢包恢复)。

| 中继与编码     |      秒 | 接收 / 解码 / 呈现 fps | 最低分段帧数 | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | 被控 CPU / GPU % | 主控 CPU / GPU % | coturn 单核 % |
| -------------- | ------: | ---------------------: | -----------: | --------: | ----------: | ----------------------: | ---------------: | ---------------: | ------------: |
| UDP 回退 H.264 | 60.0374 |  60.00 / 59.97 / 58.25 |           54 |     12.88 |           1 |           58.07 / 60.40 |      6.34 / 8.55 |     7.89 / 14.68 |          2.66 |
| UDP 优先 H.265 | 60.0213 |  60.01 / 59.98 / 58.61 |           56 |     12.03 |           2 |           62.41 / 65.10 |     1.90 / 31.85 |     7.34 / 14.82 |          1.89 |
| TCP 回退 H.264 | 60.0208 |  60.00 / 60.00 / 58.06 |           55 |     12.43 |           1 |           57.69 / 59.91 |      5.89 / 8.40 |     7.80 / 14.67 |          2.15 |
| TCP 优先 H.265 | 60.0208 |  60.02 / 59.97 / 58.73 |           56 |     11.99 |           1 |           62.37 / 65.39 |     1.95 / 31.75 |     7.22 / 14.73 |          1.70 |

每组取 60 个完整分段，用相邻边界之间的呈现计数及实际时长复核。以 P2P 每段至少 55 张且至少 55 fps 作对照，UDP H.264 第 17 段为 55 张、54.12 fps，第 20 段为 54 张、54.01 fps。其余三组每段均达到对照值。按表中顺序，浏览器视频丢帧计数分别增加 104、82、115、76。前三组视频丢包增量均为零。TCP H.265 接收 80,140 个视频包，丢包计数在第 34、45、46、52 个统计间隔分别增加 4、3、4、2，NACK 增加 4，PLI 为零。候选对另一端仍用 UDP，仅凭接收端计数无法定位丢包所在链路。

两组 H.264 均自动回退至 x264，两组 H.265 均使用 VA-API。每组浏览器检查 62 次，Windows 系统前台样本依次为 117、117、117、116。Opus 播放进度和能量持续增加，音频丢包和视频冻结增量均为零。每组都完成主屏、320×240 区域、主屏往返，随后断开信令并以 `resume` 恢复音视频。分别匹配 3,480、3,499、3,413、3,500 个提交回调。每次测量前后各取 32 个往返样本校正两端时钟。coturn 按相近的主机时间窗取 59 到 60 个一秒样本，按进程 CPU 时间与墙钟时间之比折算单核占用。

`audit297.zip` 内的 `tab294.py` 和 `tab296.py` 分别从 UDP、TCP 的两端原始记录复算 `tab294.json`、`tab296.json`。`media297.py` 核对候选、丢包、前台和中继资源。`release292/gateway294.json` 中镜像标识与 `smoke292.json` 一致。测试结束后复查计划任务、采样器、端口和临时连接文件，结果见 `cleanup297.json`。

### WebRTC 合成负载

每个编码的独立窗口均超过 61 秒。分辨率变化及高刷负载按实际收到、解码、提交的速率记录。主机和主控的 CPU / GPU 列是稳态窗口内资源样本的均值，GPU 取每次采样最忙的引擎，单位为百分比。目标帧率由发送负载指定，显示器的实际刷新模式单独核验。

| 记录与负载        | 编码  | 接收 / 解码 / 呈现 fps | 载荷 Mbps | 采集至提交 P95 ms | 主机 CPU / GPU | 主控 CPU / GPU |
| ----------------- | ----- | ---------------------- | --------: | ----------------: | -------------- | -------------- |
| `qhd1` 1440p60    | H.264 | 54.22 / 54.21 / 51.49  |     12.34 |             79.42 | 17.1 / 47.2    | 2.8 / 8.6      |
| `qhd1` 1440p60    | H.265 | 40.01 / 39.99 / 39.99  |      4.64 |             82.13 | 17.1 / 50.2    | 2.6 / 3.0      |
| `uhd1` 2160p60    | H.264 | 26.78 / 26.77 / 26.77  |      7.55 |             96.50 | 24.2 / 45.1    | 3.2 / 9.7      |
| `uhd1` 2160p60    | H.265 | 19.39 / 19.37 / 19.36  |      4.68 |            110.33 | 27.5 / 43.4    | 5.1 / 2.8      |
| `hz90a` 1080p90   | H.264 | 81.21 / 81.14 / 49.74  |     12.10 |             67.42 | 15.4 / 52.1    | 2.4 / 8.1      |
| `hz90a` 1080p90   | H.265 | 69.63 / 69.58 / 51.02  |      7.03 |             70.86 | 26.4 / 55.4    | 3.5 / 3.1      |
| `hz120a` 1080p120 | H.264 | 87.92 / 87.89 / 49.57  |      7.78 |             67.76 | 22.6 / 48.4    | 2.9 / 8.4      |
| `hz120a` 1080p120 | H.265 | 58.27 / 58.24 / 52.44  |      3.56 |             76.66 | 20.2 / 45.3    | 2.2 / 2.2      |
| `hz144a` 1080p144 | H.264 | 65.96 / 65.94 / 52.39  |      5.36 |             73.42 | 缺测           | 缺测           |
| `hz144a` 1080p144 | H.265 | 58.77 / 58.73 / 53.60  |      3.98 |             74.69 | 缺测           | 缺测           |

`hz90a` 只有前置校时，延迟为单端点校正估计。`hz144a` 的资源采样晚于测试窗口，两端都没有可用的同期样本。帧率和载荷使用各自的媒体窗口。上述结果记录于接收暂停后的反馈筛选修复之前。

### Safari 模拟器验证

Apple M2 上的 Xcode 27.3 和 iOS 27.3（24C64）运行时提供独立的 iPhone、iPad 测试设备，浏览器为 Safari 27.3。生产 Web 构建通过本机 HTTP 入口加载，回环地址属于安全上下文；信令代理分别连接本机信令或隔离容器的 WSS。浏览器保留默认的 ICE 候选过滤和自动播放能力。Mac 被控使用 VideoToolbox，Windows 被控使用硬件编码，两者均为只读合成双屏测试入口。

以下各组均实际解码和呈现 1280×720 主屏，收到音频 RTP，再切至 320×240 区域并返回主屏。H.264 请求 60 fps、15 Mbps，H.265 请求 30 fps、8 Mbps。计数取首次主屏采样的累计值，各统计字段的更新时刻可以不同；这些短窗口不用于持续帧率验收。原始结果位于 `dual74/safari18/`。

| 被控与路径            | 浏览器 / 编码  | 解码 / 呈现帧 | 音频包 | 原始结果                         |
| --------------------- | -------------- | ------------: | -----: | -------------------------------- |
| Mac 本机 P2P          | iPhone / H.264 |     147 / 146 |    249 | `iphone-fixed-h264.json`         |
| Mac 本机 P2P          | iPhone / H.265 |       75 / 75 |    250 | `iphone-hevc30.json`             |
| Mac 本机 P2P          | iPad / H.264   |     152 / 151 |    260 | `ipad-h264.json`                 |
| Mac 本机 P2P          | iPad / H.265   |       75 / 75 |    250 | `ipad-hevc30.json`               |
| Windows 跨机 TURN UDP | iPhone / H.264 |       56 / 55 |    332 | `iphone-windows-turn.json`       |
| Windows 跨机 TURN UDP | iPhone / H.265 |       61 / 61 |    298 | `iphone-windows-hevc30.json`     |
| Windows 跨机 TURN UDP | iPad / H.264   |       72 / 72 |    294 | `ipad-windows-h264.json`         |
| Windows 跨机 TURN UDP | iPad / H.265   |       63 / 63 |    393 | `ipad-windows-hevc30.json`       |
| Windows 跨机 P2P      | iPhone / H.264 |       80 / 82 |    357 | `iphone-windows-p2p.json`        |
| Windows 跨机 P2P      | iPhone / H.265 |       33 / 33 |    411 | `iphone-windows-p2p-hevc30.json` |
| Windows 跨机 P2P      | iPad / H.264   |       46 / 46 |    448 | `ipad-windows-p2p-h264.json`     |
| Windows 跨机 P2P      | iPad / H.265   |       60 / 60 |    351 | `ipad-windows-p2p-hevc30.json`   |

Windows 跨机直连测试在临时 Compose 覆盖文件中只下发可达 IP 的 STUN 地址，不下发 TURN。四组均选中 `prflx ↔ host` 的 UDP 候选对，`relay=false`。STUN 负责地址发现，媒体直接在 Windows 与 Mac 上的 Safari 模拟器之间传输。中继组另行强制 `iceTransportPolicy=relay` 并断言选中 relay；产品 Web 主控沿用允许各类候选的默认策略。测试地址和强制路径只存在于临时运行器。

iPhone 指定 H.265、60 fps、15 Mbps 时，VideoToolbox 输出的 Level 123 超出 Safari 提供的 Level 93，界面返回具体原因。相同设置下自动模式回退至 H.264，解码 152 帧、呈现 151 帧并完成双向切屏。指定 H.265 改为 30 fps、8 Mbps 后成功。此结果保留编码能力校验，没有改写 SDP 或放宽 Level 门槛。见 `iphone-fixed-h265.json`、`iphone-auto.json` 和 `iphone-hevc30.json`。

iPhone、iPad 分别通过 14 项受控界面检查，包括 WASM 右修饰键映射、按下和释放、大小写与数字、中文组合期间禁止发送、提交文本只发送一次、剪贴板权限、HiDPI 请求及旧屏幕代次过滤。控制通道和帧通知由测试替身提供，组合事件由 DOM 注入，不作为真实系统键盘、触摸手势或远端输入注入的证据。iPhone 初次自动化点击没有产生表单提交，绘制同步后的再次点击成功；原因仍需在真机触摸回归中核查。见 `iphone-ui4.json`、`ipad-ui.json` 及保留的 `iphone-ui*.json` 失败记录。

首次 Windows 连接使用临时域名，原生被控端解析失败并出现 ICE 超时。改用可达 IP 的临时 ICE 配置后，中继和直连分别通过。Mac 跟随主控的初始输出为 1204×678，测试脚本原先固定期待 1280×720；显式请求分辨率后完成固定尺寸回归。信令、解码和脚本初始化的失败记录均保留。两套测试模拟器已关闭，临时驱动、前端和 Mac 信令进程已结束。回传证据包经 SHA-256 核对一致。

### Linux 跨机到移动 Safari

Ubuntu 24.04.5 测试机 `10.17.24.101` 配有 Intel UHD 770 和 NVIDIA RTX 5070 Ti。只读合成被控实际选择 `FFmpeg VA-API` 硬件编码；机器配有 NVIDIA 显卡不代表此组执行了 NVENC。Linux 验收入口和信令服务从与当前工作区一致的 346 项源码输入编译，上传后再次核对二进制 SHA-256。Safari 加载的生产 Web 构建与本机 `web/dist` 的四个文件逐项一致。原始记录位于 `dual74/linux19-safari/`，Linux 日志位于 `dual74/linux19-20-host/vnt040-linux19/`。

| 浏览器 / 编码  | 解码 / 呈现帧 | 音频包 | 原始结果                              |
| -------------- | ------------: | -----: | ------------------------------------- |
| iPhone / H.264 |     143 / 142 |    241 | `iphone-linux-p2p-h264.json`          |
| iPhone / H.265 |       75 / 74 |    249 | `iphone-linux-p2p-hevc30.json`        |
| iPad / H.264   |     169 / 169 |    283 | `ipad-linux-p2p-h264.json`            |
| iPad / H.265   |       64 / 64 |    215 | `ipad-linux-p2p-hevc30-explicit.json` |

四组均从 1280×720 切至 320×240 后返回主屏，选中 `prflx ↔ host` UDP 候选对，`relay=false`。临时信令不下发 TURN 或 STUN，媒体在 Linux 与 Mac 上的 Safari 模拟器之间直连。H.264 请求 60 fps、15 Mbps，H.265 请求 30 fps、8 Mbps；表中累计计数只证明短时媒体和切屏。

iPad 首次 H.265 窗口实际解码和呈现了区域画面，但脚本固定等待主屏而超时。`screens.rs` 的初始活动屏取首个就绪的采集后端，不能假定并发初始化一定先选主屏。后续运行器在媒体就绪后显式选择待验收的主屏，再核对双向切换；首次失败保留在 `ipad-linux-p2p-hevc30.json`。

当前 Web 构建在两套模拟器上各通过 14 项受控界面检查。iPhone 首次重建会话时 Safari 在配对阶段退出；重试后的组合期间提交断言将正常 `heartbeat` 误计为输入，改为只比较 `key` 和 `paste` 后通过。产品输入逻辑不变，原始失败与修正后的运行器均保留。见 `ipad-current-ui.json`、`iphone-current-ui-keys.json` 和 `ui-keys.py`。这些受控事件仍不替代真机系统输入法和触摸验证。

### Linux 到 Tabbit 的 1080p60 与切屏验证

主控测试机使用 `10.17.0.74`，浏览器为官网稳定版 Tabbit `2.2.29.0`；后续浏览器测试不使用 `10.17.0.73`。Linux 被控为 `10.17.24.101`，两种编码均实际选择 `FFmpeg VA-API`。被控与信令二进制的 SHA-256 和构建记录一致，346 项源码输入与当前工作区一致。74 上的生产 Web 构建四个文件逐项核对 SHA-256，与当前 `web/dist` 一致。以下使用只读合成画面，真实桌面采集和输入注入另测。

`dual74/tabbit74-evidence26.zip` 保存两种编码各自的持续窗口、逐帧回调、60 个完整的约一秒采样窗以及逐秒窗口焦点和活动标签记录。目标为 1920×1080、60 fps，H.264 预算 15 Mbps，H.265 预算 12 Mbps。两组所有样本均为已连接的 1080p，测试标签处于活动状态，所在窗口保持前台且未最小化。

| 编码  | 呈现窗口秒 | 平均呈现 fps | 最低采样窗 fps | 载荷 Mbps | RTT 峰值 ms | 收包至提交 P95 ms |
| ----- | ---------: | -----------: | -------------: | --------: | ----------: | ----------------: |
| H.264 |    60.0875 |        58.22 |          55.10 |     13.43 |           3 |             51.10 |
| H.265 |    60.0706 |        58.48 |          56.02 |     11.12 |           2 |             50.70 |

两组分别收到 6,010 个音频包，视频丢包均为零，选中 `host ↔ host` UDP 候选对且 `relay=false`。60 个采样窗分别至少交付 55、56 张，均未低于 55 fps。浏览器未提供 `captureTime`，表中延迟从收包算起，不能计为采集至呈现延迟或物理出光。Linux 原始日志和构建记录见 `dual74/tabbit74-linux26.zip`。

`dual74/tabbit74-evidence27.zip` 与 `dual74/tabbit74-linux27.zip` 保存独立双屏会话的运行器、原始结果和主机日志。H.264、H.265 各从 1920×1080 主屏切至 320×240 区域，再返回主屏；两次切换后均实际呈现超过 12 张新画面，加载锁解除，音频包持续增加，仍为前台 P2P。每次 `presented` 确认均对应当前修订号及其有效时间戳。最终结果分别为 `switch74-27b-h264.json` 和 `switch74-27b-hevc.json`。

首次 H.265 运行器只比较最后一条 `frame` 消息与确认的修订号，遗漏了随后携带相同画面时间戳的新修订 `screens` 消息，因此报错。修正后的运行器按当前修订号查询 `frame` 或带时间戳的 `screens`，与[网页媒体契约](../architecture/2026-12-28-webrtc.md)一致；产品代码不变，首次失败的 `switch74-27-hevc.json` 与两个版本的运行器均保留。断开清理脚本另因等待了错误的页面标题而超时；随后只读核对确认视频已移除、连接表单已返回、PeerConnection 已关闭，保留失败回执与核对结果。临时被控和信令进程均已退出，Tabbit 任务已正常结束。两个回传的 27 号证据归档均与构建端的 SHA-256 一致。

### 跨公网 TURN 丢包恢复

`10.17.0.74` 的 Tabbit 与 `10.17.24.101` 的只读合成被控经 `107.191.112.118` 的临时 coturn 4.6.3 中继连接。浏览器强制使用 relay，实际选中 `relay ↔ prflx` UDP 候选对，并收到 1920×1080 初帧及音频。运行文件取自已验证的 coturn 镜像，二进制和 44 项运行依赖逐项核对 SHA-256，以独立加载器在临时目录运行。临时凭据和有限端口范围与既有服务隔离。另一节点 `124.70.177.254` 的本机 STUN 应答正常、INPUT 策略为 ACCEPT，但从 101 访问测试 UDP、TCP 端口仍超时；该节点没有形成媒体验收窗口。

H.264 预算 15 Mbps，H.265 预算 12 Mbps，均保持 1080p60 请求。两种编码的约 20 秒复测均未持续出图。H.264 的完整接收帧数和呈现帧数没有增长，H.265 仅新增 14 张，结束时两组都显示等待新画面。相应窗口的 RTT 峰值为 397、418 ms，视频丢包统计分别增加 4,099、4,767，音频包仍增加 1,492、998。见 `watch74-28d-h264.json` 和 `watch74-28d-hevc.json`。首次 H.264 连接另出现“等待远端关键帧超时”。主机日志记录 15 次降码率引起的编码器重建，后续目标码率降至 250 kbps，仍未恢复持续呈现。现有记录没有确定恢复失败的根因。

浏览器原始结果、运行器和 Windows CPU / GPU 样本位于 `dual74/tabbit74-evidence28.zip`；Linux 的 RTP 时间戳、编码器重建及资源记录位于 `dual74/tabbit74-linux28.zip`；中继运行文件清单、日志和资源记录位于 `dual74/public-turn28-us.zip`；另一节点的尝试记录位于 `dual74/public-turn28-huawei.zip`。四个归档回传后均核对 SHA-256。资源样本保留各自的实际时段，不构成完整稳态窗口。此轮跨公网丢包恢复未通过，尚无 60 秒稳态或经校时的采集至呈现延迟结果。临时被控、信令、中继及资源采样进程均退出，带强制 relay 注入的测试页关闭，Tabbit 保留无测试注入的新页面。

补齐[RTX 发送协商及 NACK 辅助流重传](../architecture/2026-12-28-webrtc.md)后，相同三台端点、VA-API 编码器和原始请求预算重新测试。Windows 与 Linux 分别通过 11 项 WebRTC 测试；Windows Clippy 无警告。Linux 测试二进制 SHA-256 为 `c4832aa25c6d54bd18acd3aca66fa39e9b1be33495c063ee8d665314ef64e8a2`，348 项构建输入逐项对应当前工作区，信令程序和 74 的四项 Web 生产文件均再次校验哈希。

`dual74/rtx29/browser29.zip` 中的 `measure74-29-h264.json` 和 `measure74-29b-hevc.json` 各有 60 个完整采样窗、超过 60 秒的呈现回调跨度。所有媒体样本保持 1920×1080、已连接、前台可见，选中 UDP `relay ↔ prflx`。下表的实际载荷明显低于请求的 H.264 15 Mbps、H.265 12 Mbps，不能作为原定码率性能验收通过。

| 编码  | 呈现窗口秒 | 平均呈现 fps | 低于 55 fps 的窗口 | 载荷 Mbps | RTT 峰值 ms | RTX 收包 | 收包至提交 P95 ms |
| ----- | ---------: | -----------: | -----------------: | --------: | ----------: | -------: | ----------------: |
| H.264 |    60.0707 |        55.52 |                  7 |      0.29 |         477 |       80 |             56.20 |
| H.265 |    60.0874 |        55.94 |                  9 |      0.86 |         466 |      248 |             64.30 |

两组分别收到 6,004、6,006 个音频包，NACK 计数增加 81、231，丢包统计净增加 5、10。短测 `watch74-29-h264.json`、`watch74-29-hevc.json` 也记录实际 RTX 收包及继续呈现。这些证据证明原先缺失的 RTX 路径已经工作，且不再复现两组都停在等待新画面的状态；每窗交付率和码率仍不达标。主机继续因带宽估计重建编码器，H.264 曾降至 250 kbps。发送突发、估计恢复与公网可用带宽之间的关系仍待定位。

首次 H.265 长测跨过测试程序固定的 300 秒寿命，只形成 54.4234 秒的呈现跨度。连接结束后的统计计数清零使旧运行器产生负速率，该次 `measure74-29-hevc.json` 无效并保留；它不能计为产品提前断线。独立 29b 会话使用相同二进制重新完成窗口，运行器拒绝连接或计数提前结束的数据。两轮 Windows 资源采样器均未形成输出文件，不能声称这两轮已取得主控 CPU / GPU 证据。下列局域网复测单独使用修正后的采样器，不回填此前公网窗口。

Linux 的两轮资源及编码日志分别位于 `dual74/rtx29/linux29.zip`、`linux29b.zip`，中继日志及资源位于 `relay29.zip`。原始资源保留各自的实际时段；它们的全程均值不能直接代替媒体窗口均值。四个归档回传后逐一核对 SHA-256，汇总见 `dual74/rtx29/summary.json`。被控、信令、中继及采样进程均确认退出，Tabbit 任务结束，测试注入页面关闭。当前浏览器仍未提供 `captureTime`，表中仍是收包至提交延迟。

独立 UDP 对照使用相同的 101 到公网节点方向，1150 字节数据报、每阶段 5 秒，阶段之间间隔 2 秒。`dual74/rtx29/capacity31-results.json` 记录交错顺序：3 Mbps 均匀、12 Mbps 均匀、3 Mbps 均匀、5 Mbps 按帧集中、8 Mbps 均匀、3 Mbps 按帧集中、12 Mbps 按帧集中、5 Mbps 均匀。三个 3 Mbps 阶段均为零丢包，8 Mbps 丢包 0.092%，12 Mbps 的均匀与集中组分别丢包 76.91%、84.25%；最后 5 Mbps 均匀组丢包 9.50%。接收端同期 UDP `RcvbufErrors`、`InErrors` 均为零。该路径的损失不能只用按帧集中发包解释，限速或丢弃的位置仍未确定，不能据此声称原定码率通过。运行器保留于 `capacity31-{client,server}.py`，有限寿命的临时接收进程已确认退出。

### 公网中继双编码的采集至提交与资源计时

第 339、340、345 轮均从 Linux 101 向 Windows 74 的前台 Tabbit 发送 1080p60 画面。H.264 自动回退，使用 x264，网页请求上限 15 Mbps。H.265 优先，使用 VA-API，请求 12 Mbps。浏览器选中 `relay ↔ prflx`、UDP，按上报样本首末时间和呈现计数计算整窗帧率。下表的低帧秒和零帧秒按前 60 个完整秒统计。每轮均通过网页选屏、切回和信令重连，另取恢复后的两次快照计算新呈现数和 Opus 包增量。

| 轮次与编码 | 统计秒数 | 呈现 fps | 低于 55 张 / 零帧秒数 | 视频载荷 Mbps | 视频净丢包 / 冻结 | RTT 峰值 ms | 重连新增画面 / 音频包 | 采集至提交 P95 / P99 ms |
| ---------- | -------: | -------: | --------------------: | ------------: | ----------------: | ----------: | --------------------: | ----------------------: |
| 339 H.264  |   68.005 |   10.896 |               50 / 44 |         6.253 |        10,698 / 5 |         391 |                1 / 17 |       240.595 / 290.522 |
| 339 H.265  |   61.546 |   54.626 |                 5 / 1 |         1.571 |           138 / 2 |         395 |               0 / 217 |       265.279 / 268.781 |
| 340 H.264  |   60.189 |   50.607 |                11 / 5 |         5.132 |         1,296 / 4 |         397 |              69 / 195 |       248.484 / 251.644 |
| 340 H.265  |   61.757 |   47.233 |                13 / 9 |         2.494 |         4,142 / 3 |         413 |               0 / 206 |       266.647 / 269.402 |
| 345 H.264  |   60.047 |   57.805 |                 2 / 0 |         4.719 |             2 / 2 |         417 |             208 / 350 |       263.454 / 266.836 |
| 345 H.265  |   60.016 |   55.685 |                11 / 0 |         3.750 |            12 / 9 |         388 |             210 / 350 |       254.417 / 257.601 |

第 339 轮给被控独立副本增加反馈日志。H.264 在窗口内发出 68 次网络报告，最后 52.999 秒没有新帧回调。`trace-h264tab339.json` 记录第 25 秒起约五秒内的 5 个丢包报告，丢包率为 146、184、154、154、162‰。同期收到 1,211 条相同的 11,563 kbps REMB。每个丢包报告都把预算降至 9,250 kbps，随后又被下一条估计抬高。日志中的 RTCP 收包时间精确到秒，同秒事件按记录顺序回放。`replay341.json` 核对从第一条预算消息起前 70 秒的 12,327 次状态更新，旧实现全部复现。第 340 轮在同样输入下能连续收缩。回放固定输入以检查计算，编码器和浏览器的实际响应另由表中各轮实测。

第 340 轮只保留降幅，恢复后 H.265 仍停在加载。第 345 轮增加长往返链路的慢启动，两组各有 117 次系统前台和 62 次窗口焦点采样，重连后均有画面和声音增量。原始统计中 H.264 第 9、10 秒少于 55 张，H.265 共 11 个低帧秒，两组均没有零帧整秒。H.265 末尾相邻两次快照只隔 0.3 ms，呈现计数相同，因此要求每次快照均递增的 `steadyFunctional` 为假。按 H.264、H.265 顺序，Linux CPU / GPU 分别为 4.34% / 8.12%、1.40% / 23.76%，Windows 为 7.84% / 14.63%、6.97% / 15.66%。H.264 的 NACK 和重传收包分别增加 9,797、12,364 次，H.265 分别增加 748、773 次。两组都低于请求码率，公网带宽和丢包随时间变化。详见 `tab339.json`、`tab340.json`、`tab345.json` 及各自的 `rate` 记录。[发送端恢复策略](../architecture/2026-12-28-webrtc.md)

三次临时中继均检查 45 个运行文件，使用独立目录、一次性配置和 UID 65534。每次日志各有 18 条包含对端字样的错误记录，两端实际使用的公网 UDP 候选对在浏览器逐次取样。`relay339.zip`、`relay340.zip`、`relay345.zip` 保存资源、退出和释放监听的证据。临时配置、凭据、原始中继日志和专用进程已回收。Windows 74 和 Linux 101 的任务、进程和端口状态分别见 `cleanup339.json`、`cleanup340.json`、`cleanup345.json`。

第 336 轮沿用第 326 轮的网页、合成被控和编码器。Windows 74 的前台 Tabbit 强制 TURN，Linux 101 负责信令、被控和校时。公网测试机复用原有 coturn 4.6.3 运行文件，核对 45 项摘要后以 UID 65534 启动临时 UDP 中继。选中候选对为 `relay ↔ prflx`，`relayProtocol` 为 `udp`。两组均实际解码、切屏往返并恢复信令，重连后的两次采样之间音频包分别增加 193、343 个，呈现计数停在原值。两组持续播放都未通过。

H.264 采样持续 68.014 秒，帧回调仅跨 11.228 秒。首版分析在连续样本没有新增完整帧时停止。复算改为使用首末统计的实际间隔，将最后 56.781 秒没有新画面的时间计入分母。以采样起点划分前 60 个整秒，按回调时刻统计 `presentedFrames` 增量，无回调的整秒记零。H.265 另有 5 次窗口内采样显示正在加载，恢复后的两次观察都在加载。采集至提交分位数只统计能匹配到的帧回调，须结合停顿和整窗交付率判断。详见 `tab336.json` 和 `rate336.json`。

第 338 轮在同一条公网路径上用网页的码率输入框选择 3 Mbps。浏览器监测脚本记录两组各发出 60 次网络反馈，切屏后能回到主屏，信令恢复后的两次采样之间分别新增 205、206 张呈现画面，音频包各新增 351 个。H.264 在第 23、24 秒低于 55 张，最低 24 张，冻结计数增加 2。H.265 每个整秒至少 55 张，实际视频载荷 3.120 Mbps。`tab338.json`、`rate338.json` 对应低码率对照，保留第 336 轮的高码率失败。两轮间公网可用带宽没有固定，单次对照只能说明各自窗口的实际表现。

| 编码与设置    | 统计秒数 | 整窗 fps | 低于 55 张 / 零帧秒数 | 实收 Mbps | 视频净丢包 / NACK / RTX 收包 | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ------------- | -------: | -------: | --------------------: | --------: | ---------------------------: | ----------: | ----------------------: | ----------------: | ------------------: |
| H.264 15 Mbps |   68.014 |    9.425 |               50 / 48 |     6.298 |      10,210 / 14,680 / 1,154 |         400 |       247.647 / 248.972 |       6.40 / 7.81 |        6.28 / 10.78 |
| H.265 12 Mbps |   60.785 |   51.970 |                 7 / 4 |     2.534 |        2,716 / 1,873 / 1,484 |         398 |       266.595 / 270.094 |      1.89 / 24.30 |        6.77 / 14.54 |
| H.264 3 Mbps  |   60.049 |   57.937 |                 2 / 0 |     2.596 |                4 / 728 / 738 |         385 |       244.393 / 247.141 |       5.43 / 8.17 |        7.28 / 14.87 |
| H.265 3 Mbps  |   60.037 |   58.414 |                 0 / 0 |     3.120 |                0 / 699 / 738 |         380 |       256.059 / 258.178 |      1.80 / 24.08 |        6.91 / 15.70 |

两次中继都配置了私网对端限制。两轮日志各统计到 18 行含 `error:`，第 338 轮都匹配对端相关文本，同时记录了 10 次成功分配。原始中继日志随临时配置销毁，归档只保留计数和资源样本。`relay336.zip`、`relay338.zip` 记录两个进程正常退出并释放监听，`cleanup336.json`、`cleanup338.json` 核对两端任务、进程、临时凭据和端口。

Windows 74 的 Tabbit、Linux 101 的 VA-API 合成被控和同一公网 coturn 节点使用 `dual74/rtx29/wan205/` 的测试包。第 205 轮固定预热五秒，两组均未通过起始检查，原始失败保留在 `205/browser205.zip`。第 206 轮每秒读取画面和 ICE 统计，等待中继路径已选定、1080p 画面就绪且连续四次呈现计数增加，预热分别用了 11 和 12 秒，其中各有 6 次仍在等待画面。预热结束后单独测量 60 个完整窗口。

两组全部媒体采样均为 UDP `relay ↔ prflx`，浏览器和 Linux 被控间的信令及校时通过局域网完成。两端各自采样，主机生成 163 个媒体时钟对照点，读取跨度最大 6 µs。窗口前后各取 32 个往返样本，分别以其中 31、28 个往返最多 2 ms 的时钟差中位数插值。以发送端 RTP 时间戳匹配浏览器提交回调，共 6,795 个回调全部匹配。两组各 60 次检查均为当前标签活动、页面可见且有焦点、浏览器窗口处于后台。

| 编码  | 呈现秒数 | 平均 / 最低窗 fps | 低于 55 的窗数 | 预算 / 载荷 Mbps | RTT 峰值 ms | 收包至提交 P95 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | -------: | ----------------: | -------------: | ---------------: | ----------: | ----------------: | ----------------------: | ----------------: | ------------------: |
| H.264 |  60.0706 |      56.73 / 5.77 |              4 |        15 / 0.46 |         405 |             51.90 |         260.63 / 266.69 |      1.64 / 20.08 |        7.29 / 14.43 |
| H.265 |  60.0709 |     58.45 / 56.03 |              0 |        12 / 1.01 |         389 |             50.50 |         247.87 / 250.70 |      1.67 / 23.45 |        6.79 / 14.93 |

H.264 的 NACK 和重传收包分别增加 46 和 82，净丢包增加 10，最长呈现回调间隔 399.9 ms。H.265 三项增量均为零。被控端调整编码器时，H.264 目标码率最低为 407 kbps，H.265 最低为 936 kbps。两组实际码率都低于计划范围。按下节资源口径，Windows 采样各 60 和 61 份，Linux 每组 60 份 CPU、59 份 GPU。

`206/hashes.json` 记录浏览器、被控端和中继归档的 SHA-256。运行 `python summarize.py 206 <浏览器归档摘要> <Linux 归档摘要>` 可复核链路、有效窗口、采集时间与资源对齐。Windows 的 Node 启动器可能派生另一层进程，第 205 轮结束后发现回环监听仍在，核对命令、父子关系和端口后结束该实例。第 206 轮直接启动实际 Node 运行文件。两轮已核对浏览器任务结束、采样器退出、测试端口释放和临时凭据清理。

### RTX 修复后的局域网与资源复测

74 的 Tabbit 2.2.29.0 与 101 的 VA-API 合成被控使用上述 RTX 修复后的二进制；哈希与 29 号构建一致。`dual74/rtx29/browser31.zip`、`linux31-evidence.zip` 和 `summary31.json` 保存原始数据与汇总。H.264 请求 15 Mbps，H.265 请求 12 Mbps，分辨率均为 1920×1080、目标 60 fps。两种编码分别形成 60 个完整采样窗，所有样本保持已连接、前台可见，选中 `host ↔ host` UDP，零视频丢包，音频包持续增加。

| 编码  | 呈现窗口秒 | 平均呈现 fps | 最低采样窗 fps | 载荷 Mbps | RTT 峰值 ms | 收包至提交 P95 / P99 ms |
| ----- | ---------: | -----------: | -------------: | --------: | ----------: | ----------------------: |
| H.264 |    60.0707 |        58.71 |          56.02 |     15.02 |           2 |           47.30 / 51.50 |
| H.265 |    60.0540 |        58.56 |          55.03 |     12.03 |           5 |           50.00 / 53.20 |

两组的 60 个采样窗均达到至少 55 帧且不低于 55 fps，满足此组局域网浏览器持续交付门槛。浏览器没有提供 `captureTime`，不能将收包至提交延迟改称采集至呈现或物理出光。原生 QUIC 和跨公网结果仍按各自独立窗口判断。

资源采样以 JSONL 逐条刷新到文件，先经 5 秒烟测确认能写出 CPU 与 GPU。Windows 采样器与浏览器运行器处于同一存活的远程执行会话；采样子进程以隐藏窗口启动，运行器结束前发停止信号并等待成功退出，避免依赖远程会话结束后仍存活的子进程。传给 Tabbit CLI 的脚本使用 UTF-8 字节流，防止中文定位字符串被系统默认编码破坏。运行器的早期编码失败与将 HEVC 误写为无效选项值的失败均保留在 `browser30.zip`；其中独立的 H.264、H.265 成功窗口不与失败窗口拼接。

下表 CPU 是相关进程总 CPU 时间按逻辑处理器数归一后的均值，Linux 为 28 个、Windows 为 8 个。Linux GPU 取设备最忙引擎，Windows GPU 取当前 Tabbit 进程中最忙引擎；两列覆盖范围不同。每组 Windows 资源有 59–60 个样本，Linux CPU 有 60 个、GPU 有 59–60 个，采样全程包围各自的媒体窗口。资源窗口使用后置最小 RTT 校时及 GPU 累计采样时长进行秒级对齐，不作为延迟测量依据。

| 编码  | Linux 被控 CPU / GPU % | Windows 主控 CPU / GPU % |
| ----- | ---------------------: | -----------------------: |
| H.264 |           1.69 / 20.40 |             8.49 / 11.03 |
| H.265 |           1.77 / 31.20 |             8.34 / 10.46 |

所有原始归档回传后核对 SHA-256。测试媒体、信令、Linux GPU 采样进程均已退出，Windows 采样器退出码为 0，Tabbit 任务已结束并保留未连接页面。短时钟探测使用独立端口和有限寿命，与产品服务分开。

### Tabbit 的 144 fps 发送负载和窗口焦点

Windows 测试机 74 的 UHD 630 报告当前 1920×1080、60 Hz，最高 60 Hz。Tabbit 2.2.29.0 请求 144 fps，Linux 测试机 101 使用 VA-API 合成画面。H.264 预算为 15 Mbps，H.265 为 12 Mbps。两轮共四个独立窗口均超过 60 秒，选中 UDP `host ↔ host`，分辨率全程为 1920×1080，视频丢包增量为零。CPU 和 GPU 使用上节的采样口径。各窗口有 60–61 份 Windows 样本、60 份 Linux CPU 样本和 59–60 份 Linux GPU 样本。

| 运行与编码 |  接收 / 解码 / 提交 fps | 载荷 Mbps | RTT 峰值 ms | 收包至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ---------- | ----------------------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| 200 H.264  | 136.01 / 136.01 / 59.55 |     13.71 |           1 |             41.7 / 45.8 |      2.45 / 29.68 |        9.21 / 29.32 |
| 200 H.265  | 124.89 / 124.84 / 57.37 |      9.36 |           2 |             55.0 / 60.2 |      2.52 / 48.46 |        7.39 / 29.75 |
| 201 H.264  | 135.60 / 135.55 / 59.40 |     13.08 |           2 |             49.7 / 55.7 |      2.47 / 29.88 |        8.62 / 27.68 |
| 201 H.265  | 125.95 / 125.88 / 57.67 |      9.07 |           3 |             57.7 / 63.4 |      2.54 / 48.68 |        8.01 / 30.77 |

第 200 轮的设备注册与进程启动相隔 113.63 ms，无法据此确定媒体时钟零点。第 201 轮加入 158 个媒体时钟对照点，单次读取跨度最大 1 µs。两机各窗口前后各取 32 个时钟样本，以往返不超过 2 ms 的偏移中位数线性插值。H.264 的 3,521 和 H.265 的 3,449 次呈现回调全部唯一匹配发送端 RTP 时间戳，采集至浏览器提交 P95 / P99 分别为 61.10 / 67.26 ms 和 70.86 / 76.32 ms。计时取两机时钟校正后的估计值。

第 200 轮只检查页面焦点。第 201 轮每种编码另查 60 次原生浏览器窗口，测试标签一直活动，页面报告可见且有焦点，但所在窗口均未获得前台焦点。因此两轮都只计作高帧率负载测量，不能计入前台或实体高刷验收。原始归档及 `summary.json` 分别位于 `dual74/rtx29/fps200/` 和 `fps201/`，`summarize-fps.py` 复核哈希、计数、时钟和窗口。两端被控、信令、时钟服务、资源采样进程和 Tabbit 测试任务均结束，临时连接文件已清理。

第 298 轮在 Windows 74 用 Tabbit 2.2.29.0 前台播放，分别指定 H.264 和 H.265，启用 Opus，Linux 101 使用 VA-API 和交付包中的信令程序。两组 SDP 前的配置请求与被控首次主屏流均记录 1920×1080、144 fps。各有 117 个 Windows 前台样本和 62 次浏览器焦点检查，全部命中测试窗口。测量期间的显示适配器查询均返回 UHD 630 当前与最高刷新率 60 Hz。

| 编码  | 窗口秒数 |  接收 / 解码 / 提交 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | -------: | ----------------------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| H.264 |  60.0207 | 136.41 / 136.36 / 59.08 |     14.05 |           3 |           82.23 / 88.74 |      2.49 / 29.29 |        8.80 / 27.79 |
| H.265 |  60.0372 | 125.22 / 125.19 / 57.36 |      9.16 |           2 |           72.35 / 77.57 |      2.57 / 49.05 |        7.76 / 29.97 |

两组均为 UDP 直连，匹配到 3,485 和 3,386 次提交回调，最低分段均为 56 张。浏览器丢帧分别增加 4,637 和 4,071，音视频丢包、视频冻结、NACK 和 PLI 增量均为零。两次切屏和中断信令后的音视频恢复均通过。Windows 资源样本分别为 56、60 个，最长相邻间隔为 5.856、1.025 秒，均值按实际样本计算。前台采样使用独立进程。高帧率解码和 60 Hz 输出下的提交速率分别计量，实体高刷显示仍待测。

`dual74/qa212/hw224/audit299.zip` 汇总第 297 轮的容器、局域网中继、前期交付记录和本次前台复测。解包后在具有 Python 3 和 Node.js 24 的 Linux 环境运行 `python3 audit299.py /path/to/vnt-remote-0.4.0-delivery.zip`，可复核各项摘要并重算浏览器、键盘和资源数据。`screens298.json` 保存刷新率查询，`tab298.json` 保存逐秒窗口，`cleanup298.json` 记录两端进程、计划任务、端口和临时文件检查。

### 交付网页的 90、120 和 144 fps 请求

第 380 至 382 轮分别请求 90、120、144 fps。两种编码均由 Linux 101 的 VA-API 输出，Windows 74 前台 Tabbit 选中 UDP 直连。主屏 1920×1080，H.264 请求 15 Mbps，H.265 请求 12 Mbps。六组各持续 60 秒以上，逐组核对 offer、被控首流参数、117 次系统前台采样和 62 次浏览器焦点检查。显示器当前和最高刷新率均为 60 Hz。

| 轮次及请求 fps | 编码  |  解码 / 提交 fps | 实收 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % | 丢弃帧 |
| -------------- | ----- | ---------------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: | -----: |
| 380，90        | H.264 |  89.974 / 57.513 |    15.003 |           4 |         59.539 / 62.252 |      1.70 / 26.43 |        7.77 / 18.95 |  1,947 |
| 380，90        | H.265 |  89.872 / 57.563 |    12.020 |           3 |         60.622 / 63.739 |      1.71 / 37.10 |        7.31 / 18.77 |  1,941 |
| 381，120       | H.264 | 118.893 / 56.415 |    14.880 |           2 |         60.307 / 62.425 |      2.07 / 28.28 |        8.23 / 25.00 |  3,753 |
| 381，120       | H.265 | 117.713 / 56.063 |    11.758 |           2 |         58.810 / 60.375 |      2.15 / 46.68 |        7.63 / 25.62 |  3,699 |
| 382，144       | H.264 | 136.167 / 59.113 |    14.107 |           2 |         82.878 / 88.610 |      2.27 / 29.58 |        8.13 / 27.89 |  4,628 |
| 382，144       | H.265 | 125.923 / 57.430 |    10.379 |           2 |         73.155 / 79.067 |      2.34 / 49.04 |        7.90 / 29.10 |  4,112 |

六组的视频冻结、音视频净丢包增量均为零，均完成带声播放、选屏往返与断信令恢复。第 381、382 轮 H.265 最低整秒均提交 54 张。客户端资源样本每组 56 至 61 个，CPU 和 GPU 按实际采样均值记录。六组共 20,530 次提交回调分别匹配了发送端采集记录。显示器高刷新率下的持续呈现和实体出光另验。

### 浏览器数据通道中断与恢复

旧网页在 Tabbit 仅关闭移动通道后继续播放，8.780 秒时通道仍关闭。修复后，Linux 101 的合成双屏向 Windows 74 传送 H.264、H.265。分别在关闭移动通道后 2.843、2.666 秒采样，已恢复两个通道和音视频。随后切屏往返，再单独断开信令，两组都记录到一次初始验证和两次恢复。`channel307.json` 保留了对照和丢弃的首轮 X11 样本。该轮测试工具把可控制会话按只读校验，修正断言后另测。[连接状态与首帧](../architecture/2026-12-28-webrtc.md)

Linux 101 的独立 Xvfb `:306` 使用 VA-API 编码 1280×720、30 fps。Tabbit 按住鼠标左键和 B 键时，H.264 关闭移动通道，H.265 关闭控制通道。分别在 10、9 ms 时观察到输入暂停，2,223、2,185 ms 时观察到恢复。X11 在重连前收到释放，恢复后移动到 (649,429) 时按钮及修饰键状态为零，随后在 (480,260) 点击并按 C 键。每组六条键盘事件和六条按钮事件均成对闭合。`cleanup307.json` 记录任务、端口和临时文件回收。

Mac 46 上用 Xcode 27.3 的 iPhone 和 iPad 模拟器运行 Safari 27.3，连接同机 VideoToolbox 被控。`safari309.zip` 中七项构建输入和四个网页文件与第 305 轮交付一致。H.264 关闭移动通道，H.265 关闭控制通道。iPhone 首次观察到恢复分别用时 1,809、1,312 ms，iPad 为 1,695、1,741 ms。两台模拟器在恢复后约 1.6 秒的窗口内分别新增 49、48 张呈现画面，Opus 包计数持续增长，均从 1280×720 切至 320×240 再返回。测试结束后两台模拟器恢复关闭状态。

Linux 100 上 Android 16 x86_64 模拟器的 Chrome 133 只报告 H.264 接收能力，自动模式选中 H.264。第一轮关闭移动通道，静音时观察到 Opus 包增长。第二轮通过界面启用声音后关闭控制通道，恢复后 1.93 秒内新增 57 张解码和呈现画面、191 个 Opus 包，播放采样增加 91,680，音频能量增加 0.019477。两轮均切屏往返。`mobile312.json` 汇总这六组移动浏览器记录，时间以首次通过检查的采样点为准。专用模拟器、ADB 转发、临时镜像和测试服务已清理。

### 通道修复后的前台直连

第 304 轮由 Linux 101 发送合成双屏，Windows 74 前台 Tabbit 2.2.29.0 使用交付网页。每组 117 次系统前台和 62 次浏览器检查均命中，Opus 播放、切屏往返和信令恢复通过，净音视频丢包和冻结增量为零。`tab304.json` 记录逐秒提交，两组最慢分段分别为 56 张、56.022 fps 和 55 张、55.033 fps。采集至提交按浏览器回调计算。

| 编码及路径           | 窗口秒数 | 呈现 fps | 载荷 Mbps | RTT 峰值 ms | 回调数 | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| -------------------- | -------: | -------: | --------: | ----------: | -----: | ----------------------: | ----------------: | ------------------: |
| 自动回退 H.264，x264 |   60.037 |   58.514 |    12.876 |           3 |  3,492 |         57.667 / 60.572 |       6.53 / 8.68 |        7.81 / 14.78 |
| 优先 H.265，VA-API   |   60.021 |   58.213 |    12.027 |           2 |  3,470 |         63.696 / 66.404 |      1.96 / 31.78 |        6.98 / 14.77 |

### 前台长连接与码率

第 310 轮沿用第 304 轮的交付网页、合成被控、1080p60 与前台窗口。每组 91 次浏览器检查和连续的系统前台检查全部命中。`soak310.json` 按连续 10 秒分段，`rate310.json` 按接收字节增量和实际时长算载荷。两端时钟在测试前后各取 32 个探测，按 RTT 不超过 2 ms 的中位偏移插值。结束后切屏和信令恢复均通过。

| 编码  |    秒数 |   接收 / 解码 / 呈现 fps | 最慢十秒 fps | 载荷 Mbps | 低于下限的分段 | RTT 峰值 ms | 系统前台样本 | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | ------: | -----------------------: | -----------: | --------: | -------------: | ----------: | -----------: | ----------------: | ------------------: |
| H.264 | 900.702 | 60.000 / 59.999 / 58.648 |       56.665 |     4.822 |        67 / 90 |           3 |        1,757 |       5.90 / 8.09 |        6.92 / 15.39 |
| H.265 | 900.696 | 59.988 / 59.985 / 58.751 |       56.942 |     7.394 |        72 / 90 |           4 |        1,758 |      1.91 / 25.33 |        7.08 / 14.85 |

两轮净音视频丢包、冻结、NACK、PLI 增量均为零，浏览器丢帧分别增加 1,216 和 1,111。Opus 各增加 90,070、90,069 个包。帧率和 RTT 达标，平均载荷均低于计划下限。被控记录的调整原因均为传输预算收缩。H.264 经过 15 次调整，从 15,000 降到 250 kbps，末段实收 0.183 Mbps。H.265 在约第 31.6、73.7、74.7、186.8 秒重建编码器，从 12,000 逐步降到 10,051、8,539、8,039、6,912 kbps。最后 11 分钟实收 6.928 Mbps。该版网页只向被控报告包丢失率，编码器恢复需要连续收到有效的收帧和往返时间反馈。[反馈处理](../../../../crates/vnt-webrtc/src/peer.rs) · [发送端恢复条件](../../../../crates/vnt-host/src/server/congestion/adaptive.rs)

第 308 轮首次等待约 200 秒后浏览器仍在执行。测试工具提前结束等待，留下的专用标签经核对后关闭。第 310 轮按同一请求持续读取状态，保留两组完整窗口。`cleanup310.json` 记录三轮计划任务、进程、端口和临时连接信息的清理结果。

`dual74/qa212/hw224/audit313.zip` 汇总交付复核、通道中断、移动浏览器、两档时长的直连窗口及前次 `audit299.zip`。在有 Python 3 和 Node.js 24 的 Linux 环境解包后运行 `python3 audit313.py /path/to/vnt-remote-0.4.0-delivery.zip`，核验第 305 轮交付并重算测量结果。

### 浏览器带宽反馈与画质恢复

第 314 轮在 Linux 100 的独立副本重放相同的预算上调序列。初始 6,912 kbps，仅发送传输预算时目标停在 6,912 kbps，加入有效的收帧与 RTT 样本后目标回到 12,000 kbps。首次编译缺少 `xcb.h`，补上系统 XCB 头文件目录后通过。第 316 轮只补接收反馈，Tabbit 的 H.264 前台窗口持续 900.653 秒，呈现 58.45 fps，实际载荷 9.776 Mbps。共调整 217 次，其中 104 次为恢复。新鲜的 REMB 与每秒增加的 250 kbps 交替改变预算。第 317 轮限制探测时机并合并小幅上调。[反馈决策](../architecture/2026-12-28-webrtc.md)

第 318 轮从 Linux 101 向 Windows 74 的前台 Tabbit 直连。每组 117 次系统前台和 62 次浏览器检查均通过，净音视频丢包、冻结增量均为零，切屏往返、断信令和有声恢复通过。H.265 在第 46 秒仅呈现 53 张，低于逐秒对照值。按两端时钟校正，VA-API 在第 45.626 秒重建，目标从 12,000 降到 10,109 kbps。`tab318.json` 记录各段帧数和时长，`rate318.json` 对齐重建时刻。第 315 轮的测试工具仍核对旧首页摘要，在初始化浏览器前退出。随后按新首页摘要重新校验。

| 编码  |   秒数 | 呈现 fps | 最低分段 fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | -----: | -------: | -----------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| H.264 | 60.004 |   58.396 |       56.022 |    13.706 |           2 |         66.707 / 68.742 |       6.70 / 8.62 |        7.99 / 14.70 |
| H.265 | 60.021 |   58.463 |       53.011 |    11.363 |           2 |         70.963 / 73.320 |      1.98 / 30.52 |        7.61 / 14.93 |

第 317 轮与第 318 轮使用同一份被控程序和交付网页。`soak317.json` 记录 15 分钟直连窗口，`rate317.json` 对齐编码目标和接收载荷。两组各有 91 次网页可见与焦点检查，系统前台样本全部命中。净音视频丢包、冻结、NACK 和 PLI 增量均为零，浏览器丢帧分别增加 1,321、1,405 张。两组均在采样后切到 320×240 再返回 1920×1080，断开信令后通过会话恢复继续播放。

| 编码  |    秒数 |   接收 / 解码 / 呈现 fps | 最慢十秒 fps | 载荷 Mbps | 低于下限的分段 | RTT 峰值 ms | 系统前台样本 | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | ------: | -----------------------: | -----------: | --------: | -------------: | ----------: | -----------: | ----------------: | ------------------: |
| H.264 | 900.643 | 59.999 / 59.997 / 58.530 |       56.737 |     8.303 |        64 / 90 |           3 |        1,756 |       6.22 / 8.47 |        7.34 / 14.79 |
| H.265 | 900.698 | 59.919 / 59.917 / 58.357 |       55.864 |    10.751 |         0 / 90 |           2 |        1,757 |      1.69 / 28.55 |        7.12 / 14.74 |

H.264 的 x264 目标调整降至 77 次，含 21 次收缩、56 次恢复。最低目标 438 kbps，结束时为 751 kbps，最后 11 分钟实收 6.555 Mbps。平均载荷仍低于 12 Mbps。H.265 的 VA-API 重建 28 次，含 9 次收缩、19 次恢复，最低目标 7,668 kbps，最后回到 12,000 kbps。全部十秒分段实收均落在 8–15 Mbps。十秒分段反映长连接趋势，单秒波动另见第 318 轮。

Mac 46 重新编译合成被控和信令后，首轮 iPhone 模拟器的 H.265 先显示 320×240 区域。画面仍在推进，工具只等主屏尺寸，25 秒后超时。第二轮遇到区域先就绪时通过网页选回 1280×720。iPad 的 H.265 实际走过这一分支。按 H.264、H.265 的顺序，iPhone 在关闭数据通道后 1,873、1,741 ms 观察到恢复，iPad 为 1,781、1,889 ms。四组均有 Opus 包和呈现增量，且能切换区域后返回。

Linux 100 的 Android 16 x86_64 模拟器使用 Chrome 133，H.264 自动模式分别中断移动、控制通道。首次未找到嵌入页音频按钮，停在静音等待。复测时从页面上核对按钮文案和坐标，结合浏览器工具栏位置点按，另一轮通过 UIAutomator 的按钮范围点按。两组恢复后均新增 57 张呈现画面和 91,680 个播放采样，Opus 包分别增加 190、191 个。`mobile322.json` 保留两组有声窗口和四组移动 Safari 结果。测试结束后，两个 Apple 模拟器恢复关闭，Android 专用模拟器、ADB、镜像和临时数据已清理。

`dual74/qa212/hw224/audit324.zip` 含第 320 轮交付核对、三端 SDK、容器验证、原生可见窗口、浏览器双编码、移动端恢复和前次 `audit313.zip` 的证据。解开复算包，在有 Python 3 和 Node.js 24 的 Linux 环境运行 `python3 audit324.py /path/to/vnt-remote-0.4.0-delivery.zip`。脚本核对交付摘要和包内校验和，从采样原件复算六个原生窗口、两组短测、三组长测和六组移动端恢复。`cleanup324.json` 记录两端任务、临时配置、进程和端口的回收。Windows 有一个进程号在原窗口结束 44 分钟后被重新分配，以启动时间核对归属。

### 浏览器切屏遇到编码器重建

Linux 101 的被控端和 Windows 74 前台 Tabbit 通过可靠通道选屏。第 364 轮公网 H.265 的 60.053 秒窗口呈现 58.681 fps，冻结为零。随后点击 320×240 区域，29 秒后仍显示 1920×1080，期间多呈现 1,723 张原屏画面。被控端在点击附近重建了编码器。该轮缺少控制消息记录，只能确认症状和时间。第 368、369 轮用同一段探针隔离修订冲突，在首次选屏时向被控端报告一次 120‰ 丢包，将这条请求推迟到收到新屏幕状态时再发。探针最长等待 3.5 秒，记录修订号、目标、活动屏和首帧回执。

- 第 368 轮旧网页选屏时修订号为 8，52 ms 后已变为 9。主机丢弃旧请求，110 ms 时网页确认了原屏画面。29 秒等待超时。
- 第 369 轮同一 H.265 请求在 40 ms 时收到修订号 9，网页按新修订号重发。41 ms 时目标屏生效，110 ms 时网页按修订号 12 确认首帧。中途没有确认原屏。H.264 使用 x264，3.5 秒内修订号维持为 8，延迟发送一次后完成切屏。两组均切回主屏，主动中断信令后恢复有声播放。
- 第 370、372 轮按正反顺序各执行一次正常直连。H.264 由自动模式回退，H.265 走 VA-API。每个窗口有 117 次系统前台检查和 62 次浏览器焦点检查。所有 240 个逐秒分段的呈现张数和按分段实际时长换算的 fps 均达到 55。第 372 轮 H.265 的第 24 个采样间隔视频丢包计数增加 7，窗口共收到 7 个重传包，冻结计数和音频丢包增量均为零。四组断信令后各增加 202 至 209 张画面、350 或 351 个 Opus 包。

| 窗口      |   秒数 | 呈现 fps | 最低整秒张数 | 实收 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| --------- | -----: | -------: | -----------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| 370 H.264 | 60.004 |   59.096 |           56 |    13.732 |           3 |         55.561 / 57.662 |       4.85 / 9.00 |        7.92 / 14.79 |
| 370 H.265 | 60.004 |   58.663 |           55 |    12.001 |           2 |         62.680 / 64.905 |      1.41 / 31.42 |        7.58 / 14.67 |
| 372 H.265 | 60.021 |   58.430 |           55 |    12.031 |           3 |         63.142 / 65.326 |      1.40 / 31.65 |        7.22 / 14.64 |
| 372 H.264 | 60.004 |   58.979 |           55 |    13.812 |           4 |         55.781 / 57.572 |       4.73 / 9.31 |        7.70 / 14.88 |

第 373 轮使用相同网页和信令经公网 TURN UDP 测试。两组均由 1920×1080 切至 320×240 再切回，断开信令后恢复。H.264 的 60.051 秒窗口呈现 56.652 fps，实收 3.508 Mbps，RTT 峰值 409 ms，采集至提交 P95 / P99 为 245.832 / 247.571 ms，视频和音频净丢包 245 / 24，重传 10,453 包，冻结 3 次。H.265 的 60.051 秒窗口呈现 58.350 fps，实收 4.431 Mbps，RTT 峰值 388 ms，采集至提交 P95 / P99 为 253.774 / 256.596 ms，重传 512 包，净丢包和冻结均为零。恢复后分别新增 190 / 204 张画面和各 350 个音频包。两个控制序列各有两次选屏，每次一条消息。

分批发送实验仅在高 RTT 路径将一帧内的 RTP 包分摊到最多 8 ms。第 359 轮交付发送端 H.264 / H.265 分别呈现 57.535 / 56.824 fps，冻结 1 / 5 次。实验版 H.265 在第 360 轮只收到 63 个重传包，冻结 14 次，呈现 54.025 fps。实验版第 361 轮两种编码分别呈现 57.985 / 58.315 fps，冻结为零，第 365 轮 H.265 为 58.458 fps，冻结为零。线路波动大，重传下降也可能伴随更长停顿，交付版保留原发送时序。第 362、363 轮交付发送端和旧网页的 240 个直连分段全部达标，作为网页改动前的对照。

第 360、365 轮的 H.264 在回退后建连失败，均为零样本。四个临时中继的配额命中记录分别为 14、6、4、8 条。第 359、361 轮使用每用户 8、总量 16，第 364、373 轮按交付配置使用 12 和 480。成功场次也有配额命中，无法单独据此判定建连失败原因。各轮结束后核对中继进程、监听口、临时凭据和配置均已释放。

### 交付网页的 2K 和 4K 切屏

Linux 101 的合成被控向 Windows 74 前台 Tabbit 发送 60 fps 请求档位的视频。两端选中 UDP 直连。自动模式下 H.264 经过回退，使用 x264，H.265 走 VA-API。2K 按 H.264、H.265 分别请求 24、18 Mbps，4K 请求 40、30 Mbps。下表按 `presentedFrames` 的增量和首尾合成提交时刻算帧率，按 RTP 时间戳逐帧关联采集时间。Windows 的 1920×1080 输出为 60 Hz。4K 的数字表示输入视频尺寸，60 fps 只表示请求值。

| 轮次与视频源   | 编码  |   秒数 | 解码 / 提交 fps | 实收 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| -------------- | ----- | -----: | --------------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| 375，2560×1440 | H.264 | 60.037 | 59.964 / 58.680 |    21.212 |           3 |         57.939 / 60.169 |       7.56 / 9.25 |        8.76 / 25.34 |
| 375，2560×1440 | H.265 | 60.037 | 59.515 / 58.180 |    17.897 |           2 |         66.355 / 70.162 |      2.03 / 39.81 |        7.82 / 24.87 |
| 374，3840×2160 | H.264 | 60.021 | 58.444 / 57.163 |    33.222 |           3 |         69.558 / 73.105 |     17.39 / 11.28 |        9.42 / 34.92 |
| 374，3840×2160 | H.265 | 60.004 | 38.594 / 38.581 |    11.691 |           2 |         84.159 / 86.662 |      3.24 / 42.00 |        6.86 / 36.54 |
| 376，3840×2160 | H.265 | 60.021 | 39.186 / 39.153 |    12.064 |           3 |         85.614 / 88.628 |      2.92 / 42.57 |        6.93 / 38.52 |
| 377，3840×2160 | H.265 | 60.021 | 39.313 / 39.336 |    11.817 |           2 |         84.319 / 88.374 |      2.90 / 42.47 |        6.62 / 37.93 |

六组音视频净丢包均为零。第 377 轮有一次视频冻结，其余五组为零。第 374、376 轮的 H.265 切回主屏后，固定等待 900 ms 的采样发现网页再次显示加载中，两轮均保留为未通过该项检查。第 376 轮在选回主屏后 225 ms 已收到首帧确认，随后修订号从 16 增加至 17，重新加锁。此时测试切断信令，无法单独判断第二次等待能否恢复。

第 377 轮保留原采样点，延后断信令，每隔 500 ms 再取样。以第一次点击为零点，122 ms 确认 320×240 区域，1,097 ms 选择主屏，1,272 ms 确认 3840×2160。重建编码器后，网页在 2,160 ms 再次暂停输入，2,256 ms 自行恢复。修订号 15、18、19 的三次确认均匹配目标尺寸、RTP 时间戳和同一毫秒的合成回调。原采样点仍处于加载中，随后十次均已就绪。独立断开信令后恢复有声播放。会话为只读，输入锁以网页就绪状态观察。单次读取加载标志会把重建与切屏混在一起，复测同时记录选屏、修订变化、首帧和后续合成。

原始 ZIP 和复算结果在 `target/verify040/dual74/qa212/hw224/`。第 375、382 轮的 H.265 在完整 60 秒后各有一次间隔 0.3 ms 的结束采样。两次读取的计数持平，复算核对计数没有倒退，且相对上一个完整间隔仍有增长。帧率、延迟、前台和音视频检查保留全部原始记录。

### 交付网页的移动浏览器复测

第 378 轮在 Mac 46 上使用第 350 轮的 VideoToolbox 被控及信令，替换为本次交付的四项 Web 文件。iPhone、iPad 的 Safari 模拟器分别用 H.264 中断移动通道，用 H.265 中断控制通道。首次观察到恢复的时间按 H.264、H.265 排列，iPhone 为 2,819、1,720 ms，iPad 为 1,737、1,756 ms。恢复后新增 55、48、49、48 张画面，Opus 包分别增加 167、161、162、162 个。四组均由主屏切到 320×240 再切回 1280×720，模拟器已关闭。

第 379 轮使用 Linux 100 上从第 383 轮回传包直接解压的信令程序和网页。Android 16 x86_64 模拟器 Chrome 133 自动选择 H.264，启用声音后依次在独立会话中关闭移动和控制通道。恢复后分别新增 57、58 张画面，各增加 190 个 Opus 包和 91,680 个播放采样。切屏往返通过。测试端口、反向转发和模拟器进程已释放。`safari378.zip` 和 `mobile379.json` 记录六组模拟器数据，真机触摸和系统键盘另验。

### 浏览器发送时间与长连接复测

第 349 轮在第 348 轮相同的前台 P2P 环境各测 15 分钟。每组各有 91 次页面检查，系统前台采样全部命中。共 180 个十秒分段，实际载荷都在各自的计划范围。两组的净音视频丢包、冻结、NACK 和 PLI 增量均为零。浏览器丢帧增加 1,027、1,121 张，Opus 包分别增加 90,077、90,069 个。两组均完成 1920×1080 到 320×240 再回到主屏的切换，断开信令后恢复有声播放。`soak349.json`、`rate349.json` 和 `cleanup349.json` 保存实测和资源回收记录。十秒分段由相邻样本的实际间隔确定，单秒波动以第 348 轮为准。

| 编码  |    秒数 |   接收 / 解码 / 呈现 fps | 最慢十秒 fps | 实收 Mbps | 分段范围 Mbps | RTT 峰值 ms | 系统前台采样 | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | ------: | -----------------------: | -----------: | --------: | ------------: | ----------: | -----------: | ----------------: | ------------------: |
| H.264 | 900.733 | 60.002 / 60.000 / 58.860 |       56.253 |    13.828 | 13.175–13.932 |           2 |        1,755 |       5.00 / 8.73 |        7.64 / 14.92 |
| H.265 | 900.681 | 59.998 / 59.997 / 58.751 |       56.040 |    12.027 | 11.818–12.063 |           2 |        1,756 |      1.44 / 31.61 |        6.82 / 15.40 |

第 348 轮使用第 345 轮的被控与交付网页，在 Windows 74 前台 Tabbit 和 Linux 101 间直连。H.264、H.265 分别持续 60.038、60.004 秒，呈现 58.83、58.23 fps，视频载荷 13.761、11.983 Mbps，RTT 峰值 2、4 ms。两组均完成切屏往返和有声恢复，音视频净丢包和冻结均无增量。每组记录 117 次系统前台和 62 次窗口检查。H.264 每段至少 55 张，H.265 第 14 秒为 54 张，折算 54.934 fps。`rate348.json` 中两次 VA-API 重建发生在约第 0.59、7.28 秒。`tab348.json` 从 3,473、3,480 个帧回调得到采集至提交 P95 / P99 分别为 56.356 / 59.968、63.680 / 65.594 ms。

第 14 秒的 H.265 分段从第 13,026.9 ms 到第 14,009.9 ms，呈现计数增加 54。其间有 5 次回调间隔为 33.2 至 33.4 ms，对应接收间隔在 14.7 至 20.1 ms 之间。相邻的入站统计快照显示解码增加 59，浏览器丢帧增加 5。两次编码器重建都在该段之前，现有记录无法判定具体的丢帧原因。

第 350 轮在 Mac 46 重新编译被控和信令，移动 Safari 在 iPhone、iPad 模拟器各验证 H.264 中断移动通道、H.265 中断控制通道。从关闭通道到恢复 1280×720，iPhone 用时 1,696、1,254 ms，iPad 用时 1,680、1,726 ms。四组均有 Opus 和呈现增量，均能切换至 320×240 区域再返回。

第 351 轮在 Linux 100 使用 Android 16 模拟器和 Chrome 133。首次 Chrome 弹窗遮挡页面，测试等待启用声音超时。确认并关闭弹窗后，两组自动协商 H.264，分别中断移动和控制通道，恢复后新增 58、57 张画面和 191、190 个 Opus 包，各新增 91,680 个播放采样。`mobile351.json` 汇总六组模拟器结果，`safari350.zip` 和 `android351/clean351.json` 记录模拟器关闭和 ADB 清理。

`dual74/qa212/hw224/audit354.zip` 包含第 344 轮交付的复核输入、三端构建和 ABI 记录、六组原生可见窗口、六组移动模拟器恢复、前台直连与公网中继的测量原件及上一轮 `audit334.zip`。在有 Python 3 和 Node.js 24 的 Linux 环境中解包后运行 `python3 audit354.py /path/to/delivery344-backup.zip`。检测到 `rustc` 时，另从两版被控源码提取预算逻辑，回放第 339 轮的反馈，核对 `replay341.json`。本轮复算使用 Rust 1.101.0。

第 326 轮在音视频 RTP 上协商 `abs-send-time`，原包与补发包在实际写入前标记发送时间。被控端的改动限于扩展协商、发包及对应重传用例，网页、码率上限和反馈策略沿用第 317 轮。Linux 101 发送 1920×1080 动态合成画面和 Opus，Windows 74 使用前台 Tabbit。`soak326.json` 按实际时长计算接收、解码、呈现帧率，`rate326.json` 用接收字节增量计算十秒分段与整窗载荷。[发送时间与媒体时间戳](../architecture/2026-12-28-webrtc.md)

| 编码  |    秒数 |   接收 / 解码 / 呈现 fps | 最慢十秒 fps | 载荷 Mbps | 低于下限的分段 | RTT 峰值 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | ------: | -----------------------: | -----------: | --------: | -------------: | ----------: | ----------------: | ------------------: |
| H.264 | 900.701 | 60.002 / 60.000 / 58.584 |       56.552 |    13.802 |         0 / 90 |           4 |       6.95 / 8.39 |        7.71 / 14.78 |
| H.265 | 900.638 | 59.990 / 59.987 / 58.523 |       56.766 |    12.026 |         0 / 90 |           3 |      1.95 / 31.84 |        7.21 / 14.74 |

H.264 的首个采样点前目标从 15,000 降到 13,567 kbps，窗口内约第 5.27 秒回到 15,000 kbps，此后稳定到窗口结束。均值从第 317 轮的 8.303 提高到 13.802 Mbps，末 11 分钟为 13.811 Mbps。第 39、40 段视频丢包计数分别增加 1、12，两个分段各解码 600 帧。全窗 NACK 增加 4 次，浏览器丢帧增加 1,275 张。

H.265 的 VA-API 重建从 28 次降到 2 次，目标最低为 11,931 kbps，约第 7.30 秒回到 12,000 kbps。最后 11 分钟实收 12.028 Mbps。全窗视频丢包、NACK 增量为零，浏览器丢帧增加 1,319 张。两组各有 91 次浏览器焦点检查和 1,756 次系统前台采样，全部命中。音频丢包、PLI、冻结均无增量。两组都完成切屏往返、信令中断和有声恢复。180 个十秒分段的载荷全部位于各自的计划范围。

第 330 轮在同一路径上另取 60 秒窗口。`tab330.json` 的两组共 120 个分段，逐段均至少 55 帧且达到 55 fps，每组各有 117 次系统前台和 62 次网页检查。实际 RTP 类型、Opus 播放、切屏往返和信令中断恢复均通过。净音视频丢包和冻结增量为零，浏览器丢帧分别增加 98、73 张。按 RTP 时间戳匹配到 3,435、3,494 次帧回调。延迟终点取浏览器合成提交，分段帧数按 `presentedFrames` 增量计算。`rate330.json` 记录 H.265 在约第 0.58、7.26 秒重建编码器，目标从 12,000 降到 11,968 kbps 再恢复。

| 编码  |   秒数 | 呈现 fps | 最低分段帧数 / fps | 载荷 Mbps | RTT 峰值 ms | 采集至提交 P95 / P99 ms | Linux CPU / GPU % | Windows CPU / GPU % |
| ----- | -----: | -------: | -----------------: | --------: | ----------: | ----------------------: | ----------------: | ------------------: |
| H.264 | 60.037 |   58.330 |        55 / 55.940 |    13.705 |           2 |         59.251 / 61.536 |       6.80 / 8.10 |        7.60 / 14.82 |
| H.265 | 60.004 |   58.696 |        56 / 56.011 |    12.008 |           2 |         63.979 / 66.855 |      1.93 / 31.68 |        7.59 / 15.02 |

第 328 轮在 Mac 46 重新构建被控和信令，移动 Safari 使用 iPhone 和 iPad 模拟器。H.264 关闭移动通道，H.265 关闭控制通道。iPhone 两组先恢复 320×240 区域，分别在 1,694、1,831 ms 观察到已解码且加载结束。工具通过页面选回主屏后，分别在 7,494、3,527 ms 确认 1280×720 画面。`resumeObservedMs` 从关闭通道算到确认主屏，包含重新选屏耗时。iPad 两组直接恢复主屏，分别用时 1,680、1,743 ms。四个窗口均恢复呈现和 Opus 收包，并从 1280×720 切到 320×240 后返回。测试结束时两台模拟器均已关闭。

第 329 轮在 Linux 100 用 Android 16 模拟器和 Chrome 133 自动选择 H.264。首次启动夹具缺少执行位，核对摘要后补齐。随后 Chrome 首次使用弹窗遮挡声音按钮，下一次有声启动后系统记录 Chrome 主进程收到信号 9，采样停在第一帧统计。保留三次中断记录。重新启动浏览器后，移动、控制通道分别中断一次，恢复后各新增 57、59 张呈现画面，Opus 包新增 191、190 个，播放采样新增 91,680、93,600 个。两次均完成有声播放、切屏和返回。`mobile329.json` 汇总六组模拟器回归，`android329/clean329.json` 记录 ADB、专用模拟器、临时配置和监听端口回收结果。

`dual74/qa212/hw224/audit334.zip` 汇总本次交付、两组局域网短测、两组长测、四组公网中继、六组移动端恢复和六组原生可见窗口，内含上一轮 `audit324.zip`。在有 Python 3 和 Node.js 24 的 Linux 环境中解开，运行 `python3 audit334.py /path/to/vnt-remote-0.4.0-delivery.zip` 核对第 331 轮交付和复算结果。复算覆盖低于目标的窗口。`cleanup334.json` 记录两台直连测试机的回收结果。

### Linux 真实桌面采集与浏览器输入

101 的独立 Xvfb `:134` 使用专用 Xauthority 和 1280×720 输出，原生 X11 背景设为蓝色，`xev` 窗口接收输入。受诊断开关和显式显示名约束的 `x11_browser_session` 入口允许控制，仍复用真实桌面采集及统一被控输入处理。74 的稳定版 Tabbit 分别显式请求 H.264、H.265；两组浏览器实际 RTP 编码为 `video/H264`、`video/H265`，视频尺寸均为 1280×720，取样背景像素分别为 `[25,56,211,255]`、`[22,56,207,255]`。H.264 取样时累计解码 2,732 帧，H.265 为 52 帧；这些单点计数不作为持续帧率或 1080p60 性能结果。

两组浏览器点击目标均为桌面坐标 `(150,150)`，原生窗口收到同一 root 坐标的配对按钮事件。H.264 的 `a`、`Shift+A` 和 H.265 的 `b`、`Shift+B` 均形成原生按下、释放事件；被控端分别报告 8、6 个键盘事件全部应用成功、失败数为零。H.264 中在网页录制并保存 `F8 → Esc` 后，原生窗口收到配对 Escape 事件，随后恢复映射默认值。音频、剪贴板、实体显示和移动设备输入不在此组证据范围内。

原始浏览器结果与运行器位于 `linux-real35/browser36.zip`，Linux 采集、编码、原生事件和运行器记录位于 `linux-real35/linux36.zip`，回传后分别核对 SHA-256。首轮 H.265 运行器未补填断开后清空的密码，随后又遇到任务到期；相关失败记录保留，新的有限寿命会话独立完成本组成功结果。媒体连接已主动断开，Tabbit 任务已结束，H.265 被控和信令进程已退出。

### 显示断线恢复期限回归

Mac 安装版的 `windows-clean34/mac104-abrupt2.json` 记录客户端异常退出，系统拓扑观察约 42 秒后才恢复。这项结果暴露了传输恢复等待与显示租约等待串联的问题，不满足计划中的显示恢复窗口。[恢复期限修复](../bug-fix/2026-12-30-display-control-recovery-deadline.md)使外层从控制失联开始计时，并让路由析构复用同一起点。`host105-recovery-red.log` 的三项超时检查在修复前失败；修复后完整主机库串行回归为 Windows 201 通过、9 忽略，macOS 110 通过、6 忽略，Linux 107 通过、6 忽略，各平台均为 0 失败。原始输出分别为 `host105-recovery-green.log`、`macos105-evidence/build/macos105-build.log`、`linux105-build.log`。

Linux 首次完整回归的剪贴板权限用例超时，独立复跑同样失败。运行器继承 WSLg 的图形会话变量，隔离系统却没有对应 Portal。清除纯合成测试继承的 `WAYLAND_DISPLAY`、`DISPLAY`、`XDG_SESSION_TYPE` 和 `XDG_RUNTIME_DIR` 后，原用例和完整库均通过。生产授权检查和测试断言未改；首次完整与独立失败日志分别保留为 `linux105-full-first-build.log` 和 `linux105-wslg-inherited-build.log`。

恢复期限修复后的 Linux Release 构建和打包均返回 0，见 `windows-clean34/linux105-build-result.json`。`linux105-artifacts.json` 核对 349 项源码输入，DEB 内程序和 SDK 内动态库与构建输出一致，SDK 头文件及 C++ 示例与工作区一致。DEB 的 SHA-256 为 `7a70de624580d3861cf487bc42fcbdbac48f416d62a1c44229eac84a0669e4d2`，SDK 为 `4cf37a5aa6fd947f4670f83de61413f7d1b6472946f50be9c4c74c5c284b044b`。`linux105-verify.log` 和退出码 0 进一步覆盖 DEB 版本、架构、依赖、ABI 1、五个导出接口，以及解包 SDK 后通过公开 CMake 入口重编示例并执行 `sdk-x11`。这组覆盖包内容与 X11 集成，不替代安装后的 Wayland 虚拟屏断线计时。

`windows-clean34/delivery109-verified.json` 对三平台六份安装包和 SDK 重新计算文件大小及 SHA-256，分别匹配 `windows105-artifacts.json`、`macos105-evidence/build/macos105-artifacts.json` 与 `linux105-artifacts.json`。该批核验时本地 349 项输入与 `source105-inputs.json` 一致。后续 Linux 采集交接改动及新交付物使用下述 120 批回执，交付文件一致性与各平台安装运行结果分别记录。

Windows 安装级复测使用 `normal75` 的一次性磁盘快照创建 `normal107`，安装程序返回 0。`windows-clean34/attempt107-guest-result.json` 核对实际安装的主程序、服务和解包 SDK DLL，分别匹配 `windows105-artifacts.json`。首轮安装运行器因生成脚本误改校验 UUID 而在安装前退出；修正运行器后继续，同步保留 `attempt107-guard-guest-result.json`，未放宽 UUID、QEMU、管理员或初始设备状态检查。

`attempt108-guest-result.json` 的两组崩溃测试均先通过安装服务在独占屏解出 1920×1080 画面，客户端和服务两组分别取得 15、16 张独立时间戳画面。客户端强制退出后，日志中的 `DISPLAY_CONTROL_LOST` 与 `DISPLAY_RECONNECT_EXPIRED` 相隔 15.005582 秒；从强退至首次失联标记约 10.004324 秒。第 22.198 秒原生查询仍有虚拟屏，第 30.197 秒首次采样到原拓扑恢复。此组分别证明已检测失联后的重连计时及最终恢复，粗采样只给出到期后约 5.188 秒内恢复的上界。完整推导见 `attempt108-timing.json`，不能把约 30 秒的强退至采样总时长解释为重连窗口。

同组服务进程从 PID 6776 强制结束后自动以 PID 1816 运行；第 5、12、30 秒原生拓扑均与原布局一致。最终自有虚拟设备问题码为 22，服务停止、测试被控开关关闭。回传的 `attempt108-guest-evidence.zip` SHA-256 为 `805059b4f8745bc42b37220672f954bdafb511ddc7f073a38dbece7f69fd318b`，结果与安装归档均另行核对哈希。`normal107/exit.json` 确认来宾与 TPM 正常退出、底层磁盘未变。该组为 Windows 11 KVM 安装服务验收，不替代实体显示器热插拔、休眠或物理屏幕恢复。

`attempt111-guest-result.json` 在已安装新包的磁盘上另建 `normal110` 快照，细化到期前后的采样，避免重复安装改变测试版本。独占屏先解出 14 张 1920×1080 独立画面。`attempt111-timing.json` 记录控制故障检测约 9.992223 秒、失联至重连到期 15.001529 秒；计时到期后 0.387121 秒内，原生查询确认原拓扑恢复。最后仍有虚拟屏的采样位于强退后约 24.679 秒，首次恢复采样在约 25.379 秒。采样与日志给出恢复上界，不计作物理上屏时间。回传归档 `attempt111-guest-evidence.zip` 的 SHA-256 为 `51c39a42c7ab12675ee4b543ef95439bfbcefbe1c7ca49d4b7f0f97f45ec5568`。结束后的 `attempt111-cleanup.json` 再核对三项二进制哈希、服务已停止、被控开关关闭、设备禁用且无测试取帧子进程。

`attempt111-vm-cleanup.json` 汇总两次来宾关闭回执：`normal107` 和 `normal110` 的 QEMU、TPM 均正常退出，各自底层磁盘未变，运行器及两个子进程均不再存在，载荷入口没有待执行的来宾命令。

### Linux Wayland 统一被控的断线恢复与独占采集交接

`windows-clean34/wayland117-evidence/` 保存同批统一被控、交付版 C SDK 与系统原生拓扑观察。`source-provenance.json` 分别核对工作区和实际编译目录的 349 项输入，无漂移；SDK 的 SHA-256 为 `d6fc0e3815ef947707fd28a59346a3e7b0081e46b18fb5df7063a8bc42898479`，与本轮已打包动态库一致。测试使用无头 Mutter 46.2、GNOME Portal 和 PipeWire，不具备实体显示器的物理上屏证据。

`attempt117/result.json` 的扩展模式先收到两张独立时间戳的 1280×720 原屏画面，再收到一张 1920×1080 虚拟屏画面，取帧后租约持有数为零。静态桌面只交付少量变化帧，这些计数不证明持续帧率。客户端强退后，`timing.json` 分离出约 9.979039 秒的控制失联检测、15.001553 秒的重连窗口，以及到期后 0.110570 秒内由原生查询确认的恢复上界。上界包含查询耗时；`time` 位于查询开始前，使用首次查询的墙钟上界加恢复采样的单调时钟完成时间推导，不能直接采用查询开始的 0.105308 秒。共 122 次拓扑采样，最后未恢复与首次恢复分别位于强退后约 24.885803 和 25.091157 秒。可在仓库根目录运行 `python target/verify040/windows-clean34/derive-wayland117-timing.py` 重新推导。

修复前的独占失败保留在 `attempt113/` 和 `attempt116/`：两次原生对话框授权后进入原屏采集，切入独占时 Mutter 以 `SIGSEGV` 退出，`mutter.log` 保存 `meta_monitor_mode_foreach_crtc` 主线程崩溃栈。先前 `wayland-exclusive.log` 等直接平台探针不持有统一被控的原屏 Portal 会话，不能覆盖该集成路径。[独占采集交接](../bug-fix/2026-12-30-wayland-exclusive-capture-handoff.md)通过可替换授权对象与关闭回执修复原屏失活前的资源交接，实际撤销仍终止共享。

运行器的初始失败也保留：`attempt112/` 在密钥环保存前阻塞，`attempt113/first-attempt/` 的原生授权助手漏掉深层 GTK4 控件，并仅检查 `ENABLED`。修正后的运行器预先解锁专用测试密钥环，更新会话总线激活环境，按 `SENSITIVE`、`PRESSED` 和 `CHECKED` 操作实际授权控件；产品源码和系统授权检查未改。`attempt114/`、`attempt115/` 的完整 GNOME Shell 对照分别缺少系统总线和可启动的 logind，产品被控尚未启动，不能归为产品独占回归。所有主运行器均已结束；`cleanup.json` 记录清理一个残留测试服务后，对应六组运行目录无存活进程。`manifest.json` 记录 86 份证据的大小和 SHA-256。

`windows-clean34/wayland120-evidence/attempt118/` 与 `attempt119/` 保存首轮修复后的独占异常恢复及同连接往返。新交付 SDK 的 `attempt121/result.json` 在同一连接完成原屏 1280×720、独占屏 1920×1080、原屏 1280×720，流 1 的代次依次为 2、5、8，每段各有两张独立时间戳画面，帧租约归零，正常断开与引擎销毁均返回 0。Mutter 的原生查询确认独占时仅虚拟屏承载桌面，关闭后原拓扑逐项恢复。结果覆盖隔离的无头 Mutter 46.2、真实 Portal 与 PipeWire；静态桌面只产生少量帧，不作为持续帧率或物理呈现证据。

新 SDK 的 `attempt122/result.json` 先取得原屏和 1920×1080 独占屏画面，再强制结束客户端。`timing.json` 分离出控制失联检测 9.974624 秒、15.001396 秒重连窗口，以及窗口到期后 0.058108 秒内原生查询确认恢复的上界。共 122 次原生采样，上界计入查询耗时；不能把查询开始的 0.052625 秒作为完成上界。四组运行器均终止，`cleanup.json` 确认无残留测试进程，`manifest.json` 的 73 份证据大小与 SHA-256 全部通过复核。

完整 Linux 主机库串行回归 `linux120-build.log` 为 107 项通过、0 失败、6 项忽略。`linux120-sdk-verify.log` 的 Linux 模块为 9 项通过，包含 6 项交接与撤销用例；解包后的 ABI 1、五个导出接口、公开 CMake 示例重编和 `sdk-x11` 均通过。`source120-inputs.json` 与 `wayland120-evidence/source-provenance.json` 核对工作区和编译目录的 350 项输入，包含新增授权模块，无漂移。`linux120-artifacts.json` 确认 DEB 主程序和 SDK 动态库、头文件、示例与构建输出一致；两项新原生复测的 SDK SHA-256 均为 `991147ac0e12384e572e5c5d05cf3ec8f6cfaad821cb725be032a8b218842f95`，匹配交付包。

`delivery120-verified.json` 重新核对三平台六份桌面安装包与 SDK 的大小和哈希，Linux 使用新 120 批产物。相对 105 批仅改变 `vnt-linux` 内两个文件并新增授权管理模块，所有引用该库的依赖均受 Linux 目标条件限制；Windows、macOS 保留已核验的 105 批产物及其原有安装级验证边界，未宣称本轮重建。

### 无头 Mac 的自动建屏与拓扑恢复

macOS 27.3.1、Apple M2 只有一块 1920×1080、60 Hz 系统备用屏，设备标识为 `unkn` / `virt`。测试前后通过 Agent API 核对原有被控运行，主控和被控会话数均为零。每次创建后系统撤下备用屏，释放后重新分配 ID。测试比较主屏标记、位置、旋转、像素和逻辑尺寸、刷新率、镜像、睡眠状态和 1,024 项伽马表。该备用屏的亮度接口返回不可用。

`dual74/qa212/hw224/display261.zip` 保存当前平台检测改动前的拓扑基线。分别走普通和独占分支，逐项创建 1080p60、1080×1920 90 Hz、2560×1080 120 Hz、2560×1440 144 Hz、3840×2160 60 Hz HiDPI、5120×1440 60 Hz、1728×1080 60 Hz。14 组实际模式与请求一致，每次释放后恢复原拓扑和伽马表。两个独立测试进程分别持有普通与独占的 2560×1440 120 Hz HiDPI 租约，直接调用 `_exit(71)` 跳过正常释放。外部观察者在发出退出指令后 396 和 415 ms 首次观测到原布局。

`display263.zip` 保存[备用屏识别修正](../architecture/2026-12-28-virtual-display.md)后的源码、原生回归及构建记录。连续 4 组普通和 HiDPI 创建、独占、释放均通过。会话拓扑测试按正常 `Session::prepare` 路径传入一个可枚举目标和 `headless=false`，只读、未授权控制、关闭虚拟屏、缺少能力和显式关闭 5 组均保留原屏。授权自动模式创建 2560×1440、120 Hz、HiDPI 输出，第二个独占请求被拒绝。1 秒后重连复用同一 ID，主动关闭后发布新的备用屏。独占会话从控制通道失联开始计时，3 秒时释放会话，14.5 秒时仍持有原 ID，15.287 秒观测到备用屏。外部观察者在 76 份样本中分别记录自动屏 6 次、独占屏 67 次。

测试程序在独立目录编译会话模块副本，将采集探测替换为系统枚举，以核对真实 WindowServer 拓扑和租约时序。`audit-headless263.py` 校验此差异、两次外部快照和测试包源码。交付程序保留采集探测。新安装版获得系统授权后的首帧、断线恢复后的再次取帧、实体屏镜像遮黑及亮度恢复仍待验收。

### Mac 独占显示期间的输出变更

`display272.zip` 的 `modes/multi3.json` 记录修复前的复现。两个独立的辅助进程提供模拟输出。独占时两块输出均镜像到虚拟屏，伽马表全黑。移除其中一块时，虚拟屏仍在线，另一块的镜像目标却变成 0，伽马表最大值恢复到 1。因而需要同时检查镜像与伽马。[租约失效处理](../architecture/2026-12-28-virtual-display.md)

`audit-hotplug272.py` 核对活动连接和重连等待两种状态。移除、插入输出到夹具观测会话结束的耗时分别为 0.729 / 1.656 秒和 0.798 / 1.039 秒。四组都已移除失效的独占目标，保留其他仍在线的屏幕和新增输出。释放辅助进程后，外部快照均确认恢复初始布局。正常重连复用同一 ID，持续失联 14.5 秒时独占目标仍在，15.035 秒观测到备用屏。测试副本沿用上节的枚举替换，未覆盖实体面板亮度或授权后的实际采集。

### Mac 安装版真实桌面取帧

这次采集使用 Mac 上先前安装的 0.4.0 主程序，SHA-256 为 `e4ff1e883bb372cf874701b28fb237121551d0ef87fa42fa24d5b188f03f78bf`。检查时 Agent 报告被控运行、无会话。Windows SDK 到该 Mac 的 H.264 与 HEVC、YUV 与 BGRA 四组输出均实际取到画面，帧租约占用最终均为零，见 `windows-clean34/mac100-sdk-regression.json`。每组媒体窗口约五秒，当前 DMG 授权后的采集、持续帧率和延迟待单独验证。

`mac101-display-sdk.json` 的扩展、竖屏、HiDPI、独占和关闭五组均取得画面，最后主动断开、销毁返回 0，帧租约归零。`mac104-qhd144.json` 记录 2560×1440、144 Hz 模式及取帧；这只证明系统接受显示模式，不证明持续以 144 fps 交付。Mac 的完整原布局恢复和新修复的异常断线期限仍依赖独立拓扑观察。

修复版 DMG 与 SDK 已通过签名、DMG 校验、ABI 1、导出符号、头文件及示例比对，C++ 示例重新编译后报告 0.4.0。回传归档 `macos105-evidence.zip` 的 SHA-256 为 `8c2c190c47b8173821aa43482e79753fea76a6cafda9419668dce56813253cdb`。新包安装启动共享失败后自动回滚；后续原生权限探针确认屏幕录制和辅助功能均为未授权。两次回滚均确认先前二进制恢复且共享运行。最终虚拟屏、独占及启动时自动共享三个开关均为关闭，未留测试授权。修复版尚未在安装级取得可采集会话，异常断线期限仍待验收。

### 桌面 Safari 的原生自动化、双编码与持续呈现

macOS 27.3.1 arm64 的 Safari 27.3.1 通过系统的 `safaridriver --mcp` 创建、切换和关闭独立测试标签。测试加载当前产品 Web 页面，使用同一套协商、媒体和统计逻辑。Linux 统一被控的只读合成入口选择 `FFmpeg VA-API` 硬件编码，信令由 Mac 回环入口代理；选中的媒体路径均为 `host ↔ host` UDP 直连。`windows-clean34/safari129-130-inputs.json` 记录 Release 测试程序及 Web 文件的哈希，350 项核心源码输入、13 项 Web 输入和 4 份生产 Web 文件均与当前工作区一致。

以下三组分别取得至少 60 秒的呈现窗口。帧率来自 `requestVideoFrameCallback` 的 `presentedFrames` 增量及呈现时间；回调合并会减少采样条数，回调次数不作为提交帧数。解码速率另由 WebRTC 接收统计计算。H.264 两组的每个一秒窗口均高于 55 fps，最低窗口分别包含 59、58 张提交画面。H.265 组的最低窗口为 29 张，仅覆盖列明的 720p30 规格。

| 请求                   | 实际编码与尺寸   |  呈现窗口 | 解码 fps | 呈现 fps | RTP 负载 Mbps | 最高 RTT |
| ---------------------- | ---------------- | --------: | -------: | -------: | ------------: | -------: |
| H.264、60 fps、15 Mbps | H.264、1920×1080 | 60.015 秒 |   60.012 |   60.002 |        13.782 |     2 ms |
| 自动、60 fps、15 Mbps  | H.264、1920×1080 | 60.002 秒 |   60.005 |   59.998 |        14.803 |     3 ms |
| H.265、30 fps、8 Mbps  | H.265、1280×720  | 60.035 秒 |   29.982 |   29.983 |         7.846 |     2 ms |

三组均持续连接、保持目标尺寸，丢包增量为零，并各接收约 6,000 个音频 RTP 包；音频包计数不证明扬声器播放。测量窗口内，macOS 原生前台进程与 Safari 当前页查询分别取得 26、25、25 份有效样本，全部指向测试页。首尾切换标签期间的原生查询异常和非测试页样本位于测量窗口外，原始记录保留。浏览器可见与焦点状态也逐秒记录，原生查询和浏览器状态共同支持这些前台窗口。

自动组的发送日志依次记录 HEVC 与 H.264 接入，最终 RTP 编码为 H.264。指定 H.265 的 1080p60 请求返回编码器 Level 120 超出 Safari 接收 Level 93 的具体错误，符合[双编码协商](../architecture/2026-12-28-webrtc.md)的参数集校验规则。720p30 的 H.265 实际解码、呈现和 60 秒窗口已经取证，H.265 的 1080p60 指标仍未通过。

首轮 Debug 测试程序的 H.264 在 60.007 秒内呈现 28.063 fps，60 个一秒窗口全部低于目标。相同源码的 Release 测试程序取得上表结果。Debug 原始数据及 H.265 指定模式的等级拒绝记录保留在 `safari128-{linux,mac}-evidence.zip`；成功窗口位于 `safari129-{linux,mac}-evidence.zip` 和 `safari130-{linux,mac}-evidence.zip`。这组对照约束合成帧源的性能解释，不将 Debug 结果外推为正式包的吞吐。

收包至浏览器合成器提交的 P95/P99 分别为 H.264 的 5/5 ms、自动组的 5/5 ms、H.265 的 4/5 ms。Safari 帧元数据提供 `receiveTime`、`presentationTime` 和 RTP 时间戳，没有提供 `captureTime`；这组数据不证明采集至呈现延迟或物理上屏时间。Linux 被控 CPU、RSS 及完整运行期间的 GPU 引擎占用另存原始记录。只读合成媒体不覆盖真实桌面采集、系统输入注入或显示器行为。

`windows-clean34/analyze-desktop-safari.py` 核对六个回传归档及其中 90 项文件的哈希、三组原始测量、窗口内原生前台样本、资源采样、源码与 Web 输入，结果为 `safari128-130-verified.json`。三次运行共关闭五个自有测试标签，驱动均正常退出；Linux 测试被控、信令、资源采样及 GPU 子进程、Mac 前端和运行器均退出。临时连接凭据已移除，归档不包含连接密码文件。

### 桌面 Safari 的采集至提交复测

`dual74/rtx29/fps201/` 中的 `safari202` 和 `safari203` 使用同一份 Linux Release 合成被控和当前生产 Web 文件。校时方法与第 201 轮一致，Linux 端分别写出 116、76 个时钟对照点，最大读数跨度均为 1 µs。macOS 前台进程与当前页在每组媒体窗口内各采样 25 次，均指向 Safari 的测试标签。每组 60 个采样窗全程连接、可见、有焦点，使用 UDP 直连，丢包增量为零。

| 编码和规格    | 窗口秒 | 解码 / 提交 fps | 载荷 Mbps | RTT 峰值 ms | 匹配回调 / 全部回调 | 采集至提交 P50 / P95 / P99 ms |
| ------------- | -----: | --------------: | --------: | ----------: | ------------------: | ----------------------------: |
| H.264 1080p60 | 60.084 |   59.99 / 60.00 |     13.52 |           3 |       3,088 / 3,088 |         14.55 / 16.58 / 18.60 |
| H.265 720p30  | 60.100 |   30.00 / 30.00 |      7.85 |           2 |       1,803 / 1,803 |         12.27 / 18.87 / 23.23 |

H.264 最低采样窗为 59 张、59.58 fps。H.265 请求 8 Mbps，实收 7.85 Mbps，分辨率和帧率按该浏览器接受的 720p30 单独测试。H.265 1080p60 的等级限制仍按上节记录。两组收包至提交的 P95 / P99 分别为 5 / 5 ms 和 4 / 5 ms。这里测量到浏览器合成提交，实体屏出光仍需外部计时。

`check-safari.py` 逐项验证四个回传归档的哈希和清单、测试程序及 Web 摘要、帧计数、双端时钟、前台状态和释放记录。结果见 `safari202-verified.json`、`safari203-verified.json`。首轮时钟服务引用了上轮的停止标识，测量开始前已更正目录并重新校时。两个测试标签均关闭，驱动退出码均为 0。Linux 的被控、信令、采样器和校时进程已结束，三台机器上的本轮临时连接文件均已清理。

### 桌面 Safari 到 Linux 真实桌面与原生输入

普通 Safari 窗口加载同一份产品 Web 构建，连接独立 Xauthority 保护的 Linux X11 会话。被控选择 `FFmpeg VA-API`，两组分别实际解码 H.264 和 H.265 的 1280×720、30 fps 真实桌面，选中 `host ↔ host` UDP 直连。原生事件窗口先连接 X11，再设置蓝色背景；浏览器取得首张呈现画面后取色，结果 `[21,55,207,255]` 与背景 `#1638d0` 一致。该初始化顺序避免 X11 在最后一个客户端断开后重置背景。首轮黑色背景失败记录保留在 `windows-clean34/safari132-{linux,mac}-evidence.zip`。

鼠标使用 macOS `CGEventPost` 的会话事件入口，单键使用 System Events 的原生键码。正常窗口的视口到屏幕坐标转换包含 Safari 侧栏宽度 `outerWidth-innerWidth`；遗漏侧栏会点击到浏览器界面。网页仍通过原有输入处理器和 WebRTC 通道发送，测试不改写产品指针状态。

| 实际编码 | Linux 原生鼠标结果                              | Linux 原生键盘结果            | 网页操作                                                             |
| -------- | ----------------------------------------------- | ----------------------------- | -------------------------------------------------------------------- |
| H.264    | 左键按下、抬起各一次，root 坐标均为 `(150,150)` | 14 个按下、释放事件，7 对闭合 | `a`、Ctrl+A 面板、录制 `A → Esc`、禁用、删除、恢复默认、受控失焦释放 |
| H.265    | 左键按下、抬起各一次，root 坐标均为 `(250,200)` | 8 个按下、释放事件，4 对闭合  | `b`、Ctrl+A 面板、Esc                                                |

两组浏览器鼠标事件的 `isTrusted=true`，按下的 `buttons=1`、抬起的 `buttons=0`；Linux `xev` 的四个按钮事件均为 `synthetic NO`，坐标逐项一致。网页录制输入框的原生键盘事件同样受信任，录制期间没有远端按键泄漏。映射启用后远端收到 Escape，禁用和删除后重新收到 `a`。失焦测试以受控合成的 `KeyC` 按下开始，焦点移出后由输入复位产生远端释放；这项证据不声称来自物理长按。

物理键位测试通过 TIS 临时选择已启用的 ABC 输入源，结束后恢复原 `com.apple.inputmethod.SCIM.ITABC`，并再次查询核对。使用原中文输入法时未录制出有效规则的失败样本保留在 `safari140-{linux,mac}-evidence.zip`。ABC 下的成功不作为中文系统输入法验收。

`safaridriver --mcp` 的点击探针即使带 `isTrusted=true`，仍在 `pointerdown` 中报告 `buttons=0`；对应 `safari133` 只收到移动和键盘事件，不能计作鼠标通过。`safari134-139-probes.zip` 同时保留该结果、普通窗口坐标失败和补齐侧栏偏移后的原生点击。成功的普通窗口结果位于 `safari141-{linux,mac}-evidence.zip`，其中 PNG 仅为已解码视频帧，不是操作系统窗口截图。

`windows-clean34/analyze-safari-real-input.py` 核对三对运行归档、指针诊断归档及其中 80 项文件的哈希，并逐项比较浏览器发送、原生键盘顺序、按钮坐标、映射状态及清理回执，结果为 `safari133-141-verified.json`。350 项核心源码、13 项 Web 输入和四份产品 Web 文件无漂移。成功组的两个普通窗口、测试前端及控制桥均退出，Linux 被控、信令、观察窗口和 Xvfb 均退出，显示 socket 与锁已移除；远端临时凭据已删除，本机中转文件已清空。此组只验证 720p30 短时功能，不替代 Safari 1080p60、移动设备、采集至呈现时钟或实体显示验收。

### 桌面 Safari 原生中文输入与系统粘贴

Linux 真实桌面浏览器测试的 `VNT_TEST_NATIVE_CLIPBOARD=1` 显式选择 `ClipboardService::try_shared()`，只允许已启用控制的非合成 X11 测试入口；合成入口和默认 X11 入口使用禁用的测试写入器。该开关把原生中文输入法提交、Web 文本通道、系统剪贴板与粘贴按键放在同一会话中验收。独立 Xauthority 和显式显示环境保证测试不访问用户图形会话的剪贴板。

普通 Safari 窗口实际解码并呈现 H.264 1280×720 的 Linux X11 桌面，允许控制。原生鼠标点入文本框后，ABC 输入源输入前缀 `a`，再切换系统简体拼音输入源 `com.apple.inputmethod.SCIM.ITABC` 输入并提交「中文」。网页记录受信任的 `compositionstart`、`compositionupdate` 和 `compositionend`；组合期间发送按钮禁用，受控调用 `requestSubmit()` 也没有发送输入。提交后文本为 `a中文`，点击发送只产生一次 `paste`，没有逐键泄漏，文本框随后清空。

Linux 原生文本窗口读取系统剪贴板，收到一次与原文完全一致的 7 字节 UTF-8，码点为 `[97,20013,25991]`，并收到 Ctrl 按下、V 按下、V 释放、Ctrl 释放四个非 `sendEvent` 事件。初始左键点击在 `(150,150)` 成对闭合。`XKeyEvent` 的 root 坐标表示当时的指针位置，文本窗口由 `XSetInputFocus` 取得键盘焦点；四个粘贴按键均记录 `(945,0)`，不要求指针停留在初始点击位置。

`windows-clean34/analyze-safari-ime.py` 核对 `safari142-144` 六个归档及其中 76 项证据文件的哈希，结果为 `safari142-144-ime-verified.json`。`safari142` 保留文本框未取得焦点的失败，远端未收到文本；`safari143` 保留把「点击启用声音」提示误判为错误的结果，其原生组合与粘贴已成功；`safari144` 完整通过。350 项核心源码仅测试入口的剪贴板选择发生变化，13 项 Web 输入和产品 Web 文件均无漂移；新的 Linux Release 被控回归为 107 项通过、0 失败、6 项忽略。三组的 Mac 输入源均恢复，测试窗口与控制桥退出；Linux 测试进程、X11 socket 和锁已清理，临时凭据已删除。此处只覆盖一套桌面系统拼音输入法和短时 H.264 会话，不替代移动软键盘或声音播放验收。

### 移动 Safari 到 Linux 真实桌面的输入验证

iPhone 和 iPad 模拟器使用 Safari 27.3，经 WebRTC P2P 控制隔离的 Linux X11 桌面。四组均得到 1280×720 画面。下表记录断开前最后一次浏览器计数，帧数包含首次采样前的画面，不能用于推算稳态帧率。

| 主控   | 实际编码 | 解码帧 | 呈现帧 | 粘贴的 UTF-8 字节 |
| ------ | -------- | -----: | -----: | ----------------: |
| iPhone | H.264    |    197 |    196 |                18 |
| iPhone | H.265    |    188 |    187 |                18 |
| iPad   | H.264    |    400 |    394 |                16 |
| iPad   | H.265    |    188 |    188 |                16 |

每组在目标窗口核对点击按下及抬起、Esc 按下及释放、Ctrl+V 的四个按键事件，共 32 个按钮与键盘事件。四次系统剪贴板读取均得到预期文本，四次连接均正常断开。浏览器编辑框通过 `document.execCommand` 的 `insertText` 写入中文，这一步覆盖文本转发与远端粘贴，系统输入法组词和真机触控仍待实测。

`windows-clean34/safari183-verified.json` 记录三个归档和 36 项文件的复核结果。Mac 侧取 `safari182-mac-results.zip` 的 `sixth/`，Linux 侧取 `safari183-10-17-24-101-results.zip` 的 `native-text.json` 和 `runtime.json`，后者确认进程退出、X11 套接字与锁文件已清理。前五次停在媒体等待、舞台点击或文本输入的尝试保留在原始归档中。

### 当前测试环境的限制

当前可用设备仍不足以完成实体验收。Windows 74 的 1920×1080 输出为 60 Hz，驱动报告最高 60 Hz，没有枚举到移动设备接口。通过 5037 端口的既有进程路径调用 ADB，仅列出 MEmu 的 `127.0.0.1:21503`，没有替换或重启该服务器。直接按普通分隔符拼接的路径未命中，该结果不能作为没有 ADB 的依据。Linux 100、101 均未发现移动 USB 设备或运行中的图形桌面进程。Mac 46 的 CoreDevice 成功枚举 iPhone、iPad 两项，但均为 `simulated`、`sameMachine`、`shutdown`。第 536 轮原始结果见 `dual74/qa212/hw224/environment536.json`；早期有限枚举保留在 `availability355.json`。

Android 的本地构建环境仍未配置发行签名变量；0.4.0 正式签名已由上游既有 CI Secret 完成。[Android 正式版](https://github.com/vnt-dev/vnt-remote-app/releases/tag/v0.4.0)的两份 APK 均通过签名、ABI、JNI 和对齐检查，独立下载的摘要与上传摘要一致。证书 SHA-256 为 `d962d6d10790122fbbdf8b42db9ca98fd99c0b7b157a0d621da6e6659c70a31f`，两种 ABI 与 0.2.0 相同。`target/verify040/release040/android-signed-verified.json` 保留签名及证书连续性的独立核对，发行签名从剩余条件移除。原本地未签名 APK 和临时测试证书仍只作为历史证据。发布预检和本轮只查询 Secret 名称及更新时间，没有读取密钥或密码。

0.4.0 的发布说明保留实体设备、实体显示和物理延迟的待验收范围，见[发布说明](../../../../docs/release-0.4.0.md)。本次发布不改变原生和浏览器性能门槛，也不把尚缺实测的项目改为通过。

上游 VDD 最新正式版仍为 26.12.3，Windows 10 无输出问题仍开放，讨论中继续等待 Microsoft 签名的同代码、较低 INF 版本测试构建。GitHub REST API 限流后，使用公开页面复核最新版本重定向和问题的 `OPEN` 状态，URL、响应摘要及读取时间见 `dual74/qa212/hw224/upstream536.json`。按照[驱动版本取舍](../architecture/2026-12-28-virtual-display.md#alternatives-considered)保留统一签名包，旧驱动的成功对照不作为当前包通过的证据。[上游问题](https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/486) · [发布记录](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)

`windows-clean34/mac94-upgrade-result.json` 记录对空闲 Mac 安装的升级尝试。0.4.0 DMG、应用签名与 SDK 先校验，旧应用与 JSON 配置备份后替换应用。新应用启动但被控始终返回 `stopped`，测试未进入采集阶段。原因不能归为 0.4.0 被控故障：当前实现只在用户选择 `shareOnStartup` 时恢复共享，原 0.3.0 配置没有此选项。回滚已恢复原 0.3.0 主程序 SHA-256 `13eca9764c823a65ca80d027731041e54d593ef0ec928bff4891adf51032ad0e` 和全部备份 JSON 的原始哈希，旧客户端重启后仍需原生界面开启共享。`mac94-post-restore.json` 明确记录 `binaryRestored=true`、`configurationRestored=true`、`hostRunning=false`；运行态尚未恢复，不能把文件回滚写成服务恢复完成。现有 Agent API 没有开启被控方法，System Events 的 UI 自动化可用性返回 false，需要操作员在「访问本机」点击「保存并开启共享」。

后续操作已取得 System Events 的 UI 自动化权限，并通过原生共享按钮完成 0.4.0 启动；上段保留的是首次升级与回滚失败的证据，不表示当前服务仍停止。升级预检必须先取得可执行的共享恢复入口。已运行、无会话、存在应用和配置备份都不足以证明可自动恢复共享。原始升级脚本保留为 `mac94-upgrade-initial.py`，后续脚本既可核对已授权的 `shareOnStartup`，也可先验证原生停止和重新开启共享的路径。不得为了让探针通过而把用户未选择的自动共享永久打开。当前该选项仍关闭。

macOS 27.3.1 的桌面 Safari 27.3.1 创建 WebDriver 会话仍返回 HTTP 500，原因为连接 Safari 实例超时。系统日志明确记录 `Safari was not launched for automation`。当前结果不能再归因为用户没有开启“允许远程自动化”；同一驱动可以建立上述模拟器会话。见 `dual74/safari18/mac-session.json` 和 `mac-driver-diagnostic.txt`。

图形会话复核中，普通 SSH 登录的 bootstrap manager 为 `Background`，有权限的 `launchctl asuser 501` 能进入 `Aqua`。在 `Aqua` 内以当前图形用户启动新的系统 `safaridriver`，`/status` 报告 `ready=true`，创建桌面会话仍在约 30 秒后返回相同 HTTP 500，Safari 日志仍报告未按自动化方式启动。此项复测没有建立浏览器会话，驱动进程已退出；见 `dual74/rtx29/safari31-gui-probe.json`、`safari31-gui-diagnostic.txt` 和运行器 `safari31-gui-probe.py`。CoreDevice 枚举的 iPhone、iPad 两项均为 `reality=simulated`、`sameMachine`、`bootState=shutdown`，当前没有可用于真机触摸和系统键盘验收的实体 iOS 设备；脱敏枚举结果位于 `safari31-device-summary.json`。

`windows-clean34/mac120-environment.json` 的实时复核确认原安装版 Mac 被控运行、无活动会话；主程序哈希仍为 `e4ff1e883bb372cf874701b28fb237121551d0ef87fa42fa24d5b188f03f78bf`。CoreDevice 命令成功返回的 iPhone、iPad 仍均为 `simulated`、`sameMachine`、`shutdown`，没有可用于真机输入验收的实体设备。本次只读复核没有改变共享配置或系统授权。

本机 Windows 11 26320 可加载 Hyper-V 命令，但当前执行账户调用 `Get-VM`、`Get-VMHost` 和 `Get-VMSwitch` 均被权限策略拒绝。此结果不能证明没有虚拟机，也不能替代没有既有驱动的 Windows 安装生命周期测试。此项本机权限限制仍存在；安装生命周期使用上述独立 KVM 来宾完成。

## Alternatives considered

合成画面便于控制尺寸和重复切换，但覆盖不到真实桌面、热插拔和实体屏亮度。统计解码输出能检查解码器吞吐，浏览器仍可能丢弃已解码帧。统计实际提交和可见路由，能单独定位接收、解码和合成阶段的瓶颈。

托管 Windows 运行器能提供标准化的干净镜像，但依赖可用的 CI 管理入口。复用现有 Windows 测试机会减少镜像准备，其第三方驱动和已有安装状态却不能证明驱动首次安装与归属清理。一次性 KVM 来宾使用独立磁盘和回环地址上的测试载荷入口，保留相同的服务、签名、INF 和设备状态断言；代价是另行准备 Windows 评估镜像、UEFI 和 TPM，并分别验证来宾启动条件。虚拟机的安装结果仍不能代替实体屏热插拔、休眠和实际显示恢复。

## Consequences

Windows 已覆盖第三方设备启动后尚未出图时的占用保护、独立安装超时回滚，以及发布者已获信任时的无人值守安装、升级和卸载。Windows 10 19045 的首帧等待上游修复后复测。实体显示器休眠与热插拔、实体屏遮黑恢复、iPhone/iPad 真机触摸与系统键盘、跨公网和前台高刷持续交付仍需覆盖相应环境。本轮暂缓 Mac 新包的安装级取帧与独占恢复测试。

桌面 Safari 已覆盖 H.264 1080p60、自动回退、H.265 720p30、两种编码的采集至提交计时，以及 Linux 真实桌面的双编码短时采集、原生鼠标与单键、快捷键面板、映射生命周期和原生中文输入法到系统粘贴。移动 Safari 模拟器已覆盖 Linux 合成媒体、切屏、真实桌面双编码、点击、快捷键和中文粘贴。Safari 的 H.265 1080p60 仍受接收等级限制。

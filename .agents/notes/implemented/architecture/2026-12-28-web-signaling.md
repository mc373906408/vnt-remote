# Agent Note: 网页信令转交挑战，设备决定会话权限

Status: implemented

## Problem

浏览器需要在被控端没有入站端口时找到设备。无人值守连接、临时只读邀请和断网重连的有效期不同，信令重启后仍须阻止同一邀请重复兑换。

## Decision

被控主动向 [vnt-signal](../../../../crates/vnt-signal/src/main.rs) 登记。设备身份摘要生成 12 位设备码，SQLite 保存登记摘要和已兑换邀请的摘要及过期时间。WebSocket 连接承载挑战、授权、SDP、ICE 和在线状态。媒体走 [WebRTC](2026-12-28-webrtc.md)。[部署配置](../../../../deploy/README.md)

[被控授权](../../../../crates/vnt-webrtc/src/lib.rs)为每个连接生成一次性挑战，25 秒内接受一次证明。设备码访问要求非空密码。10 分钟邀请通过链接片段或二维码传递，网页读取后清掉地址栏片段。被控检查邀请有效期、撤销状态和只读限制，信令用唯一键登记首次成功兑换。通过授权后双方才获得短期 TURN 配置和独立重连凭据。重连继承更严格的只读约束，在线心跳刷新有效期，主动退出注销本次凭据。

被控在进入共享会话前重新读取配置。设备授权、邀请授权、主控自选只读共同收紧权限。输入、剪贴板和[虚拟屏](2026-12-28-virtual-display.md)的操作权限由被控复核。重置设备码同时清除旧邀请，解绑移除登记，主动断开终止当前网页连接。[桌面入口](../../../../desktop/src/ui/remote_options.rs)

信令容器通过 Compose 的 `init: true` 转发停止信号并回收子进程。信令程序作为普通子进程接收 SIGTERM，停止不依赖 Docker 超时后的强杀。SQLite 持久卷保留设备登记和已兑换邀请，连接按既有重连流程恢复。[Compose 容器进程规范](https://github.com/compose-spec/compose-spec/blob/main/container_spec.md#init)

Linux x86_64 部署交付包时先核对根目录摘要，再叠加 [compose.bundle.yaml](../../../../deploy/compose.bundle.yaml)。该文件选择打包的 `vnt-signal` 和 `web/dist`，并标明信令的目标架构。源码部署继续使用锁定依赖编译信令和键盘映射。两个入口共享 [Dockerfile](../../../../deploy/Dockerfile) 中的非特权运行用户、入口程序和 Caddy 配置。更新时沿用项目名，原登记卷随服务重建重新挂载。

交付目录按根目录的 `SHA256SUMS` 清单打包。在 Linux 构建机运行 `python3 scripts/package-delivery.py <暂存目录>`，同级生成以 `-delivery.zip` 结尾的文件。[打包脚本](../../../../scripts/package-delivery.py)逐项核对归档数据，全部成功后替换成品。它将 Linux `vnt-signal` 的 Unix 模式写为 0755，其余普通文件写为 0644。来自 Windows 或已被解压过的暂存文件可能没有执行位。用 Linux `unzip` 解压并直接运行服务，能验证独立程序的交付权限。

收到 WebSocket Close 时结束当前消息循环，先清理在线设备、主控槽和离开通知，再用最多 2 秒驱动关闭握手。被控、主控和首条消息之前的关闭共用这个出口。解析和授权错误仍按协议发送错误消息。Axum 0.8.9 底层收到 Close 后会排队回执，连接释放前需要驱动写出。[WebSocket 关闭语义](https://docs.rs/tungstenite/0.29.0/tungstenite/protocol/struct.WebSocket.html#method.read)

## 关联笔记审计

[本机控制面](../feature/2026-12-21-agent-control-plane.md)管理本地应用，持有独立的授权边界。已有 QUIC 路由、系统服务和更新签名记录继续约束各自链路。浏览器媒体和显示操作引用独立的会话决策。

## Alternatives considered

把 Close 与坏消息统一处理可以复用错误出口，但对端发出 Close 后再发文本错误会被拒绝，排队的关闭回执可能随连接一起丢弃。直接丢弃 WebSocket 在设备注册后实测产生 `1006`。提前在读循环中等待关闭则会占用在线设备槽，让紧接着的重连误报设备在线。

网关集中转发视频便于统一管理连接，代价是所有媒体带宽都经过网关。把邀请使用情况只放在内存中省去数据库写入，信令重新启动后却会遗失兑换事实。数据库唯一约束使并发兑换只有一次成功。

在 Rust 服务内专门监听停止信号可以逐个关闭连接，但需要增加异步信号和收尾状态。当前容器停止允许连接中断，登记和兑换事实由 SQLite 事务保存；部署层的 init 进程即可转发信号。直接让未安装信号处理器的程序担任容器 PID 1，会使 Docker 等待 10 秒后以 137 强杀，实测不适合正常重启。

沿用暂存文件权限可以少写一条打包规则，但 Python 的 `extractall` 再打包会把 Linux 可执行程序变成普通文件。Dockerfile 的 `COPY --chmod=0755` 和验证脚本里的 `chmod` 都能掩盖这处缺陷。只在容器中测试会漏掉直接运行的入口。

曾在临时构建目录把工作区缩减到信令和键盘映射两个成员。`deploy293/subset293.json` 记录两棵依赖树与原工作区一致，锁定包从 1,101 个降至 120 个。生成子集锁文件和解析依赖所在步骤用时 1,292 秒，还需维护清单转换规则。发布包改用已构建的文件，源码入口继续读取仓库的 Cargo.lock。

## Testing

`cargo test --locked -p vnt-signal` 检查固定设备码、过期邀请、重复兑换和 TURN 用户名。实际浏览器连接记录挑战、授权、SDP、选中路径和解码计数。[跨平台验证](../testing/2026-12-28-cross-platform.md)

Compose 部署检查实际 HTTPS 和 WSS、临时 TURN 凭据、停止耗时，以及重启后设备码和邀请兑换记录。容器退出码和实际收发计数分别检查，不能用客户端返回 0 代替中继出包证据。

`close_reply_releases_device_before_reconnect` 通过真实 `/ws` 路由连续两次登记同一测试身份，校验正常关闭码、原因及应答后设备槽已清空。Windows 74 和 Linux 100 的 Release 测试均为两项通过。两端分别以 .NET 和 Node 客户端对交付程序执行两次注册与关闭，中间重启进程。四次均收到 `1000`，各自的 SQLite 表保持一条登记，设备码一致。Linux 首轮 `1006` 和修复后的日志、Windows 回归及 Tabbit 两次中断恢复见[跨平台记录](../testing/2026-12-28-cross-platform.md#交付版信令和浏览器复测)。

Linux 100 在隔离网络上使用从交付源码构建的信令容器，分别连接交付版和重新构建的 Web 镜像。三轮经 Caddy 的 WSS 均完成登记、授权和关闭。信令重启 290–291 ms 后同一设备码恢复，SQLite 中已兑换邀请仍被拒绝。短期凭据在 coturn 的 UDP、TCP、TLS 连接上各验证 8 次双向数据回传。[容器与中继记录](../testing/2026-12-28-cross-platform.md#自建服务容器验证)

Linux 100 从回传压缩包核验两种入口。交付入口的信令和四项 Web 文件逐字节匹配，源码入口重新编译成功。强制重建信令后两套服务均恢复原设备码，并拒绝重复兑换。Linux 101 和 Windows 74 通过交付版服务完成 UDP、TCP 中继下的双编码切屏和信令恢复。[部署记录](../testing/2026-12-28-cross-platform.md#交付包和源码两种部署入口) · [媒体记录](../testing/2026-12-28-cross-platform.md#交付版服务的局域网-turn-媒体)

第 379 轮联调从第 371 轮交付目录启动 Linux 信令时收到 `PermissionError`。旧 ZIP 的权限为 0644。第 383 轮使用同一份 0644 暂存文件重新打包，`unzip` 后为 0755。Linux 100 直接启动、两次登记、正常关闭、重启及 SQLite 持久化通过。重复条目、缺少信令程序、目录越界、绝对路径、文件缺失及摘要不符六种错误均保留了上一次成功的 ZIP。

## Consequences

直接连接节省中继带宽。设备需维持信令连接，短期重连依赖被控进程的在线状态。自建服务需要持久卷、域名证书及可达的中继地址。联调日志只保留操作类型、错误原因和媒体统计。

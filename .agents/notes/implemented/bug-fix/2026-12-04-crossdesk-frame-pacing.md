# Agent Note: 对齐 CrossDesk 的低延迟调度与数据流

Status: implemented

后续原生 Metal 与两端旧实现清理由[原生后端决定](../../proposed/architecture/2026-12-05-native-metal-cleanup.md)接管相关后端选择，本文其余约束与历史证据保留。

## Problem

原生视频迁移后的 Windows 控制端在同一被控机、同一屏幕的 HEVC 拖拽中仍不连贯。旧 H.264 合成测试没有覆盖实际 HEVC 会话和输入到显示链路。源码确认逐帧 CPU 等复制、交换链等待前选帧、可靠发送阻塞鼠标移动、采集回读、驱动默认编码缓冲和重复限帧等串行点；零丢包日志本身不能证明具体根因。

## Decision

后续[Windows D3D11 媒体方案](../../implemented/architecture/2026-12-05-uu-media-pipeline.md)部分取代 Windows 后端、采集优先级和编码接入；[连接级预算](../../implemented/architecture/2026-12-05-uu-network-control.md)将协议升为 v3；[输入与光标](../../implemented/feature/2026-12-05-uu-input-cursor.md)补充相对累计位移和租约。本篇保留参考链、显示就绪后选帧、独立输入及有界队列的决定和原验证证据，不再据旧测量声明当前 Windows 行为。

保留 Tauri/Vue 和 wgpu。依据用户选定的 CrossDesk 调度与数据流，采用有界异步 GPU 复制、显示就绪后选最新帧、独立鼠标数据报与可靠输入边界、独立原生输入线程，以及 WGC/DXGI GPU 采集到 NV12 编码。协议升为版本 2，双方必须升级，不保留旧客户端兼容分支；Android 保留原生媒体接口并随共享协议升级。dragFullWindows 默认值仍为 false。

参考固定在 CrossDesk fe3b76a9aeb17842b3e45b1bcf11b335a0dd86b0 与 MiniRTC eb20825de6b58335d9e5a14981efc252c6749dec。参考项目 Windows 使用 D3D11VA、BGRA 和 OpenGL；本项目采纳其调度及输入/编码策略，不替换已确认的 wgpu 底座。

## 采集与编码

WGC 优先，DXGI/GDI 兜底。Windows 采集原生格式是 BGRA；网络仍传 H.264/HEVC/AV1 压缩码流，控制端硬解输出 NV12/P010。接收端不存在新增 BGRA 中间转换。不能把“编码器输入 NV12”理解为“屏幕采集已经是 NV12”。

WGC/DXGI 复制到四槽不可变 D3D11 GPU 纹理池。WGC 原帧持有至复制 query 完成，在下一次取帧前归还已完成租约；DXGI 在 ReleaseFrame 前提交复制。上下文启用 D3D11 多线程保护。Media Foundation 共享采集设备，以 VideoProcessor 将 BGRA full BT.709 转为 NV12 limited BT.709，并通过 MF 管理的 2–4 个样本交给编码器。GPU 快路径没有像素回读。

全帧、原分辨率、24 位颜色和硬件编码可走快路径；区域裁剪、CPU 缩放、降色深和软件编码仍通过显式 pixels() 懒回读。回读失败必须报错，不能静默发出错误尺寸。GPU 输入失败重建同编码 CPU 输入实例，并保留禁用标志，配置调整不反复重试失败路径。

MF 明确请求 CBR、LowLatency、零 B 帧和 QualityVsSpeed=0；H.264 用 Baseline，HEVC/AV1 用 Main 4:2:0 8-bit。该选择取代驱动默认质量与 VBR，以降低缓冲和编码工作；代价是相同码率下压缩效率可能下降。待编码原始帧至多一帧，覆盖旧待提交样本，不丢任意压缩参考帧。等待使用高精度可等待计时器，仍保留有界输出等待及停滞失败处理。

采集按绝对截止时间等待，支持取消唤醒，长停顿不产生追赶突发。发布层仅对低于源速率的订阅降采样，最高帧率订阅接收每个已产生帧；否则 WGC 到帧抖动会触发第二次限帧。新 Windows 的 MinUpdateInterval/DirtyRegionMode 未成为必需项，保持 Windows 10/11 支持；脏区域增量需要独立的重建和编码设计，不能仅设置属性代替这轮修复。

## GPU 同步与显示

每个 D3D12 复制槽独占 allocator/list，保留源 AVFrame 到复制 fence 完成。只检查输出帧 fence 不充分：FFmpeg 后续解码可能正在读取该纹理作为参考并改变状态。固定 FFmpeg 配方 4 增加两个窄接口：COPY 队列先等待已提交的全部解码，复制后解码队列等待 COPY 恢复 COMMON；wgpu 图形队列再等待对应复制完成。三处都是 GPU 队列依赖，CPU 不逐帧等待。资源直到 GPU 完成或设备移除才释放。

显示先 acquire 交换链再取最新帧，并重新校验流/窗口归属及代次。一次合并唤醒即可拉取最新画面；失败提交短暂重试，维护唤醒不承担固定刷新时钟。显示阻塞或复制池满时继续解码参考链，只丢弃已解码展示帧。计时区分解码、待显示、acquire、CPU 提交和 GPU 转色缩放，present 返回不等于屏幕扫描输出。

## 输入契约

客户端单一排序器为所有输入分配递增 sequence。相邻同路由移动合并；按钮、键盘、滚轮和 ResetInput 是可靠边界。移动携带其前置 boundary，可靠边界携带最近鼠标位置，即使前序移动丢包仍在正确位置点击。接收端最多保留一个等待可靠边界的未来移动；旧序列、旧边界、旧流代次、旧控制权 revision 均不能重新执行。

排序后独立任务发送最新数据报，可靠写阻塞不阻止鼠标通道。支持原生 UDP、QUIC 和 VNT datagram；纯 TCP 仍可靠发送。数据报类型 101、上限 512 字节，校验会话、来源与 16 字节绑定 token。可靠发送队列和服务端输入队列各最多 128，溢出结束会话并释放按住状态。服务端专用输入线程仅合并相邻移动；复位、关闭和代次切换释放按键/按钮。前端继续单个在途 IPC 与有界批处理，不依赖 rAF。

## Testing

Windows 构建中 protoc 描述符放入 Cargo OUT_DIR，避免启动器暴露不可写系统临时目录时失败；编译/链接仍需有效临时目录。本机 Tauri 启动的链接器曾尝试写 C:/Windows，最终验证使用本机 PowerShell 和专用临时目录，未改变全局环境。

本机 Windows 11 / Intel UHD Graphics 630（31.0.101.2140）通过真实 NV12 颜色比较，Y/UV 对 CPU BT.709 limited 参考的平均绝对差分别为 0.106/0.327。回读仅在该测试比较阶段发生。H.264/HEVC GPU 输入各编码 300 帧，逐帧检查没有 CPU 像素缓存；CPU 输入也完整产出 300 帧。

同一移动测试窗口、1080p60 目标、12 Mbps、去除前 10 帧，HEVC GPU/CPU 输入编码 P95 为 12.54/26.53 ms，吞吐 56.59/48.59 fps；H.264 为 11.88/24.02 ms、56.33/50.60 fps。这里 CPU 对照已使用新的低延迟参数，并非整个旧版本基线。测试有全局 1 ms 计时请求以驱动动画，正式采集与编码使用线程自己的高精度计时器。结果不承诺稳定 60 fps，不包含网络、输入或扫描输出延迟。

8 项显式原生渲染测试通过，包括 H.264/HEVC 硬解、三种软解、转色/裁剪/步长、分辨率和设备恢复，以及占满四槽后继续维护参考链、释放后恢复、重复关闭 20 次。原 HEVC 强制关键帧测试在新编码设置下通过，断言未弱化。鼠标排序、丢包位置、ResetInput、阻塞可靠队列及 UDP/QUIC 收发的回归测试随源码保留。完整本机检查及打包结果见[验证文档](../../../../docs/native-video.md)。

真实 WGC/MF 输出的 HEVC/H.264 1080p60 各 300 帧，在 Release 下分别完成 D3D12VA 与软件解码、wgpu 提交及 GPU 完成等待，共 1200 帧且 flush 无残留。HEVC 硬解串行整帧工作 P95 为 9.24 ms、H.264 为 6.90 ms；不含网络、输入或扫描输出，不能代表实际会话帧间隔。原始分布与输入码流哈希一并保存在验证报告。

当前便携包使用 `crossdesk-portable.zip` 后缀，与旧迁移包区分。包内 EXE 与本轮 portable Release 文件哈希一致，12 个 DLL 与配方 4 SDK 一致；隔离配置及系统 PATH 启动通过，依赖从包内加载。该检查仍依赖系统已安装的 WebView2，不能代替干净 Windows 安装验收。安装版应用及服务也已用本轮源码编译，并生成 NSIS 3.13 安装器；自动下载超时后改用 SHA-1 与 Tauri 固定值一致的官方 NSIS 归档和插件，安装流程未运行。构建临时缓存不进入版本控制。

## 历史审计

活跃笔记只命中[原生渲染迁移](../architecture/2026-12-04-native-video-rendering.md)，属于部分重叠并互链：平台、模块和 UI 边界继续成立；CPU 复制等待、保持旧编码行为及旧协议由本篇取代。用户明确取消旧客户端兼容，所以不再保留提案里的兼容分支。没有其他 proposed/rejected 记录需要清理。

## Alternatives considered

- D3D11VA/OpenGL/WGL：最接近参考实现的图形调用，但用户明确保留 wgpu；同步和调度修复无需更换 API。
- 保留 CPU 等待每次 GPU 复制：资源释放证明简单，但将解码线程与 GPU 完成串行；改为有界租约和双向队列同步。
- 只调整缓冲阈值：改动小，但无法消除回读、编码缓冲和输入阻塞；任意丢压缩帧还会破坏参考链。
- 为旧协议保留可靠输入分支：可减少升级范围，但增加两套顺序语义；用户明确无需兼容，统一版本 2。
- 只加埋点：有助于归因，但用户已要求修复确认的串行点；改动同时提供计时和回归，不预先宣称达到 CrossDesk 流畅度。

## Consequences

采集/编码、输入和显示之间减少串行等待，资源池和队列有界。代价是 FFmpeg GPU 队列同步小补丁、D3D11 视频处理器与 MF 样本生命周期，以及双通道输入顺序契约；升级需要更换两端。区域/缩放仍有 CPU 回读，不能宣称所有采集模式零回读。

当前没有 Mac，Apple Silicon 编译/签名/窗口验收和线上双平台 CI 未验证。没有两机网络、原版 CrossDesk 同条件采样、高速摄影、长期显存曲线或干净系统安装验收，不能认定端到端卡顿全部消除。扫描输出与提交绘制的差异保留在统计和验收说明里；后续实机数据优先用于定位剩余开销。

## 参考源码

- [CrossDesk 显示唤醒与取帧](https://github.com/kunkundi/crossdesk/blob/fe3b76a9aeb17842b3e45b1bcf11b335a0dd86b0/apps/desktop/src/gui/application/gui_application.cpp)
- [CrossDesk 原生输入执行](https://github.com/kunkundi/crossdesk/blob/fe3b76a9aeb17842b3e45b1bcf11b335a0dd86b0/apps/desktop/src/gui/features/input/remote_input_dispatcher.cpp)
- [MiniRTC Windows MF GPU 编码](https://github.com/kunkundi/minirtc/blob/eb20825de6b58335d9e5a14981efc252c6749dec/src/media/video/encode/wmf/wmf_video_encoder.cpp)

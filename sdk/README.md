# VNT Remote C SDK

Windows x64、macOS arm64 和 Ubuntu 24.04 x86_64 使用相同的 C ABI。SDK 包包含统一头文件、动态库、CMake 工程和 C++ 示例。Windows 将 DLL 和导入库放在 `lib/`，Linux 的 `Depends` 列出所需的系统库包。macOS 使用 Apple Silicon、macOS 14 或更新版本。

## 构建与连接

从解压后的 SDK 根目录运行以下命令。Windows 使用 Visual Studio C++ 工具链，macOS 使用 Xcode Command Line Tools，Ubuntu 需要 C/C++ 工具链和 `libx11-dev`。

```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
```

预编译的示例在 Windows 包的 `lib/vnt_example.exe` 及 Linux、macOS 包的 `bin/vnt_example`。用 `--version` 核查加载的动态库。自行构建时，Windows 的输出位于 `build/Release/`，单配置生成器输出位于 `build/`。示例从标准输入读取一行 JSON。将以下参数写入临时文件并替换地址和访问密码，再运行 `build/vnt_example frames 5 < client.json`。

```json
{ "host": "192.168.1.20", "port": 29875, "password": "", "codecs": ["h264", "hevc"] }
```

- `frames` 获取默认 YUV 帧，`bgra` 请求 BGRA 8 位输出。两种模式都会用 [verify_planes](example.cpp) 直接读取首帧的各个平面，按有符号步长逐行核对 `vnt_frame_read` 的紧密副本。后续帧仅复制可见像素。宿主直接上传纹理时可以在释放前使用各平面的指针与步长。
- `view` 演示绑定 HWND、CAMetalLayer 或 Xlib 窗口，并在窗口所属线程调用尺寸更新和呈现。SDK 的 `VNT_WAYLAND` 可绑定宿主的 `wl_display` 和 `wl_surface`。
- `host` 启动被控。参数包括 `port`、`password`、`monitorIndex`、`allowControl`、`clipboard`、`audio` 和 `hardwareEncode`。指定屏幕时用 `VNT_MONITORS` 返回的 `index`，省略时 macOS 选择主显示器，Windows 和 Linux 使用索引 0。macOS 仅允许 VideoToolbox 硬件编码。请省略 `hardwareEncode` 或传 `true`，传 `false` 时 `vnt_host_start` 返回 `VNT_ERROR`，可调用 `vnt_last_error` 读取原因。macOS 的屏幕录制和键鼠权限属于加载 SDK 的应用。在 Wayland 中先完成系统共享授权。

## 帧与会话

初始化 `VntVideoFrame.struct_size` 后调用 `vnt_frame_acquire`。`VNT_AGAIN` 表示当前没有新画面，调用者可在下一次绘制或轮询时重试。平面地址在 `vnt_frame_release` 成功前有效，按每个平面的有符号字节步长读取。每个会话最多保留三张，释放后才能继续获取。`vnt_frame_read` 将可见像素写入宿主内存，按 Y、U、V 或 Y、UV 顺序紧密排列。负返回值的诊断可通过 `vnt_last_error` 读取。

默认输出根据解码结果交付 NV12、I420、P010、I444 或 I44410。使用 `pixel_format`、`bit_depth`、`color_matrix`、`color_range`、`color_primaries` 和 `color_transfer` 配置显示。用 `stream_id`、`generation` 和尺寸更新渲染状态。独立光标通过 `vnt_event_poll` 交付。`vnt_query` 可获取会话和渲染统计、被控状态、屏幕、音频设备和 VNT 对端。

每张帧的 `frame_id` 只在本次租约内有效。释放后，同一会话可把这块内存交给下一张帧。需要跨帧保留像素时，先调用 `vnt_frame_read` 复制再释放。切换屏幕、分辨率或输出格式后，旧租约仍由原会话释放。

C ABI 的句柄调用由宿主串行化。关闭时先释放帧租约和解绑表面，再断开会话，最后销毁引擎。[完整接口](include/vnt_remote.h)

## 取帧性能

通过 `vnt_query` 查询 `VNT_SESSION_STATS` 时，`frameOutput` 记录当前会话已交付的帧数 `delivered`、可见像素字节数 `bytes` 和未释放的租约数 `held`。`lastCaptureStartUs` 是最近一次取帧对应的源端采集时间，缺失时为 `null`。同一源的独立画面按有效采集时间去重。

`preparation` 统计最近 600 张成功交付画面的准备耗时，分位数单位为毫秒。`totalPreparationUs` 累计工作线程准备像素的微秒数。硬解 YUV 包括按需回读，BGRA 包括色彩转换。宿主轮询等待和显式 `vnt_frame_read` 复制在调用端单独计时。在固定输出模式下对两次快照做差，用新增字节数除以测量时长得到可见像素吞吐量。

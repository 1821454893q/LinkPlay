# 上游源码参考与实现边界

[操作说明](../README.md) · [技术架构](architecture.md)

LinkPlay 的 Windows 双机连接由仓库内的 Rust 代码实现，运行时不依赖 Sunshine、Moonlight 或 moonlight-common-c 的可执行文件、库或服务。上游只用于理解成熟串流程序的模块划分、资源生命周期和边界处理。当前协议是 LinkPlay 自有加密 UDP 视频和 TCP + Noise 控制通道，与 GameStream 不兼容。

控制端在 [target.rs](../src-tauri/src/target.rs) 中通过 Windows 系统解析 Tailscale MagicDNS 设备名，只选取 100.64.0.0/10 内的 IPv4。参照下表 Moonlight session.cpp 和 moonlight-common-c VideoStream.c 的会话地址使用方式，TCP 握手和 UDP 协商复用同一地址。Sunshine 侧的监听及授权流程无需随名称解析改变。已用本机 Tailscale 短名和完整域名验证解析及 TCP、UDP 自连，跨设备串流待验证。

| LinkPlay 模块 | 参考的上游逻辑 | 当前实现与差异 |
| --- | --- | --- |
| [capture.rs](../src-tauri/src/capture.rs) | [Sunshine display_vram.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/platform/windows/display_vram.cpp) 跟踪显存纹理与采集资源释放 | [duplication.rs](../src-tauri/src/duplication.rs) 在主屏所属适配器上创建 D3D11 设备，跳过仅光标通知，复制纹理后释放帧。按行跨度缩放 BGRA，通过 Rust 绑定调用 OpenH264 软件编码库。DXGI 不可用时回退 GDI |
| [protocol.rs](../src-tauri/src/protocol.rs) | [moonlight-common-c Connection.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/Connection.c) 区分握手、传输与关闭 | 使用 `Noise_XX_25519_ChaChaPoly_BLAKE2s` 建立会话密钥，随后核对六位访问码；没有实现 GameStream RTSP/控制/视频协议 |
| [session.rs](../src-tauri/src/session.rs) | [Sunshine nvhttp.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/nvhttp.cpp) 的会话授权与 [Moonlight session.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/c2d0cc27560f5016149ec9d43e74487e29fb7d32/app/streaming/session.cpp) 的连接生命周期 | Rust 线程管理主机监听、客户端连接、分块 H.264 帧与断开；一次只接受一个控制端，开启共享和已连接的控制端离开时刷新访问码，连续五次输错会停止共享 |
| [input.rs](../src-tauri/src/input.rs) | [Sunshine input.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/input.cpp) 与 [common-c InputStream.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/InputStream.c) | 使用 Win32 SendInput 转发绝对鼠标坐标、按钮、滚轮和虚拟键码；主机未授权时丢弃输入，断开时释放已按下的键和按钮 |
| [App.vue](../web/ui/src/App.vue) | [Moonlight Qt session.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/c2d0cc27560f5016149ec9d43e74487e29fb7d32/app/streaming/session.cpp) 的客户端交互分层 | 对照 [VideoStream.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/VideoStream.c) 的完整帧提交逻辑，[video.rs](../src-tauri/src/video.rs) 限制分块大小和解码尺寸，在 Rust 解码 H.264，Vue 仅将 RGBA 绘制到 Canvas |

## 会话回收

对照 Sunshine [rtsp.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/rtsp.cpp) 的 stop 和 join 顺序，以及 Moonlight Qt 的活动会话互斥。LinkPlay 在启动工作线程前检查会话，停止后等待线程退出。接收端按帧设置 5 秒期限，控制端即使只观看也定期发回心跳。两端需使用同一版本。

## 已验证范围

自动化测试 `protocol::tests::encrypted_bidirectional_channel` 检查加密通道。另有错误访问码、失败重试和中止握手后端口重用测试。标记 `ignored` 的实机测试需要当前 Windows 桌面会话：`captures_primary_desktop_as_h264` 检查桌面采集与编码，`streams_desktop_over_authenticated_loopback` 在同一台电脑上用真实 TCP 回环连接两个 LinkPlay 端，检查认证、授权状态、H.264 帧接收、RGBA 解码及尺寸和输入消息发送。执行 `.\linkplay.cmd test-desktop` 也会运行 `switch_roles_after_read_only_stream`，验证同一会话输错访问码后重试、只读模式拒绝发出输入、持续观看超过 5 秒、双方先后停止及角色互换。回环测试不能替代两台物理电脑的防火墙、实际显示和键盘焦点验收。

## 动态画面实测

对照 Sunshine 的 snapshot、release_snapshot 和 [video.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/video.cpp) 的采集与编码节奏。独立实现，未复制上游源码。静止时双方使用心跳，心跳不计入帧率。协议有变更，两端需同步更新。

对照 Sunshine video.cpp 的编码器和码率设置，以及 Moonlight Qt session.cpp 的 VIDEO_FORMAT_H264 协商。LinkPlay 0.3.0 使用 OpenH264 实时屏幕模式。控制端请求 1、2、5、10 或 20 Mbps。发送端保留编码器状态，按时间戳生成 Annex B 码流，定期插入关键帧。接收端顺序解码所有参考帧，仅在显示前丢弃过期画面。目标码率不保证瞬时流量上限。

在 1920×1080 主屏播放小窗口移动色块，输出 1280×720。5 个约一秒的 TCP 回环采样窗口中，上一版 JPEG 质量 58 的视频分块共约 22.0 MB（约 35 Mbps），H.264 设置 5 Mbps 后共约 0.39 MB（约 0.62 Mbps），每秒解码 56–58 帧。H.264 统计含分块头和 Noise 封装，旧版统计不含 Noise 封装，两者均不含 TCP/IP 头。测试场景以静态背景为主，不能代表全屏游戏。

## 接收端绘制

0.3.0 的 H.264 本机测试窗口预热后 11 次采样均为 58–59 FPS。以下为改用 H.264 前的显示链路对照。参考 Moonlight Qt 的 SDL_CODE_FRAME_READY，使用 requestAnimationFrame 调度，每次只发出一次取帧请求。在同一台 Windows 开发机上，临时只读回环窗口显示动态内容，二进制 IPC 传 RGBA 实测绘制 19–21 FPS。改用 WebView2 共享缓冲区后，预热后 11 个采样窗口绘制 42–59 FPS。此数值统计 Canvas 提交，不代表物理显示器呈现率或广域网体验。

## 硬件 H.264

对照 Sunshine [nvenc_base.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/nvenc/nvenc_base.cpp) 的低延迟模式、码率和 IDR 处理。LinkPlay [hardware.rs](../src-tauri/src/hardware.rs) 通过 Windows Media Foundation 选择支持 NV12 → H.264 的异步硬件 MFT，使用系统内存提交 NV12，校验首个 Annex B 关键帧。未实现 GPU 纹理直通。初始化、事件超时或编码错误会切回 OpenH264。被控端显示实际编码路径。

本机 GT 1030 的 hardware_probe 枚举到 0 个兼容硬件 MFT，验证了软件回退。硬件输出、耗时与不同驱动兼容性待验证。

## UDP 与丢包恢复

对照 [Sunshine stream.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/stream.cpp) 的分片、纠错、分批发送和 [RtpVideoQueue.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/RtpVideoQueue.c) 的乱序处理。LinkPlay 使用自有分组 XOR，每 8 个数据包附加 1 个校验包，单组最多修复 1 个丢包。上游采用 Reed-Solomon。单个 UDP 负载最大 1182 字节。会话密钥经 Noise 通道交付，按帧号和分片号使用 ChaCha20-Poly1305 认证，重连重新生成密钥。接收窗口 5 帧，缺片等待 45 ms。仍在持续到达的最新帧按最后进展计时，避免低带宽下误丢正在发送的关键帧。

对照 [VideoDepacketizer.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/VideoDepacketizer.c) 的参考帧失效处理。丢失不可修复的帧时请求 IDR，丢弃依赖丢失参考帧的画面。控制通道通知已发送帧号，用于发现整个尾帧丢失。持续约 1 秒没有恢复则切换到 TCP 并重新请求关键帧。键鼠、配对与反馈始终经 TCP 发送。未实现公网发现、打洞或中继。

实测通过 UDP 真实套接字回环、分片乱序与重复、篡改拒收、逐个分片模拟丢失、组内丢失两个分片、末帧全丢、IDR 请求及切回 TCP。见 [udp.rs](../src-tauri/src/udp.rs) 和 [transport.rs](../src-tauri/src/transport.rs) 的测试。桌面采集测试也确认实际协商 UDP，并在主动要求回退后继续收到解码画面。

## 0.4.0 网络反馈与实测

参考 [ControlStream.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/ControlStream.c) 的 lossStatsThreadFunc 和 RTT 追踪、Sunshine stream.cpp 的包发送节奏、Moonlight Qt session.cpp 的网络状态提示。以下算法与阈值由 LinkPlay 自行实现。

- 控制通道约每 250 ms 采样，统计往返时间、UDP 相对传输延迟、已修复分片及丢失帧数。相对延迟以会话最低值为基准，无需两端时钟同步。界面 RTT 包含应用调度时间，不能代表操作到显示的端到端延迟。
- 遇到丢帧、较高纠错比例或连续排队时，目标码率降至当前值的 70%，下限 500 kbps。连续四次稳定反馈后逐步加回，上限取自用户选择。调整 Windows ICodecAPI 或 OpenH264 运行时参数。UDP 按包含冗余数据和 IPv4/UDP 头的大小安排发送时间，允许短暂突发。目标值不保证瞬时带宽。
- 默认每 1800 帧设置周期关键帧，发生不可修复丢失时单独请求 IDR。动态检测依赖接收端反馈，未实现路由探测、带宽预留或公网中继。

本机测试结果如下。

1. 控制器模拟往返时间从 30 ms 升至 95 ms，并加入分片恢复和整帧丢失，目标从 5000 降到 1200 kbps，持续稳定后升回 5000 kbps。
2. 临时只读回环窗口在 5 Mbps 上限下，连续 10 帧各丢首片并额外丢失 1 个完整帧。接收端修复 10 片，报告丢失 1 帧，维持 UDP。目标降至 2450 kbps 后逐步回升，恢复后有两个 59 FPS 窗口。该次运行还出现 1 FPS 的低活动采样。
3. 独立移动色块和动态窗口、主屏 1920×1080、输出 1280×720、上限 1 Mbps。定期关键帧间隔从 180 调到 1800 后，首个有效绘制窗口 32 FPS，随后十个一秒窗口 58–59 FPS。此测试时长未覆盖新的完整周期。使用软件编码、本机回环，不能外推到真实公网和高运动游戏。

## 后续参考方向

- 低延迟阶段优先对照 Sunshine 的显存纹理直通硬件 H.264 编码，减少 CPU 回读。
- 音视频同步、多显示器坐标映射待开发。拥塞控制、丢包恢复还需要真实跨机网络验证。未完成前不把手机兼容或生产级远程桌面列为已实现。
- 安全加固需要带外认证主机身份或 PAKE。当前随机访问码能够阻止普通误连，但不能抵抗能主动中间人篡改握手的攻击者。

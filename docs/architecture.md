# LinkPlay 技术架构

[项目说明](README.md) · [上游参考与边界](interop.md)

## 已实现的原生连接链路

```mermaid
flowchart LR
  UI[Vue 界面] -->|Tauri 命令与RGBA| S[Rust Session]
  S -->|DXGI / GDI| C[主显示器采集]
  C -->|BGRA / H.264| S
  S -->|加密视频| P[UDP 优先 / TCP 回退 47991]
  P -->|H.264 帧| S2[Rust 客户端 Session]
  S2 -->|Rust 解码 RGBA| UI2[Canvas 画面]
  UI2 -->|鼠标与键盘事件| S2
  S2 -->|Noise 加密输入| P
  P --> S
  S -->|授权时 SendInput| I[Windows 桌面输入]
```

| 模块 | 入口 | 责任 |
| --- | --- | --- |
| 界面 | [App.vue](../web/ui/src/App.vue) | 显示共享状态、访问码、远程桌面像素；采集鼠标、滚轮与键码并轮询状态 |
| 会话 | [session.rs](../src-tauri/src/session.rs) | 监听与连接、访问码认证、帧分块、停止清理、权限检查与统计 |
| 加密通道 | [protocol.rs](../src-tauri/src/protocol.rs) | Noise XX 握手；每条消息 ChaCha20-Poly1305 加密并带完整性校验 |
| 采集编码 | [capture.rs](../src-tauri/src/capture.rs) | DXGI 优先，GDI 回退。采集 Windows 主显示器，缩放至最大 1280 宽并编码 H.264 |
| 视频传输 | [transport.rs](../src-tauri/src/transport.rs)、[udp.rs](../src-tauri/src/udp.rs) | 控制通道协商 UDP、分片认证、纠错与关键帧恢复 |
| 自适应码率 | [congestion.rs](../src-tauri/src/congestion.rs) | 往返与相对延迟采样、丢包反馈、动态调整编码器和 UDP 发送节奏 |
| 输入 | [input.rs](../src-tauri/src/input.rs) | 主屏坐标映射到虚拟桌面，SendInput 注入鼠标、滚轮、键盘，断线释放按键 |
| 应用入口 | [main.rs](../src-tauri/src/main.rs) | Tauri 初始化及命令注册；不启动外部串流进程 |

## 一次连接

1. 主机 `start_host(control)` 绑定 `0.0.0.0:47991`，生成六位随机访问码，状态进入 `listening`。
2. 客户端 `connect(ip, pin, mbps)` 在 5 秒内连接目标并完成 Noise XX 握手。之后在加密消息内提交访问码；主机不匹配就拒绝，匹配后返回画面尺寸和键鼠权限。
3. 主机创建采集器，按最高 60 FPS 的节奏抓取桌面。DXGI 没有新画面时使用独立心跳维持连接。UDP 视频独立加密每个分片并附带纠错包。TCP 回退时按 60,000 字节分块，客户端在 video.rs 校验分块、重组并解码 H.264，通过 Tauri `Response` 返回宽高。接收电脑使用 WebView2 只读共享缓冲区传递 RGBA，运行时不支持时回退到 IPC 完整帧。此缓冲区仅供同一台电脑上的本地显示链路使用，跨设备仍通过网络发送压缩数据。
4. 客户端仅在画面元素收到事件且主机已授权时发送输入；主机再次检查授权后注入。停止共享或断开销毁连接，输入线程释放所有按住的键和按钮。

## 当前限制

- 仅采集主显示器，D3D11 复制后仍需回读到 CPU 缩放和色彩转换，再交给硬件 MFT 或 OpenH264 编码，目标码率根据控制端设置的上限和实时网络反馈调整，瞬时码率会随内容变化。
- 访问码经加密通道传送，阻止没有访问码的连接。Noise XX 本身不认证主机身份，主动中间人仍可伪装；目前只适合可信局域网验证。
- 一次仅一个控制端。没有持久绑定、会话恢复、剪贴板、文件、音频、多屏选择或 D3D11 渲染。
- 输入依赖 Windows 交互桌面和目标窗口权限。管理员窗口、安全桌面和锁屏下 SendInput 可能无效。
- 尚无安装包、自动更新或防火墙自动配置；`package.ps1` 生成便携 ZIP。

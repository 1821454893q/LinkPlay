# LinkPlay 技术架构

[项目说明](README.md) · [本地预览任务](capture.md)

## 已实现的调用链

[App.vue](../web/ui/src/App.vue) 在挂载或点击“重新检测”时执行 `refresh()`。浏览器模式直接显示提示。桌面模式执行 `invoke<number>('display_count')`，由 [main.rs](../src-tauri/src/main.rs) 注册的同名命令调用 `GetSystemMetrics(SM_CMONITORS)`，返回活动显示器数量。调用抛错时界面显示“检测失败”。

这个数字不包含显示器名称、坐标和分辨率，不能用于确定要共享的屏幕。单元测试只检查数量大于零，不能证明 Vue 已渲染或画面采集成功。

| 边界 | 工程入口 | 责任 |
| --- | --- | --- |
| 界面 | [web/ui/src/main.ts](../web/ui/src/main.ts) | Vue 3 + TypeScript，负责界面状态与用户操作 |
| 桌面窗口 | [tauri.conf.json](../src-tauri/tauri.conf.json) | 提供窗口参数，Rust 在 setup 中创建窗口。调试版数据写到可执行文件旁的 webview-data |
| 原生逻辑 | [Cargo.toml](../src-tauri/Cargo.toml) | Tauri 2 + Rust，通过 windows-sys 调用 Win32 |
| 构建 | [package.json](../package.json) · [build.rs](../src-tauri/build.rs) | Vite 构建前端，Cargo 编译 Rust。GNU 构建仅在资源编译步骤引入本机 MinGW 目录 |

[engine.rs](../src-tauri/src/engine.rs) 用 Windows Job Object 管理便携引擎。Sunshine 2026.914.233613 使用 -0 从标准输入接收 PIN，-1 仅保留本轮配对，配置只提供 Desktop。Moonlight Qt 6.2.0 使用 pair 和 stream 命令。连接状态依赖该版本英文输出，升级时须复测。停止会终止进程，尚未实现逐次连接确认、动态撤权和选屏。

## 目标架构（尚未实现）

Vue 通过 Tauri 命令发起操作，通过事件接收状态、错误和低频统计。Rust 管理会话和媒体资源。原始视频帧留在原生层，避免逐帧转换为 Base64 或 JSON。

```mermaid
flowchart TD
  UI[Vue 操作界面] -->|命令| S[Rust 会话管理]
  S -->|状态与统计| UI
  S -->|授权后启动| C[指定屏幕采集]
  C --> P[本地预览]
  C --> E[视频编码]
  E --> T[加密媒体传输]
  T --> D[对端解码与呈现]
  S -->|单独授权| I[输入与音频管理]
```

| 拟建模块 | 职责与方案 | 何时决定 |
| --- | --- | --- |
| display / capture | 枚举输出，优先验证 DXGI Desktop Duplication，WGC 作为备选 | M1 对照多屏和设备切换结果 |
| render | D3D11 原生预览，维护纹理生命周期 | M1 验证窗口缩放和资源回收 |
| codec | 先验证 H.264，按设备选择 NVENC、AMF 或 Intel 硬件编码。再评估 HEVC、AV1 | M2 根据可用性、画质和耗时选型 |
| transport | 优先兼容 Sunshine / Moonlight 的 GameStream 协议，见[源码与集成方案](interop.md) | 首版先测 Windows 双机，网页传输另行评估 |
| session / input | 会话身份、授权、坐标映射和断线清理 | 首版验证 Windows 只读与控制，后续验证手机 |
| audio / storage | WASAPI 系统音频、Opus 编码，按需引入 SQLite 保存偏好 | 需要音频或持久化时再引入 |

### 运行约束

- 本机预览与对外共享分开。预览不开放网络监听。只有会话被接受且共享范围已确认，才向对端发送画面。
- 采集与显示独立运行。预览处理不过来时只保留最新可用帧，记录覆盖次数。编码后的参考帧有依赖关系，不能照搬该策略。
- Rust 管理授权，实际执行输入的引擎必须逐次核对会话和权限。停止、断线、锁屏或权限撤销时拒绝后续输入，清理未释放的按键和鼠标按钮。
- 默认日志只保留阶段、错误码和汇总指标，不记录屏幕内容、按键、配对凭据或会话密钥。

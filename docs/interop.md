# Sunshine 与 Moonlight 互通方案

[路线图](README.md) · [技术架构](architecture.md)

目标是 Windows 上一次安装 LinkPlay，就能在同一界面切换“允许被控”和“控制其他设备”。首版先交付被控能力，手机直接使用现有 Moonlight。后续补齐 Windows 控制端。用户无需另外安装、启动或配置两套桌面软件。

## 源码入口

以下链接固定到本次核对的版本。进入具体模块开发时再追踪对应函数、错误分支和资源释放路径。

| 功能 | 参考源码与要点 |
| --- | --- |
| 主机识别和配对 | [Sunshine nvhttp.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/nvhttp.cpp) 对照 [Moonlight nvpairingmanager.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/c2d0cc27560f5016149ec9d43e74487e29fb7d32/app/backend/nvpairingmanager.cpp)，检查主机身份、PIN 配对、证书保存和取消配对 |
| 桌面会话 | [Moonlight nvhttp.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/c2d0cc27560f5016149ec9d43e74487e29fb7d32/app/backend/nvhttp.cpp) 对照主机的 /serverinfo、/pair、/applist、/launch、/resume、/cancel。首版只提供 Desktop，禁用任意命令启动 |
| Windows 采集和编码 | [Sunshine display_vram.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/platform/windows/display_vram.cpp) 与 [video.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/video.cpp)，跟踪所选输出、显存纹理、编码器选择和关键帧请求 |
| 协商和传输 | [Sunshine rtsp.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/rtsp.cpp) 与 [stream.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/stream.cpp)，对照 [common-c Connection.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/Connection.c) 的 RTSP 握手、媒体通道启动和失败清理 |
| 客户端呈现 | [Moonlight Qt session.cpp](https://github.com/moonlight-stream/moonlight-qt/blob/c2d0cc27560f5016149ec9d43e74487e29fb7d32/app/streaming/session.cpp) 调用 LiStartConnection，沿 [VideoStream.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/VideoStream.c) 追踪接收、重组和解码回调。手机端行为以实机为准 |
| 反向输入 | [InputStream.c](https://github.com/moonlight-stream/moonlight-common-c/blob/44e770af3c04c440bca21856785bde3e936bf163/src/InputStream.c) 对照 [Sunshine input.cpp](https://github.com/LizardByte/Sunshine/blob/2154659d54ff1ae3a5c12e7e0b9bab53403d9601/src/input.cpp)，验证鼠标坐标、按键状态和断线释放 |

## 集成顺序（待验证）

1. 优先做 Sunshine 随附独立进程的可行性验证。由 Rust 管理启动、独立配置、状态和退出，Vue 提供唯一操作入口。先核实上游许可、再分发要求、依赖和运行权限，再决定打包方式。避免先重写整套协议。
2. 在局域网先跑通手机手动添加 IP、配对、列出 Desktop。再验证选屏、H.264 串流和输入。并行保留 M1 本地预览作为选屏验证，串流时由主机引擎采集，避免重复抓屏。
3. 验证能否在发送首帧前逐次确认、独立拦截输入并立即停止。若独立进程无法满足，评估修改主机引擎，在实际发送和输入执行处检查权限。仅切换 Vue 状态不能作为权限控制。
4. Windows 控制端优先评估通过原生接口复用 moonlight-common-c，由 LinkPlay 实现配对界面、解码显示和输入转发。分别记录上游版本和许可证，验证回调生命周期后再集成。

## 首版手机验收（尚未执行）

- 在未另装 Sunshine 和 Moonlight Qt 的 Windows 电脑安装 LinkPlay。默认不监听，开启共享后手机 Moonlight 可手动添加局域网 IP。错误 PIN 或拒绝配对不能建立信任。
- 正确配对后选择 Desktop。电脑拒绝本次连接时无画面，接受后只显示指定屏幕。分别验证主屏和副屏，拔线不切换到其他屏幕。
- 只读时触控无效。电脑授权后用手机移动指针、点击、拖动、键盘输入。撤销后仍能观看，无法继续操作。
- 按住按键时断网，确认按键释放。测试重新连接、电脑主动停止、解除配对和退出，检查无残留共享，解除配对后须重新配对。
- 记录手机系统、Moonlight 版本、显卡、分辨率、帧率、网络和各项结果。先测局域网，再测虚拟局域网。桌面客户端测试不能替代手机实测。

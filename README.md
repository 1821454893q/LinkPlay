# LinkPlay

[上游源码参考与实现边界](docs/interop.md) · [项目说明与路线图](docs/README.md) · [技术架构](docs/architecture.md) · [M1 本机双屏预览与验收](docs/capture.md)

## Windows 双机原生测试版


两台 x64 Windows 电脑使用同一个 LinkPlay，不安装、不打包、不调用 Sunshine 或 Moonlight 可执行文件。运行 `linkplay.exe` 时保留同目录 `WebView2Loader.dll`，WebView2 使用系统运行时。共享时使用 TCP 和 UDP `47991`，首次使用时 Windows 防火墙可能询问局域网访问权限。

1. 被控电脑选择“允许被控”。需要远端键鼠时勾选授权，再点击“开启共享”，界面会显示本机 IPv4 和随机六位访问码。
2. 控制电脑选择“控制其他设备”，输入被控端的 IPv4 和六位访问码，点击“连接桌面”。两端使用 Tailscale 时，控制端启用 [MagicDNS](https://tailscale.com/docs/features/magicdns) 解析后也可输入设备短名（如 `game-pc`）或完整域名（如 `game-pc.example.ts.net`）。短名冲突时请用完整域名或 Tailscale IPv4。
3. 已授权时点击远程画面取得键盘焦点后移动鼠标、点击或输入。两端请使用同一版本。局域网或可信虚拟局域网内优先使用加密 UDP 视频，探测失败时自动回退 TCP。控制端选择码率上限，默认 5 Mbps。网络拥塞时自动下调目标码率，网络恢复后逐步上调。界面显示传输方式、控制通道往返耗时、实际视频流量和纠错统计。当前自有协议不兼容手机 Moonlight。
4. 任一端停止或断开时释放已按下的键盘键和鼠标按钮；断开后被控端会显示新的访问码。连续五次输错会停止共享。

0.4.0 只采集 Windows 主显示器，画面宽度最大 1280，动态画面上限 60 FPS。H.264 优先使用硬件编码，无法使用时自动切换为软件编码。优先使用 DXGI Desktop Duplication，无法启用时回退 GDI。静止时 DXGI 跳过重复帧，帧率会下降。多屏选择、音频、穿透和公网部署尚未实现。目前仅适合可信网络验证。UDP 视频使用独立会话密钥加密，控制通道通过 Noise 加密。握手缺少独立的主机身份认证，请勿将端口直接暴露到公网。

运行 `.\linkplay.cmd build` 即可生成 `build\linkplay.exe`、`WebView2Loader.dll`、`README.md` 和 `build\LinkPlay.zip`。再次构建会覆盖同名文件，不保留历史版本。`buidl` 和 `package` 也可执行同一操作。Sunshine、Moonlight Qt 与 moonlight-common-c 仅作为实现逻辑参考，见[互通与参考边界](docs/interop.md)。
## 本机启动

在 E:\rust\projects\LinkPlay 下运行下列命令。

| 命令 | 用途 |
|---|---|
| `.\linkplay.cmd editor` | 打开安装了 Rust、Vue、Tauri 扩展的独立 VS Code 窗口 |
| `.\linkplay.cmd run` | 构建并启动内嵌前端的调试版，不依赖 Vite 服务 |
| `.\linkplay.cmd dev` | 启动桌面开发模式，自动启动 Vite，按 Ctrl+C 退出 |
| `.\linkplay.cmd test` | 运行 Rust 单元测试 |
| `.\linkplay.cmd build` | 构建内嵌前端的调试版并覆盖 build 目录中的程序与便携 ZIP |
| `.\linkplay.cmd test-desktop` | 在已登录的 Windows 桌面执行采集、回环串流、交换角色及零滚轮输入测试 |
| `npm.cmd run dev` | 单独预览前端，端口 1420，不能与桌面开发模式同时运行 |

VS Code 里按 F5 构建并运行内嵌前端的调试版（.\linkplay.cmd run），不依赖本地端口，Ctrl+Shift+B 构建。重新构建前请先关闭运行中的程序。F5 不附加 Rust 断点调试器。生成的程序在 build 下，保留同目录 WebView2Loader.dll。

## 开发环境

OpenH264 作为软件编码回退和接收端解码器，从源码静态编译，本机使用 MinGW g++、ar 和 NASM，其他机器需配置对应的 C++ 工具链。共享 Rust 环境位于 E:\rust\toolchain，包含 cargo、rustup 和 bin。双击其中的 enable-rust.cmd 可注册到当前用户，完成后重启终端和 VS Code。项目 build 目录保留 extensions 和 vscode-data。该目录未纳入版本管理，清理构建结果时请保留。只清除 Rust 编译产物可在项目终端运行 `cargo clean --manifest-path src-tauri/Cargo.toml`。

Rust 使用 stable-x86_64-pc-windows-gnu。E:\rust\toolchain\bin 中的 as.exe 和 dlltool.exe 来自本机 E:\c++\mingw64\bin。仅资源编译时通过 LINKPLAY_RESOURCE_BIN 引入完整的 MinGW 目录。避免把该目录提前加到全局 PATH，以免替换 Rust 自带的链接器。

迁移到其他机器时可安装 Rust MSVC、Visual Studio Build Tools 和 Windows SDK，执行 `npm.cmd ci` 和 `npm.cmd run tauri dev`。本机专用脚本和 VS Code 路径需按新机器调整。

## Git 提交约定

使用支持 [AGENTS.md](AGENTS.md) 的编码助手时，每个独立功能、修复或文档变更验证通过后立即进行一次本地提交，配套测试随功能提交。开始新会话时请打开 LinkPlay 根目录。普通编辑器保存文件不会自动生成提交，远程推送需单独授权。

## 编解码库

LinkPlay 通过 openh264-rs（Ralf Biedert，BSD-2-Clause）调用 Cisco OpenH264。编解码库随程序静态链接。

```text
Copyright (c) 2013, Cisco Systems
All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice, this
  list of conditions and the following disclaimer in the documentation and/or
  other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

# LinkPlay

[Sunshine 与 Moonlight 互通方案](docs/interop.md) · [项目说明与路线图](docs/README.md) · [技术架构](docs/architecture.md) · [M1 本机双屏预览与验收](docs/capture.md)

## Windows 双机便携测试版

两台 x64 Windows 电脑分别解压原始 ZIP 到可写目录，启动 linkplay.exe。保留 engines 和 WebView2Loader.dll，使用系统 WebView2 运行时。只在可信局域网测试，程序不自动修改防火墙。

1. 被控端选择“允许被控”。需要操作时勾选键鼠权限，再开启共享，等到显示等待连接。
2. 控制端填写对方同网段的 IPv4，点击“配对设备”。Moonlight 窗口显示四位 PIN，在被控端输入确认。
3. 控制端关闭配对成功提示，点击“连接桌面”。默认共享 Sunshine 选定的桌面。结束时被控端点击“停止共享”。
4. 同一次共享内已配对设备可重连。更改权限需停止共享并重新配对。每次主动配对会清空内置客户端的主机列表。请勿复制已运行的目录给其他设备，其中包含本机身份凭据。

开发时先运行 .\prepare.ps1 下载并校验两个便携组件。执行 .\linkplay.cmd build 后运行 .\prepare.ps1 -Package，从干净的上游压缩包生成个人测试 ZIP。使用 [Sunshine](https://github.com/SunshineStream/Sunshine/releases/tag/v2026.914.233613) 与 [Moonlight Qt](https://github.com/moonlight-stream/moonlight-qt/releases/tag/v6.2.0)。公开分发前需另行核对许可和对应源码交付。
## 本机启动

在 E:\rust\projects\LinkPlay 下运行下列命令。

| 命令 | 用途 |
|---|---|
| `.\linkplay.cmd editor` | 打开安装了 Rust、Vue、Tauri 扩展的独立 VS Code 窗口 |
| `.\linkplay.cmd run` | 构建并启动内嵌前端的调试版，不依赖 Vite 服务 |
| `.\linkplay.cmd dev` | 启动桌面开发模式，自动启动 Vite，按 Ctrl+C 退出 |
| `.\linkplay.cmd test` | 运行 Rust 显示器检测测试 |
| `.\linkplay.cmd build` | 构建带内嵌前端的调试版程序，不制作安装包 |
| `npm.cmd run dev` | 单独预览前端，端口 1420，不能与桌面开发模式同时运行 |

VS Code 里按 F5 构建并运行内嵌前端的调试版（.\linkplay.cmd run），不依赖本地端口，Ctrl+Shift+B 构建。重新构建前请先关闭运行中的程序。F5 不附加 Rust 断点调试器。生成的程序在 src-tauri/target/debug 下，保留同目录 WebView2Loader.dll。

## 开发环境

共享 Rust 环境位于 E:\rust\toolchain，包含 cargo、rustup 和 bin。双击其中的 enable-rust.cmd 可注册到当前用户，完成后重启终端和 VS Code。项目 build 目录保留 extensions 和 vscode-data。该目录未纳入版本管理，清理构建结果时请保留。只清除 Rust 编译产物可在项目终端运行 `cargo clean --manifest-path src-tauri/Cargo.toml`。

Rust 使用 stable-x86_64-pc-windows-gnu。E:\rust\toolchain\bin 中的 as.exe 和 dlltool.exe 来自本机 E:\c++\mingw64\bin。仅资源编译时通过 LINKPLAY_RESOURCE_BIN 引入完整的 MinGW 目录。避免把该目录提前加到全局 PATH，以免替换 Rust 自带的链接器。

迁移到其他机器时可安装 Rust MSVC、Visual Studio Build Tools 和 Windows SDK，执行 `npm.cmd ci` 和 `npm.cmd run tauri dev`。本机专用脚本和 VS Code 路径需按新机器调整。

## Git 提交约定

使用支持 [AGENTS.md](AGENTS.md) 的编码助手时，每个独立功能、修复或文档变更验证通过后立即进行一次本地提交，配套测试随功能提交。开始新会话时请打开 LinkPlay 根目录。普通编辑器保存文件不会自动生成提交，远程推送需单独授权。

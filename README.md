# LinkPlay

[Sunshine 与 Moonlight 互通方案](docs/interop.md) · [项目说明与路线图](docs/README.md) · [技术架构](docs/architecture.md) · [M1 本机双屏预览与验收](docs/capture.md)

Vue 3 + TypeScript + Vite 提供界面，Tauri 2 + Rust 通过 windows-sys 读取 Windows 活动显示器数量。当前版本仅用于本机开发验证，未实现远程连接、屏幕传输或输入控制。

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

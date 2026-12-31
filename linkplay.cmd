@echo off
setlocal
set "LINKPLAY_RESOURCE_BIN=E:\c++\mingw64\bin"
cd /d "%~dp0"
set "CARGO_HOME=E:\c++\Rust\cargo"
set "RUSTUP_HOME=E:\c++\Rust\rustup"
set "PATH=%CARGO_HOME%\bin;E:\c++\Rust\bin;%PATH%"
set "npm_config_cache=%CD%\build\npm-cache"
if "%~1"=="editor" (
  call code.cmd --locale zh-cn --extensions-dir "%CD%\build\extensions" --user-data-dir "%CD%\build\vscode-data" "%CD%"
  exit /b
)
if "%~1"=="test" (
  cargo test --manifest-path src-tauri/Cargo.toml -- --nocapture
  exit /b
)
if "%~1"=="run" (
  call npm.cmd run tauri build -- --debug --no-bundle || exit /b 1
  "src-tauri\target\debug\linkplay.exe"
  exit /b
)
if "%~1"=="build" (
  call npm.cmd run tauri build -- --debug --no-bundle
  exit /b
)
call npm.cmd run tauri dev

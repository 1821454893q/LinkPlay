@echo off
setlocal
set "LINKPLAY_RESOURCE_BIN=E:\c++\mingw64\bin"
cd /d "%~dp0"
for %%I in ("%~dp0..\..\toolchain") do set "RUST_ROOT=%%~fI"
set "CARGO_HOME=%RUST_ROOT%\cargo"
set "RUSTUP_HOME=%RUST_ROOT%\rustup"
set "PATH=%CARGO_HOME%\bin;%RUST_ROOT%\bin;%PATH%"
set "npm_config_cache=%CD%\build\npm-cache"
if "%~1"=="editor" (
  call code.cmd --locale zh-cn --extensions-dir "%CD%\build\extensions" --user-data-dir "%CD%\build\vscode-data" "%CD%"
  exit /b
)
if "%~1"=="test-desktop" (
  cargo test --manifest-path src-tauri/Cargo.toml -- --ignored --test-threads=1 --nocapture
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
if "%~1"=="package" (
  call npm.cmd run tauri build -- --debug --no-bundle || exit /b 1
  powershell.exe -NoProfile -File "%~dp0package.ps1" -Package || exit /b 1
  exit /b 0
)
if "%~1"=="build" (
  call npm.cmd run tauri build -- --debug --no-bundle
  exit /b
)
call npm.cmd run tauri dev

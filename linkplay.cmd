@echo off
setlocal
set "LINKPLAY_RESOURCE_BIN=E:\c++\mingw64\bin"
cd /d "%~dp0"
for %%I in ("%~dp0..\..\toolchain") do set "RUST_ROOT=%%~fI"
set "CARGO_HOME=%RUST_ROOT%\cargo"
set "RUSTUP_HOME=%RUST_ROOT%\rustup"
set "PATH=%CARGO_HOME%\bin;%RUST_ROOT%\bin;%PATH%"
if not defined CC set "CC=%LINKPLAY_RESOURCE_BIN%\gcc.exe"
if not defined CXX set "CXX=%LINKPLAY_RESOURCE_BIN%\g++.exe"
if not defined AR set "AR=%LINKPLAY_RESOURCE_BIN%\ar.exe"
set "PATH=%PATH%;E:\c++\nasm-2.16.02"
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
if /i "%~1"=="run" goto build
if /i "%~1"=="build" goto build
if /i "%~1"=="buidl" goto build
if /i "%~1"=="package" goto build
call npm.cmd run tauri dev
exit /b %errorlevel%

:build
call npm.cmd run tauri build -- --debug --no-bundle || exit /b 1
powershell.exe -NoProfile -File "%~dp0package.ps1" -Package || exit /b 1
if /i "%~1"=="run" "%~dp0build\linkplay.exe"
exit /b %errorlevel%

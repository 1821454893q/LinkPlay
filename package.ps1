param([switch]$Package)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (!$Package) { throw '请执行 .\linkplay.cmd build。' }
$source = Join-Path $PSScriptRoot 'src-tauri/target/debug'
$dest = Join-Path $PSScriptRoot 'build'
$files = @('linkplay.exe', 'WebView2Loader.dll', 'README.md')
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item -LiteralPath (Join-Path $source 'linkplay.exe'),(Join-Path $source 'WebView2Loader.dll'),(Join-Path $PSScriptRoot 'README.md') -Destination $dest -Force

# 只归档运行文件，排除 build 下的缓存和开发工具。
$archive = Join-Path $dest 'LinkPlay.zip'
tar.exe -a -cf $archive -C $dest @files
if ($LASTEXITCODE) { throw '打包失败' }
Write-Output (Join-Path $dest 'linkplay.exe')
Write-Output $archive

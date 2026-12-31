param([switch]$Package)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
if (!$Package) {
    Write-Error '先执行 .\linkplay.cmd build，再执行 .\package.ps1 -Package。'
    exit 1
}
$source = Join-Path $PSScriptRoot 'src-tauri/target/debug'
$binary = Join-Path $source 'linkplay.exe'
$loader = Join-Path $source 'WebView2Loader.dll'
foreach ($file in $binary,$loader) {
    if (!(Test-Path -LiteralPath $file)) { throw "缺少构建产物：$file" }
}
$bundle = Join-Path $PSScriptRoot ('build/LinkPlay-native-' + (Get-Date -Format yyyyMMdd-HHmmss))
New-Item -ItemType Directory -Force $bundle | Out-Null
Copy-Item -LiteralPath $binary,$loader,(Join-Path $PSScriptRoot 'README.md') -Destination $bundle
$archive = "$bundle.zip"
tar.exe -a -cf $archive -C $bundle .
if ($LASTEXITCODE) { throw '打包失败' }
Write-Output $archive

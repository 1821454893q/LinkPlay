param([switch]$Package)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$cache = Join-Path $PSScriptRoot 'build/engines'
New-Item -ItemType Directory -Force $cache | Out-Null
$dest = $cache
if ($Package) {
    $bundle = Join-Path $PSScriptRoot ('build/LinkPlay-' + (Get-Date -Format yyyyMMdd-HHmmss))
    $dest = Join-Path $bundle 'engines'
    New-Item -ItemType Directory $dest | Out-Null
    Copy-Item src-tauri/target/debug/linkplay.exe,src-tauri/target/debug/WebView2Loader.dll,README.md $bundle
}
function Install-LinkPlayEngine($name,$url,$digest,$folder) {
    $archive = Join-Path $cache "$name.zip"
    if (!(Test-Path $archive)) {
        curl.exe -fsSL --retry 2 -o "$archive.part" $url
        if ($LASTEXITCODE) { throw "Download failed: $name" }
        Move-Item "$archive.part" $archive
    }
    if ((Get-FileHash $archive).Hash -ne $digest) { throw "Invalid SHA256: $name" }
    New-Item -ItemType Directory -Force $folder | Out-Null
    tar.exe -xf $archive -C $folder
    if ($LASTEXITCODE) { throw "Extraction failed: $name" }
}
Install-LinkPlayEngine host 'https://github.com/SunshineStream/Sunshine/releases/download/v2026.914.233613/Sunshine-Windows-AMD64-lite.zip' '233008e46f4c0e501a586cbfd6c4fd4a4c0d414a0b5fc7f13c070eb92ec3824b' $dest
Install-LinkPlayEngine client 'https://github.com/moonlight-stream/moonlight-qt/releases/download/v6.2.0/MoonlightPortable-x64-6.2.0.zip' '6f91d268b41ed5ca8066d9d7578dc403b8db190991ff48f00b1700465f8f7ebf' (Join-Path $dest Moonlight)
if ($Package) {
    # Extract clean upstream archives above. Never copy live pairing credentials.
    tar.exe -a -cf "$bundle.zip" -C $bundle .
    if ($LASTEXITCODE) { throw 'Packaging failed' }
    Write-Output "$bundle.zip"
}

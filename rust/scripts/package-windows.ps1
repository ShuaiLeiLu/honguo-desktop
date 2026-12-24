param(
  [string]$Version = "",
  [string]$Arch = "x64"
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$RustDir = Join-Path $Root "rust"
if (-not $Version) {
  $cargoText = Get-Content (Join-Path $RustDir "Cargo.toml") -Raw
  if ($cargoText -match '(?m)^\s*version\s*=\s*"([^"]+)"') {
    $Version = ($Matches[1] -replace '\.0$','')
  } else {
    $Version = "10.2.7"
  }
}
$Binary = if ($env:HG_BINARY) { $env:HG_BINARY } else { Join-Path $RustDir "target\release\hg-gui.exe" }
if (-not (Test-Path $Binary)) { throw "Rust GUI binary missing: $Binary" }
$Stage = Join-Path $RustDir "dist\rust-windows-$Arch"
$Portable = Join-Path $Stage "红果短剧-$Version"
if (Test-Path $Portable) { Remove-Item -Recurse -Force $Portable }
New-Item -ItemType Directory -Force -Path (Join-Path $Portable "bin") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $Portable "licenses") | Out-Null
Copy-Item $Binary (Join-Path $Portable "hongguo-drama.exe")
foreach ($name in @("ffmpeg.exe","ffprobe.exe","librempeg.exe")) {
  $src = Join-Path $Root "build\ffmpeg\$name"
  if (Test-Path $src) { Copy-Item $src (Join-Path $Portable "bin\$name") }
}
Get-ChildItem (Join-Path $Root "build\ffmpeg") -Filter "LIBREMPEG-*" -ErrorAction SilentlyContinue | Copy-Item -Destination (Join-Path $Portable "bin") -Force
Get-ChildItem (Join-Path $Root "build\ffmpeg") -Filter "WINDOWS-*.txt" -ErrorAction SilentlyContinue | Copy-Item -Destination (Join-Path $Portable "bin") -Force
$helper = Join-Path $Root "build\sdk-playback\win32-$Arch\hongguo-sdk-playback.exe"
if (Test-Path $helper) { Copy-Item $helper (Join-Path $Portable "bin\hongguo-sdk-playback.exe") }
Copy-Item (Join-Path $Root "LICENSE") (Join-Path $Portable "licenses\LICENSE.txt")
Copy-Item (Join-Path $Root "NOTICE") (Join-Path $Portable "licenses\NOTICE.txt")
Copy-Item (Join-Path $Root "THIRD-PARTY-NOTICES.md") (Join-Path $Portable "licenses\THIRD-PARTY-NOTICES.md")
Set-Content -Path (Join-Path $Portable "UNSIGNED-BUILD-NOTE.txt") -Encoding UTF8 -Value @"
This Windows x64 package is built by GitHub Actions from the frozen Rust source.
It is unsigned / not code-signed. Bundled FFmpeg/Librempeg are GPL-licensed;
matching corresponding-source archives are published alongside the release
assets. Windows may show a SmartScreen prompt on first launch.
"@
Set-Content -Path (Join-Path $Portable "portable.marker") -Encoding UTF8 -Value "portable"
if (Test-Path (Join-Path $Portable "data")) { throw "Unexpected data directory leaked into portable stage: $Portable" }
$Zip = Join-Path $Stage "hongguo-downloader-$Version-win-$Arch.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Portable -DestinationPath $Zip -CompressionLevel Optimal
if (Test-Path (Join-Path $Portable "data")) { throw "Unexpected data directory leaked into portable stage after zip assembly: $Portable" }
# The marker belongs only to the portable directory ZIP, never to the NSIS installer.
Remove-Item -LiteralPath (Join-Path $Portable "portable.marker") -Force
# Optional NSIS installer (full setup matching original artifact naming) when makensis exists.
$Nsi = Join-Path $Stage "installer.nsi"
$Setup = Join-Path $Stage "hongguo-downloader-$Version-win-$Arch-setup.exe"
@"
Unicode True
Name "红果短剧"
OutFile "$Setup"
InstallDir "`$LOCALAPPDATA\Programs\Hongguo"
RequestExecutionLevel user
Page directory
Page instfiles
Section "Install"
  SetOutPath "`$INSTDIR"
  File /r "$Portable\*"
  CreateShortCut "`$DESKTOP\红果短剧.lnk" "`$INSTDIR\hongguo-drama.exe"
  WriteUninstaller "`$INSTDIR\Uninstall.exe"
SectionEnd
Section "Uninstall"
  RMDir /r "`$INSTDIR"
  Delete "`$DESKTOP\红果短剧.lnk"
SectionEnd
"@ | Set-Content -Path $Nsi -Encoding utf8BOM
if (Get-Command makensis -ErrorAction SilentlyContinue) {
  & makensis $Nsi | Out-Null
} else {
  Write-Warning "makensis not installed; setup exe skipped (zip built)"
}
$Sums = Get-ChildItem $Stage -File | Where-Object { $_.Extension -in ".zip", ".exe" } | ForEach-Object {
  "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $($_.Name)"
}
$Sums | Set-Content (Join-Path $Stage "WINDOWS-$Arch-SHA256SUMS.txt") -Encoding ASCII
Write-Output "PACKAGED $Zip"

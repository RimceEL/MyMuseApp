$ErrorActionPreference = "Stop"

# Downloads standalone yt-dlp.exe, deno.exe (JS runtime for yt-dlp EJS), and static ffmpeg.exe
# into MyMuseApp\src-tauri\resources\bin\ for Windows bundling.

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$AppDir = Split-Path -Parent $ScriptDir
$OutDir = Join-Path $AppDir "src-tauri\resources\bin"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$Arch = $env:PROCESSOR_ARCHITECTURE
Write-Host "Fetching Windows sidecars (ARCH=$Arch) into $OutDir"

if ($Arch -eq "ARM64") {
    $YtdlpUrl = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_win_arm64.exe"
    $FfmpegUrl = "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-win32-x64.gz"
    $DenoUrl = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip"
} else {
    $YtdlpUrl = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
    $FfmpegUrl = "https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-win32-x64.gz"
    $DenoUrl = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip"
}

Write-Host "1/3 Downloading standalone yt-dlp.exe..."
Invoke-WebRequest -Uri $YtdlpUrl -OutFile (Join-Path $OutDir "yt-dlp.exe")

Write-Host "2/3 Downloading static ffmpeg.exe..."
$FfmpegGz = Join-Path $OutDir "ffmpeg.exe.gz"
$FfmpegOut = Join-Path $OutDir "ffmpeg.exe"
Invoke-WebRequest -Uri $FfmpegUrl -OutFile $FfmpegGz

$InStream = [System.IO.File]::OpenRead($FfmpegGz)
$GzStream = New-Object System.IO.Compression.GzipStream($InStream, [System.IO.Compression.CompressionMode]::Decompress)
$OutStream = [System.IO.File]::Create($FfmpegOut)
try {
    $GzStream.CopyTo($OutStream)
} finally {
    $OutStream.Dispose()
    $GzStream.Dispose()
    $InStream.Dispose()
    Remove-Item -Force $FfmpegGz
}

Write-Host "3/3 Downloading standalone deno.exe..."
$DenoZip = Join-Path $OutDir "deno.zip"
Invoke-WebRequest -Uri $DenoUrl -OutFile $DenoZip
Expand-Archive -Path $DenoZip -DestinationPath $OutDir -Force
Remove-Item -Force $DenoZip

Write-Host "Done! Bundled sidecars:"
Get-ChildItem $OutDir | Format-Table Name, Length

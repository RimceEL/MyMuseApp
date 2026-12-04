$ErrorActionPreference = "Stop"

# Downloads standalone yt-dlp.exe, ffmpeg.exe, and deno.exe (JS runtime for yt-dlp EJS)
# into MyMuseApp\src-tauri\resources\bin\ for Windows bundling.

[Net.ServicePointManager]::SecurityProtocol = `
    [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$AppDir = Split-Path -Parent $ScriptDir
$OutDir = Join-Path $AppDir "src-tauri\resources\bin"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

# Clear stale binaries/temp files while preserving .gitkeep
Get-ChildItem -Path $OutDir -Force | Where-Object { $_.Name -ne ".gitkeep" } | Remove-Item -Force -Recurse

function Invoke-DownloadWithRetry {
    param(
        [Parameter(Mandatory = $true)][string]$Url,
        [Parameter(Mandatory = $true)][string]$OutFile,
        [int]$MaxAttempts = 4,
        [int64]$MinBytes = 1024
    )

    $TmpFile = "$OutFile.tmp"
    $CurlCmd = Get-Command curl.exe -ErrorAction SilentlyContinue

    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        Remove-Item -Path $TmpFile -Force -ErrorAction SilentlyContinue
        try {
            if ($CurlCmd) {
                $prevEap = $ErrorActionPreference
                $ErrorActionPreference = "Continue"
                & $CurlCmd.Source --fail --location --retry 3 --retry-delay 2 --connect-timeout 20 --silent --show-error -o $TmpFile $Url
                $curlExit = $LASTEXITCODE
                $ErrorActionPreference = $prevEap
                if ($curlExit -ne 0) {
                    throw "curl.exe exited with code $curlExit"
                }
            } else {
                $ProgressPreference = 'SilentlyContinue'
                Invoke-WebRequest -Uri $Url -OutFile $TmpFile -UseBasicParsing -MaximumRedirection 10
            }

            if (-not (Test-Path $TmpFile)) {
                throw "Downloaded file missing: $TmpFile"
            }
            $Len = (Get-Item $TmpFile).Length
            if ($Len -lt $MinBytes) {
                throw "Downloaded file too small ($Len bytes < $MinBytes bytes)"
            }

            Move-Item -Path $TmpFile -Destination $OutFile -Force
            return
        } catch {
            Remove-Item -Path $TmpFile -Force -ErrorAction SilentlyContinue
            if ($attempt -ge $MaxAttempts) {
                throw "Failed downloading $Url after $MaxAttempts attempts: $_"
            }
            $Delay = [int][Math]::Pow(2, $attempt)
            Write-Warning "Download attempt $attempt/$MaxAttempts failed for ${Url}: $_. Retrying in ${Delay}s..."
            Start-Sleep -Seconds $Delay
        }
    }
}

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

$YtdlpOut = Join-Path $OutDir "yt-dlp.exe"
$FfmpegOut = Join-Path $OutDir "ffmpeg.exe"
$DenoOut = Join-Path $OutDir "deno.exe"

Write-Host "1/3 Downloading standalone yt-dlp.exe..."
Invoke-DownloadWithRetry -Url $YtdlpUrl -OutFile $YtdlpOut -MinBytes (5 * 1024 * 1024)

Write-Host "2/3 Downloading static ffmpeg.exe..."
$FfmpegGz = Join-Path $OutDir "ffmpeg.exe.gz"
Invoke-DownloadWithRetry -Url $FfmpegUrl -OutFile $FfmpegGz -MinBytes (10 * 1024 * 1024)

$InStream = [System.IO.File]::OpenRead($FfmpegGz)
$GzStream = New-Object System.IO.Compression.GzipStream($InStream, [System.IO.Compression.CompressionMode]::Decompress)
$OutStream = [System.IO.File]::Create($FfmpegOut)
try {
    $GzStream.CopyTo($OutStream)
} finally {
    $OutStream.Dispose()
    $GzStream.Dispose()
    $InStream.Dispose()
    Remove-Item -Path $FfmpegGz -Force -ErrorAction SilentlyContinue
}
if ((Get-Item $FfmpegOut).Length -lt (10 * 1024 * 1024)) {
    throw "Decompressed ffmpeg.exe is unexpectedly small"
}

Write-Host "3/3 Downloading standalone deno.exe..."
$DenoZip = Join-Path $OutDir "deno.zip"
Invoke-DownloadWithRetry -Url $DenoUrl -OutFile $DenoZip -MinBytes (10 * 1024 * 1024)
Expand-Archive -Path $DenoZip -DestinationPath $OutDir -Force
Remove-Item -Path $DenoZip -Force -ErrorAction SilentlyContinue
if (-not (Test-Path $DenoOut) -or (Get-Item $DenoOut).Length -lt (10 * 1024 * 1024)) {
    throw "Extracted deno.exe is missing or unexpectedly small"
}

Write-Host "Verifying Windows sidecar binaries..."
Write-Host ("yt-dlp: " + (& $YtdlpOut --version | Select-Object -First 1))
Write-Host ("ffmpeg: " + (& $FfmpegOut -version | Select-Object -First 1))
Write-Host ("deno:   " + (& $DenoOut --version | Select-Object -First 1))

Write-Host "Done! Bundled sidecars:"
Get-ChildItem $OutDir | Format-Table Name, Length

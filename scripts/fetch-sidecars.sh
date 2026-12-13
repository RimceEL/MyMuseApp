#!/usr/bin/env bash
set -euo pipefail

# Downloads standalone yt-dlp, deno (JS runtime for yt-dlp EJS), and static ffmpeg
# into MyMuseApp/src-tauri/resources/bin/ for bundling on macOS or Linux.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
APP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="$APP_DIR/src-tauri/resources/bin"
mkdir -p "$OUT_DIR"

OS="$(uname -s)"
HOST_ARCH="$(uname -m)"
REQ_ARCH="${1:-${SIDECAR_ARCH:-$HOST_ARCH}}"

case "$REQ_ARCH" in
  arm64|aarch64|aarch64-*)
    ARCH="arm64"
    ;;
  x86_64|x64|amd64|x86_64-*)
    ARCH="x86_64"
    ;;
  *)
    echo "Unsupported architecture: $REQ_ARCH"
    exit 1
    ;;
esac

echo "Fetching sidecars for OS=$OS ARCH=$ARCH (host=$HOST_ARCH) into $OUT_DIR"

# Clear stale binaries/temp files while preserving .gitkeep
find "$OUT_DIR" -mindepth 1 -maxdepth 1 ! -name '.gitkeep' -exec rm -rf {} +

if [[ "$OS" == "Darwin" ]]; then
  YTDLP_URL="https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
  if [[ "$ARCH" == "arm64" ]]; then
    FFMPEG_URL="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-darwin-arm64.gz"
    DENO_URL="https://github.com/denoland/deno/releases/latest/download/deno-aarch64-apple-darwin.zip"
  else
    FFMPEG_URL="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-darwin-x64.gz"
    DENO_URL="https://github.com/denoland/deno/releases/latest/download/deno-x86_64-apple-darwin.zip"
  fi
elif [[ "$OS" == "Linux" ]]; then
  if [[ "$ARCH" == "arm64" ]]; then
    YTDLP_URL="https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux_aarch64"
    FFMPEG_URL="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-linux-arm64.gz"
    DENO_URL="https://github.com/denoland/deno/releases/latest/download/deno-aarch64-unknown-linux-gnu.zip"
  else
    YTDLP_URL="https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux"
    FFMPEG_URL="https://github.com/eugeneware/ffmpeg-static/releases/download/b6.1.1/ffmpeg-linux-x64.gz"
    DENO_URL="https://github.com/denoland/deno/releases/latest/download/deno-x86_64-unknown-linux-gnu.zip"
  fi
else
  echo "Unsupported POSIX OS: $OS (use scripts/fetch-sidecars.ps1 on Windows)"
  exit 1
fi

echo "1/3 Downloading standalone yt-dlp..."
curl -fL --retry 3 --retry-delay 2 --connect-timeout 20 -o "$OUT_DIR/yt-dlp" "$YTDLP_URL"
chmod +x "$OUT_DIR/yt-dlp"

echo "2/3 Downloading static ffmpeg..."
curl -fL --retry 3 --retry-delay 2 --connect-timeout 20 -o "$OUT_DIR/ffmpeg.gz" "$FFMPEG_URL"
gzip -df "$OUT_DIR/ffmpeg.gz"
chmod +x "$OUT_DIR/ffmpeg"

echo "3/3 Downloading standalone deno JS runtime (for yt-dlp EJS)..."
TMP_DENO_ZIP="$OUT_DIR/deno.zip"
curl -fL --retry 3 --retry-delay 2 --connect-timeout 20 -o "$TMP_DENO_ZIP" "$DENO_URL"
unzip -oq "$TMP_DENO_ZIP" deno -d "$OUT_DIR"
rm -f "$TMP_DENO_ZIP"
chmod +x "$OUT_DIR/deno"

for bin in yt-dlp ffmpeg deno; do
  if [[ ! -s "$OUT_DIR/$bin" ]]; then
    echo "Downloaded sidecar missing or empty: $OUT_DIR/$bin"
    exit 1
  fi
done

if [[ "$OS" == "Darwin" ]]; then
  xattr -cr "$OUT_DIR" 2>/dev/null || true
  if command -v codesign >/dev/null 2>&1; then
    for bin in yt-dlp ffmpeg deno; do
      codesign --force --sign - "$OUT_DIR/$bin"
    done
  fi
  if command -v file >/dev/null 2>&1; then
    file "$OUT_DIR/yt-dlp" "$OUT_DIR/ffmpeg" "$OUT_DIR/deno"
  fi
fi

if [[ "$ARCH" == "$HOST_ARCH" ]]; then
  echo "Verifying native sidecar binaries..."
  echo "yt-dlp: $("$OUT_DIR/yt-dlp" --version | head -n 1)"
  echo "ffmpeg: $("$OUT_DIR/ffmpeg" -version | head -n 1)"
  echo "deno:   $("$OUT_DIR/deno" --version | head -n 1)"
fi

echo "Done! Bundled sidecars:"
ls -lh "$OUT_DIR"

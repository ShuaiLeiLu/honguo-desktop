#!/usr/bin/env bash
# Pure shell replacement for scripts/setup-ffmpeg-mac.js used by the Rust
# macOS cloud build. Builds pinned FFmpeg/x264 and Librempeg from source and
# verifies architecture and system-library-only linkage without Node.js.
set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "需要 macOS" >&2
  exit 1
fi
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$ROOT/.." && pwd)"
ARCH="${1:-$(uname -m)}"
[ "$ARCH" = "aarch64" ] && ARCH="arm64"
[ "$ARCH" = "x86_64" ] && ARCH="x64"
if [ "$ARCH" != "arm64" ] && [ "$ARCH" != "x64" ]; then
  echo "仅支持 arm64 或 x64" >&2
  exit 1
fi
HOST_ARCH="$(uname -m)"
if [ "$ARCH" = "arm64" ] && [ "$HOST_ARCH" != "arm64" ]; then
  echo "arm64 工具需要在 Apple Silicon macOS 构建" >&2
  exit 1
fi

MEDIA_ROOT="$REPO/build/ffmpeg"
mkdir -p "$MEDIA_ROOT/darwin-$ARCH"
DEST="$MEDIA_ROOT/darwin-$ARCH"

if [ "$ARCH" = "x64" ]; then
  FFMPEG_SCRIPT="$REPO/scripts/build-ffmpeg-source-mac-x64.sh"
else
  FFMPEG_SCRIPT="$REPO/scripts/build-ffmpeg-source-mac.sh"
fi
BUILD_ROOT="$MEDIA_ROOT/.source-build-$ARCH"
NEED_FFMPEG=1
if [ -x "$DEST/ffmpeg" ] && [ -x "$DEST/ffprobe" ] && [ -f "$DEST/build-manifest.json" ]; then
  if grep -q "\"script_sha256\": \"$(shasum -a 256 "$FFMPEG_SCRIPT" | awk '{print $1}')\"" "$DEST/build-manifest.json" 2>/dev/null; then
    NEED_FFMPEG=0
  fi
fi
if [ "$NEED_FFMPEG" = "1" ]; then
  echo "首次从固定源码构建 FFmpeg / x264，通常需要数分钟。"
  /bin/bash "$FFMPEG_SCRIPT" "$BUILD_ROOT"
  mkdir -p "$DEST"
  for name in ffmpeg ffprobe; do
    cp "$BUILD_ROOT/artifacts/bin/$name" "$DEST/$name"
    chmod 755 "$DEST/$name"
  done
  ffmpeg_sha="$(shasum -a 256 "$DEST/ffmpeg" | awk '{print $1}')"
  ffprobe_sha="$(shasum -a 256 "$DEST/ffprobe" | awk '{print $1}')"
  script_sha="$(shasum -a 256 "$FFMPEG_SCRIPT" | awk '{print $1}')"
  cat > "$DEST/build-manifest.json" <<EOF
{
  "source": "ffmpeg-9.0.2+x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55",
  "script_sha256": "$script_sha",
  "binaries": {"ffmpeg": "$ffmpeg_sha", "ffprobe": "$ffprobe_sha"}
}
EOF
fi

LIPO_ARCH="$ARCH"
[ "$ARCH" = "x64" ] && LIPO_ARCH="x86_64"
for name in ffmpeg ffprobe; do
  binary="$DEST/$name"
  chmod 755 "$binary"
  /usr/bin/lipo "$binary" -verify_arch "$LIPO_ARCH"
  deps="$(/usr/bin/otool -L "$binary" | tail -n +2)"
  if [ -z "$deps" ]; then
    echo "$name 缺少系统库依赖信息" >&2
    exit 1
  fi
  while IFS= read -r line; do
    trimmed="${line#"${line%%[![:space:]]*}"}"
    case "$trimmed" in
      /usr/lib/*|/System/Library/*) ;;
      *) echo "工具含非系统动态库: $line" >&2; exit 1 ;;
    esac
  done <<< "$deps"
  echo "$name: 源码构建校验、$ARCH 与系统库依赖通过"
done

HELPER_SCRIPT="$REPO/scripts/build-librempeg-source.sh"
HELPER_PATCH="$REPO/scripts/librempeg-videotoolbox-prototype.patch"
HELPER="$DEST/librempeg"
HELPER_MANIFEST="$DEST/librempeg-manifest.json"
NEED_HELPER=1
if [ -x "$HELPER" ] && [ -f "$HELPER_MANIFEST" ]; then
  script_sha="$(shasum -a 256 "$HELPER_SCRIPT" | awk '{print $1}')"
  patch_sha="$(shasum -a 256 "$HELPER_PATCH" | awk '{print $1}')"
  helper_sha="$(shasum -a 256 "$HELPER" | awk '{print $1}')"
  if grep -q "\"script_sha256\": \"$script_sha\"" "$HELPER_MANIFEST" \
    && grep -q "\"patch_sha256\": \"$patch_sha\"" "$HELPER_MANIFEST" \
    && grep -q "\"sha256\": \"$helper_sha\"" "$HELPER_MANIFEST"; then
    NEED_HELPER=0
  fi
fi
if [ "$NEED_HELPER" = "1" ]; then
  HELPER_ROOT="$MEDIA_ROOT/.librempeg-build-$ARCH"
  echo "从固定源码构建 ByteVC2 解码组件，通常需要数分钟。"
  /bin/bash "$HELPER_SCRIPT" "$HELPER_ROOT" "$ARCH"
  cp "$HELPER_ROOT/artifacts/bin/librempeg" "$HELPER"
  for extra in "$HELPER_ROOT"/artifacts/bin/LIBREMPEG-*; do
    [ -f "$extra" ] && cp "$extra" "$MEDIA_ROOT/"
  done
  script_sha="$(shasum -a 256 "$HELPER_SCRIPT" | awk '{print $1}')"
  patch_sha="$(shasum -a 256 "$HELPER_PATCH" | awk '{print $1}')"
  helper_sha="$(shasum -a 256 "$HELPER" | awk '{print $1}')"
  cat > "$HELPER_MANIFEST" <<EOF
{
  "source": "librempeg-cb1f8f3eef84999e61b27e2d44664858179bc240+x264-b35605a",
  "script_sha256": "$script_sha",
  "patch_sha256": "$patch_sha",
  "sha256": "$helper_sha"
}
EOF
fi
chmod 755 "$HELPER"
/usr/bin/lipo "$HELPER" -verify_arch "$LIPO_ARCH"
helper_deps="$(/usr/bin/otool -L "$HELPER" | tail -n +2)"
if [ -z "$helper_deps" ]; then
  echo "ByteVC2组件缺少系统库依赖信息" >&2
  exit 1
fi
while IFS= read -r line; do
  trimmed="${line#"${line%%[![:space:]]*}"}"
  case "$trimmed" in
    /usr/lib/*|/System/Library/*) ;;
    *) echo "ByteVC2组件含非系统动态库: $line" >&2; exit 1 ;;
  esac
done <<< "$helper_deps"
if ! "$HELPER" -hide_banner -decoders 2>/dev/null | grep -Eq '^[[:space:]]*V[^[:space:]]*[[:space:]]+bvc2[[:space:]]'; then
  echo "ByteVC2组件未包含所需解码器" >&2
  exit 1
fi
if [ "$ARCH" = "arm64" ]; then
  if ! "$HELPER" -hide_banner -encoders 2>/dev/null | grep -Eq '^[[:space:]]*V[^[:space:]]*[[:space:]]+h264_videotoolbox[[:space:]]'; then
    echo "ByteVC2组件未包含硬件编码器" >&2
    exit 1
  fi
fi

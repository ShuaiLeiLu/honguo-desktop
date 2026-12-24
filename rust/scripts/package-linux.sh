#!/usr/bin/env bash
# Build the unsigned Linux x64 AppImage for the pure-Rust hongguo-drama client.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
VERSION="${VERSION:-$(python3 -c 'import re,sys; text=open(sys.argv[1],encoding="utf-8").read(); m=re.search(r"^\s*version\s*=\s*\"([^\"]+)\"",text,re.M); v=m.group(1) if m else "10.2.7"; print(re.sub(r"\.0$","",v))' "$RUST_DIR/Cargo.toml" 2>/dev/null || echo 10.2.7)}"
ARCH="${ARCH:-$(uname -m)}"
case "$ARCH" in x86_64|amd64) APPIMAGE_ARCH=x86_64;; aarch64|arm64) APPIMAGE_ARCH=aarch64;; *) APPIMAGE_ARCH="$ARCH";; esac
BINARY="${HG_BINARY:-$RUST_DIR/target/release/hg-gui}"
[ -x "$BINARY" ] || { echo "Rust GUI binary missing or not executable: $BINARY" >&2; exit 1; }
STAGE="$RUST_DIR/dist/rust-linux-$ARCH"
APPDIR="$STAGE/Hongguo-$VERSION-linux-$ARCH.AppDir"
rm -rf "$APPDIR"; mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/lib/hongguo/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/256x256/apps" "$APPDIR/usr/share/doc/hongguo"
cp "$BINARY" "$APPDIR/usr/bin/hongguo-drama"
chmod 755 "$APPDIR/usr/bin/hongguo-drama"
if [ -d "$ROOT/build/ffmpeg/linux-x64" ]; then
  cp -a "$ROOT/build/ffmpeg/linux-x64/." "$APPDIR/usr/lib/hongguo/bin/"
fi
if [ -f "$ROOT/build/sdk-playback/linux-x64/hongguo-sdk-playback" ]; then
  install -m 755 "$ROOT/build/sdk-playback/linux-x64/hongguo-sdk-playback" "$APPDIR/usr/lib/hongguo/bin/hongguo-sdk-playback"
fi
cp "$ROOT/build/icon.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/hongguo.png"
cp "$ROOT/build/icon.png" "$APPDIR/hongguo.png"
cp "$ROOT/LICENSE" "$APPDIR/usr/share/doc/hongguo/LICENSE"
cp "$ROOT/NOTICE" "$APPDIR/usr/share/doc/hongguo/NOTICE"
cp "$ROOT/THIRD-PARTY-NOTICES.md" "$APPDIR/usr/share/doc/hongguo/THIRD-PARTY-NOTICES.md"
cat > "$APPDIR/usr/share/applications/hongguo-drama.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=红果短剧
Comment=红果短剧下载器与播放器（Rust 版）
Exec=hongguo-drama
Icon=hongguo
Terminal=false
Categories=AudioVideo;Video;
DESKTOP
cp "$APPDIR/usr/share/applications/hongguo-drama.desktop" "$APPDIR/hongguo-drama.desktop"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
# 清理宿主注入的库路径，避免 AppImage 内 FFmpeg/GTK 与宿主库冲突。
unset LD_LIBRARY_PATH
unset PYTHONHOME PYTHONPATH
export HG_FFMPEG="$HERE/usr/lib/hongguo/bin/ffmpeg"
export HG_FFPROBE="$HERE/usr/lib/hongguo/bin/ffprobe"
export HG_FFPLAY="$HERE/usr/lib/hongguo/bin/ffplay"
export HG_LIBREMPEG="$HERE/usr/lib/hongguo/bin/librempeg"
export HG_BUNDLED_BIN="$HERE/usr/lib/hongguo/bin"
exec "$HERE/usr/bin/hongguo-drama" "$@"
APPRUN
chmod 755 "$APPDIR/AppRun"
cat > "$APPDIR/UNSIGNED-BUILD-NOTE.txt" <<'NOTE'
This Linux AppImage is built by GitHub Actions from the frozen Rust source.
It is not code-signed. Bundled FFmpeg/Librempeg are GPL-licensed; matching
corresponding-source archives are published alongside the release assets.
NOTE
OUT="$STAGE/Hongguo-$VERSION-linux-$ARCH.AppImage"
if command -v appimagetool >/dev/null 2>&1; then
  ARCH="$APPIMAGE_ARCH" appimagetool --no-appstream "$APPDIR" "$OUT"
elif [ -x "$ROOT/.cache/appimagetool" ]; then
  ARCH="$APPIMAGE_ARCH" "$ROOT/.cache/appimagetool" --appimage-extract-and-run --no-appstream "$APPDIR" "$OUT"
else
  echo "appimagetool not found; creating deterministic tar.gz fallback" >&2
  tar -C "$STAGE" -czf "$STAGE/Hongguo-$VERSION-linux-$ARCH.tar.gz" "$(basename "$APPDIR")"
  exit 0
fi
( cd "$STAGE" && sha256sum "Hongguo-$VERSION-linux-$ARCH.AppImage" > "LINUX-$ARCH-SHA256SUMS.txt" )
echo "PACKAGED $OUT"

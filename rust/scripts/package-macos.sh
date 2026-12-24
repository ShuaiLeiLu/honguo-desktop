#!/usr/bin/env bash
# Build the unsigned/not-notarized macOS .app, dmg and update zip for the Rust client.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
RUST_DIR="$ROOT/rust"
VERSION="${VERSION:-$(python3 -c 'import re,sys; text=open(sys.argv[1],encoding="utf-8").read(); m=re.search(r"^\s*version\s*=\s*\"([^\"]+)\"",text,re.M); v=m.group(1) if m else "10.2.7"; print(re.sub(r"\.0$","",v))' "$RUST_DIR/Cargo.toml" 2>/dev/null || echo 10.2.7)}"
ARCH="${ARCH:-$(uname -m)}"
case "$ARCH" in x86_64) RUST_ARCH=x86_64; HELPER_ARCH=x64;; arm64|aarch64) RUST_ARCH=aarch64; HELPER_ARCH=arm64;; *) RUST_ARCH="$ARCH"; HELPER_ARCH="$ARCH";; esac
BINARY="${HG_BINARY:-$RUST_DIR/target/release/hg-gui}"
[ -x "$BINARY" ] || { echo "Rust GUI binary missing: $BINARY" >&2; exit 1; }
STAGE="$RUST_DIR/dist/rust-macos-$ARCH"
APP="$STAGE/红果短剧.app"
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/bin" "$APP/Contents/Resources/licenses"
cp "$BINARY" "$APP/Contents/MacOS/hongguo-drama"
chmod 755 "$APP/Contents/MacOS/hongguo-drama"
if [ -d "$ROOT/build/ffmpeg/darwin-$HELPER_ARCH" ]; then
  cp -a "$ROOT/build/ffmpeg/darwin-$HELPER_ARCH/." "$APP/Contents/Resources/bin/"
fi
if [ -f "$ROOT/build/sdk-playback/darwin-$HELPER_ARCH/hongguo-sdk-playback" ]; then
  install -m 755 "$ROOT/build/sdk-playback/darwin-$HELPER_ARCH/hongguo-sdk-playback" "$APP/Contents/Resources/bin/hongguo-sdk-playback"
fi
cp "$ROOT/build/icon.png" "$APP/Contents/Resources/icon.png"
cp "$ROOT/LICENSE" "$APP/Contents/Resources/licenses/LICENSE.txt"
cp "$ROOT/NOTICE" "$APP/Contents/Resources/licenses/NOTICE.txt"
cp "$ROOT/THIRD-PARTY-NOTICES.md" "$APP/Contents/Resources/licenses/THIRD-PARTY-NOTICES.md"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>红果短剧</string>
  <key>CFBundleDisplayName</key><string>红果短剧</string>
  <key>CFBundleIdentifier</key><string>io.github.jackotom.hongguo-drama-rust</string>
  <key>CFBundleExecutable</key><string>hongguo-drama</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>CFBundleIconFile</key><string>icon.png</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
</dict></plist>
PLIST
cat > "$APP/Contents/Resources/UNSIGNED-NOT-NOTARIZED.txt" <<'NOTE'
本 macOS 应用为未签名、未公证版（unsigned / not notarized）。
首次打开如被 Gatekeeper 拦截，请在终端执行：
  xattr -cr /Applications/红果短剧.app
或右键“打开”。本项目不再进行 Apple Developer ID 签名与公证。
NOTE
# Use localized product name inside a staging folder with /Applications symlink; no signing identity is applied.
rm -f "$STAGE/Hongguo-$VERSION-mac-$ARCH.dmg" "$STAGE/hongguo-downloader-$VERSION-mac-$ARCH.zip"
DMG_ROOT="$STAGE/dmg-root"
rm -rf "$DMG_ROOT"
mkdir -p "$DMG_ROOT"
cp -R "$APP" "$DMG_ROOT/"
ln -s /Applications "$DMG_ROOT/Applications"
hdiutil create -volname "红果短剧" -srcfolder "$DMG_ROOT" -ov -format UDZO "$STAGE/Hongguo-$VERSION-mac-$ARCH.dmg" >/dev/null
rm -rf "$DMG_ROOT"
( cd "$STAGE" && ditto -c -k --sequesterRsrc --keepParent "$(basename "$APP")" "hongguo-downloader-$VERSION-mac-$ARCH.zip" )
( cd "$STAGE" && shasum -a 256 "Hongguo-$VERSION-mac-$ARCH.dmg" "hongguo-downloader-$VERSION-mac-$ARCH.zip" > "MACOS-$ARCH-SHA256SUMS.txt" )
echo "PACKAGED $STAGE/Hongguo-$VERSION-mac-$ARCH.dmg"

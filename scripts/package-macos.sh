#!/usr/bin/env bash
# Makes a macOS app zip and drag-to-Applications disk image from a program already built.
# Usage: bash scripts/package-macos.sh <program> <name>
set -euo pipefail

PROGRAM="${1:?the program}"
NAME="${2:?a name such as macos-arm64}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

APP="$WORK/Apple Music Rust.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$WORK/icon.iconset" "$ROOT/dist"
install -m755 "$PROGRAM" "$APP/Contents/MacOS/apple-music-rust"

for size in 16 32 128 256; do
  sips -z $size $size "$ROOT/crates/am-ui/assets/app-icon.png" \
    --out "$WORK/icon.iconset/icon_${size}x${size}.png" >/dev/null
done
iconutil -c icns "$WORK/icon.iconset" -o "$APP/Contents/Resources/icon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Apple Music Rust</string>
  <key>CFBundleExecutable</key><string>apple-music-rust</string>
  <key>CFBundleIdentifier</key><string>dev.apple-music-rust.AppleMusicRust</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Signed without a certificate: Apple's processors refuse a program with no signature.
codesign --force --deep --sign - "$APP"
ditto -c -k --keepParent "$APP" "$ROOT/dist/apple-music-rust-$NAME.zip"

IMAGE="$WORK/image"
mkdir -p "$IMAGE"
ditto "$APP" "$IMAGE/Apple Music Rust.app"
ln -s /Applications "$IMAGE/Applications"
hdiutil create \
  -volname "Apple Music Rust" \
  -srcfolder "$IMAGE" \
  -ov \
  -format UDZO \
  "$ROOT/dist/apple-music-rust-$NAME.dmg"
ls -l "$ROOT/dist"

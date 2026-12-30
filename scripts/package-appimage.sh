#!/usr/bin/env bash
# Packages a Linux binary as an AppImage using the official linuxdeploy tools.
# Usage: bash scripts/package-appimage.sh <x86_64|aarch64> <program> <name>
set -euo pipefail

ARCH="${1:?x86_64 or aarch64}"
PROGRAM="$(realpath "${2:?the program}")"
NAME="${3:?a name such as linux-x64}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

case "$ARCH" in
  x86_64|aarch64) ;;
  *) echo "unsupported AppImage architecture: $ARCH" >&2; exit 1 ;;
esac

mkdir -p "$ROOT/dist"
cd "$WORK"

curl --fail --location --retry 3 \
  "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-$ARCH.AppImage" \
  --output linuxdeploy.AppImage
curl --fail --location --retry 3 \
  "https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/continuous/linuxdeploy-plugin-appimage-$ARCH.AppImage" \
  --output "linuxdeploy-plugin-appimage-$ARCH.AppImage"
chmod +x linuxdeploy.AppImage "linuxdeploy-plugin-appimage-$ARCH.AppImage"

APPDIR="$WORK/AppDir"
mkdir -p "$APPDIR/usr/share/applications" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cat > "$APPDIR/usr/share/applications/apple-music-rust.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Apple Music Rust
Comment=Lossless Apple Music player
Exec=apple-music-rust
Icon=apple-music-rust
Terminal=false
Categories=AudioVideo;Audio;Player;
DESKTOP
install -Dm644 "$ROOT/crates/am-ui/assets/app-icon.png" \
  "$APPDIR/usr/share/icons/hicolor/256x256/apps/apple-music-rust.png"

APPIMAGE_EXTRACT_AND_RUN=1 VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)" \
  ./linuxdeploy.AppImage \
    --appdir "$APPDIR" \
    --executable "$PROGRAM" \
    --desktop-file "$APPDIR/usr/share/applications/apple-music-rust.desktop" \
    --icon-file "$APPDIR/usr/share/icons/hicolor/256x256/apps/apple-music-rust.png" \
    --output appimage

GENERATED="$(find "$WORK" -maxdepth 1 -type f -name '*.AppImage' ! -name 'linuxdeploy*' -print -quit)"
if [[ -z "$GENERATED" ]]; then
  echo "linuxdeploy did not produce an AppImage" >&2
  exit 1
fi
mv "$GENERATED" "$ROOT/dist/apple-music-rust-$NAME.AppImage"
ls -lh "$ROOT/dist/apple-music-rust-$NAME.AppImage"

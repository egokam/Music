#!/usr/bin/env bash
# Builds the native Arch package used on Arch Linux, EndeavourOS and Garuda.
# Usage: bash scripts/package-arch.sh <program> <name>
set -euo pipefail

PROGRAM="$(realpath "${1:?the program}")"
NAME="${2:?a name such as linux-x64}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$ROOT/dist"
mkdir -p "$WORK/src"
HOST_UID="$(id -u)"
HOST_GID="$(id -g)"

cp "$ROOT/packaging/arch/PKGBUILD" "$WORK/PKGBUILD"
sed -i "s/^pkgver=.*/pkgver=$VERSION/" "$WORK/PKGBUILD"
install -m755 "$PROGRAM" "$WORK/src/apple-music-rust"
install -Dm644 "$ROOT/crates/am-ui/assets/app-icon.png" "$WORK/src/app-icon.png"
install -Dm644 "$ROOT/LICENSE" "$WORK/src/LICENSE"
install -Dm644 "$ROOT/LICENSE-MIT" "$WORK/src/LICENSE-MIT"
install -Dm644 "$ROOT/crates/am-auth/LICENSE-hiro" "$WORK/src/LICENSE-hiro"
cat > "$WORK/src/apple-music-rust.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Apple Music Rust
Comment=Lossless Apple Music player
Exec=apple-music-rust
Icon=apple-music-rust
Terminal=false
Categories=AudioVideo;Audio;Player;
DESKTOP

# makepkg refuses to run as root. The official Arch image supplies the native
# package tools; only this package step runs in it, against the native binary.
docker run --rm \
  --env HOST_UID="$HOST_UID" \
  --env HOST_GID="$HOST_GID" \
  --volume "$WORK:/work" \
  archlinux:base-devel \
  bash -euc '
    pacman -Syu --noconfirm --needed zstd
    useradd --create-home builder
    chown -R builder:builder /work
    status=0
    runuser -u builder -- bash -euc "cd /work && makepkg --force --nodeps --noconfirm" || status=$?
    chown -R "$HOST_UID:$HOST_GID" /work
    exit "$status"
  '

PACKAGE="$(find "$WORK" -maxdepth 1 -type f -name '*.pkg.tar.zst' -print -quit)"
if [[ -z "$PACKAGE" ]]; then
  echo "makepkg did not produce an Arch package" >&2
  exit 1
fi
mv "$PACKAGE" "$ROOT/dist/apple-music-rust-$NAME.pkg.tar.zst"
ls -lh "$ROOT/dist/apple-music-rust-$NAME.pkg.tar.zst"

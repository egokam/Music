#!/usr/bin/env bash
# Builds apple-music-rust and adds it to the apps of this Linux user.
# Usage: ./scripts/install-linux.sh [--uninstall]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUST_MINOR=90 # the oldest Rust that can build the app is 1.90

BIN="$HOME/.local/bin/apple-music-rust"
SHARE="${XDG_DATA_HOME:-$HOME/.local/share}"
ICON="$SHARE/icons/hicolor/256x256/apps/apple-music-rust.png"
ENTRY="$SHARE/applications/apple-music-rust.desktop"

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BIN" "$ICON" "$ENTRY"
  echo "Removed. Your settings and downloads are still there."
  exit 0
fi

if [[ "$(id -u)" == 0 ]]; then
  echo "Run this as your own user: it asks for sudo when it needs it." >&2
  exit 1
fi

packages() {
  if command -v dnf >/dev/null; then
    sudo dnf install -y gcc curl pkgconf-pkg-config alsa-lib-devel libxkbcommon-devel \
      libxkbcommon-x11 wayland-devel libX11-devel libXi-devel libXcursor-devel \
      libXrandr-devel vulkan-loader mesa-vulkan-drivers
  elif command -v apt-get >/dev/null; then
    sudo apt-get update
    sudo apt-get install -y build-essential curl pkg-config libasound2-dev \
      libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libx11-dev libxi-dev \
      libxcursor-dev libxrandr-dev libvulkan1 mesa-vulkan-drivers
  elif command -v pacman >/dev/null; then
    sudo pacman -S --needed --noconfirm base-devel curl alsa-lib libxkbcommon \
      libxkbcommon-x11 wayland libx11 libxi libxcursor libxrandr vulkan-icd-loader
  elif command -v zypper >/dev/null; then
    sudo zypper --non-interactive install gcc curl pkgconf-pkg-config alsa-devel \
      libxkbcommon-devel libxkbcommon-x11-0 wayland-devel libX11-devel libXi-devel \
      libXcursor-devel libXrandr-devel libvulkan1
  else
    echo "Unknown distribution: install a C compiler, pkg-config and the headers of ALSA," >&2
    echo "xkbcommon, Wayland and X11 yourself. Going on with the build." >&2
  fi
}

rust_is_ready() {
  local version
  version="$(cargo --version 2>/dev/null)" || return 1
  [[ "$version" =~ ^cargo\ 1\.([0-9]+) ]] && ((BASH_REMATCH[1] >= RUST_MINOR))
}

echo "==> Packages"
packages

echo "==> Rust"
if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
if ! rust_is_ready; then
  if command -v rustup >/dev/null; then
    rustup toolchain install stable --profile minimal
    export RUSTUP_TOOLCHAIN=stable
  else
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
  fi
fi

echo "==> Build (the first one takes several minutes)"
cd "$ROOT"
cargo build --release -p am-app

echo "==> Install"
install -Dm755 target/release/apple-music-rust "$BIN"
install -Dm644 crates/am-ui/assets/app-icon.png "$ICON"
mkdir -p "$(dirname "$ENTRY")"
cat > "$ENTRY" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Apple Music Rust
Comment=Lossless Apple Music player for Linux
Exec="$BIN"
Icon=apple-music-rust
Terminal=false
Categories=AudioVideo;Audio;Player;
DESKTOP

echo "Done: open \"Apple Music Rust\" from your apps, or run $BIN"

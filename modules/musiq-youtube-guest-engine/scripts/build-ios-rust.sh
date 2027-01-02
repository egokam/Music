#!/usr/bin/env bash
set -euo pipefail

MODULE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUST_ROOT="$MODULE_ROOT/rust"
PLATFORM_NAME="${1:-iphoneos}"
CURRENT_ARCH="${2:-arm64}"

if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.0
fi
# shellcheck disable=SC1090
if [[ -f "$HOME/.cargo/env" ]]; then . "$HOME/.cargo/env"; fi

TARGET=""
case "$PLATFORM_NAME:$CURRENT_ARCH" in
  iphoneos:arm64) TARGET="aarch64-apple-ios" ;;
  iphonesimulator:arm64) TARGET="aarch64-apple-ios-sim" ;;
  iphonesimulator:x86_64) TARGET="x86_64-apple-ios" ;;
  *) echo "Unsupported Rust iOS target: $PLATFORM_NAME/$CURRENT_ARCH" >&2; exit 1 ;;
esac

rustup toolchain install 1.100.0 --profile minimal >/dev/null
rustup target add "$TARGET" --toolchain 1.100.0 >/dev/null
cd "$RUST_ROOT"
cargo +1.100.0 build --locked --release --target "$TARGET" -p sonora-yt-mobile-bridge

OUTPUT_DIR="$MODULE_ROOT/ios/build/$PLATFORM_NAME-$CURRENT_ARCH"
mkdir -p "$OUTPUT_DIR"
cp "$RUST_ROOT/target/$TARGET/release/libsonora_yt_mobile_bridge.a" \
  "$OUTPUT_DIR/libsonora_yt_mobile_bridge.a"

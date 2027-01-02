#!/usr/bin/env bash
set -euo pipefail

MODULE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUST_ROOT="$MODULE_ROOT/rust"
PLATFORM_NAME="${1:-iphoneos}"
CURRENT_ARCH="${2:-arm64}"

# Xcode can pass undefined_arch to a pod script phase during an archive.
# Device archives are arm64 and the standalone workflow prebuilds that slice.
if [[ "$PLATFORM_NAME" == "iphoneos" && "$CURRENT_ARCH" == "undefined_arch" ]]; then
  CURRENT_ARCH="arm64"
fi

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

# Keep Rust/QuickJS object files on the same deployment floor as the iOS pod.
# Without this, rustc defaults to iOS 10.0 and the final app link can fail on
# newer Darwin stack-check symbols even though the app itself targets iOS 16.
export IPHONEOS_DEPLOYMENT_TARGET=16.0

OUTPUT_DIR="$MODULE_ROOT/ios/build/$PLATFORM_NAME-$CURRENT_ARCH"
OUTPUT_LIBRARY="$OUTPUT_DIR/libsonora_yt_mobile_bridge.a"
if [[ "${MUSIQ_YT_RUST_PREBUILT:-0}" == "1" ]]; then
  if [[ ! -s "$OUTPUT_LIBRARY" ]]; then
    echo "Prebuilt YouTube Music Rust library is missing: $OUTPUT_LIBRARY" >&2
    exit 1
  fi
  echo "Using prebuilt YouTube Music Rust library: $OUTPUT_LIBRARY"
  exit 0
fi

rustup toolchain install 1.100.0 --profile minimal >/dev/null
rustup target add "$TARGET" --toolchain 1.100.0 >/dev/null
cd "$RUST_ROOT"
cargo +1.100.0 build --locked --release --target "$TARGET" -p sonora-yt-mobile-bridge

mkdir -p "$OUTPUT_DIR"
cp "$RUST_ROOT/target/$TARGET/release/libsonora_yt_mobile_bridge.a" \
  "$OUTPUT_LIBRARY"

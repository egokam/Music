#!/usr/bin/env bash
set -euo pipefail

MODULE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUST_ROOT="$MODULE_ROOT/rust"
JNI_LIBS="$MODULE_ROOT/android/src/main/jniLibs"

if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.0
fi
# shellcheck disable=SC1090
if [[ -f "$HOME/.cargo/env" ]]; then . "$HOME/.cargo/env"; fi

if [[ -z "${ANDROID_NDK_HOME:-}${ANDROID_NDK_ROOT:-}${ANDROID_HOME:-}" ]]; then
  echo 'Android NDK was not found. Set ANDROID_NDK_HOME or ANDROID_HOME before building the native engine.' >&2
  exit 1
fi

rustup toolchain install 1.100.0 --profile minimal >/dev/null
for TARGET in aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android; do
  rustup target add "$TARGET" --toolchain 1.100.0 >/dev/null
done

if ! command -v cargo-ndk >/dev/null 2>&1; then
  cargo +1.100.0 install cargo-ndk --locked
fi

mkdir -p "$JNI_LIBS"
cd "$RUST_ROOT"
cargo +1.100.0 ndk \
  -t arm64-v8a \
  -t armeabi-v7a \
  -t x86 \
  -t x86_64 \
  -o "$JNI_LIBS" \
  build --locked --release -p sonora-yt-mobile-bridge

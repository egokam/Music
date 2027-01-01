#!/usr/bin/env bash
set -euo pipefail

MODULE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bash "$MODULE_ROOT/scripts/prepare-mystify-source.sh"
if command -v rustup >/dev/null 2>&1; then
  rustup target add aarch64-linux-android x86_64-linux-android
fi
if ! cargo ndk --version >/dev/null 2>&1; then
  cargo install cargo-ndk --locked
fi
cargo ndk \
  -t arm64-v8a \
  -t x86_64 \
  -o "$MODULE_ROOT/android/build/generated/jniLibs" \
  build --locked --release --manifest-path "$MODULE_ROOT/rust/Cargo.toml"

#!/usr/bin/env bash
set -euo pipefail

if [[ "${EAS_BUILD_PLATFORM:-}" != "android" && "${EAS_BUILD_PLATFORM:-}" != "ios" ]]; then
  exit 0
fi

if ! command -v cargo >/dev/null 2>&1 || ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
fi

if [[ "$EAS_BUILD_PLATFORM" == "ios" ]]; then
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
else
  rustup target add aarch64-linux-android x86_64-linux-android
  if ! cargo ndk --version >/dev/null 2>&1; then
    cargo install cargo-ndk --locked
  fi
fi

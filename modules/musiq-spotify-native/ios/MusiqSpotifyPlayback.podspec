Pod::Spec.new do |s|
  s.name = 'MusiqSpotifyPlayback'
  s.version = '1.0.0'
  s.summary = 'Mystify PlayPlay audio integration for the Musiq mobile player.'
  s.description = s.summary
  s.license = { :type => 'MIT' }
  s.author = 'Musiq'
  s.homepage = 'https://github.com/egokam/Music'
  s.platforms = { :ios => '16.4' }
  s.source = { :git => 'https://github.com/egokam/Music.git' }
  s.swift_version = '5.9'
  s.source_files = '**/*.swift', 'include/**/*.h'
  s.public_header_files = 'include/**/*.h'
  s.resources = 'resources/*'
  s.dependency 'ExpoModulesCore'
  s.libraries = 'musiq_spotify_native'
  s.static_framework = true
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    'SWIFT_OBJC_BRIDGING_HEADER' => '$(PODS_TARGET_SRCROOT)/include/MusiqSpotifyPlayback.h',
    'SWIFT_COMPILATION_MODE' => 'wholemodule'
  }
  s.xcconfig = { 'LIBRARY_SEARCH_PATHS' => '$(BUILT_PRODUCTS_DIR) $(inherited)' }
  s.script_phase = {
    :name => 'Build Mystify Spotify native engine',
    :execution_position => :before_compile,
    :shell_path => '/bin/bash',
    :script => <<-SCRIPT
set -euo pipefail
MODULE_ROOT="$(cd "$PODS_TARGET_SRCROOT/.." && pwd)"
MANIFEST="$MODULE_ROOT/rust/Cargo.toml"
bash "$MODULE_ROOT/scripts/prepare-mystify-source.sh"
LIBS=()
for ARCH in $ARCHS; do
  case "$PLATFORM_NAME:$ARCH" in
    iphoneos:arm64) RUST_TARGET="aarch64-apple-ios" ;;
    iphonesimulator:arm64) RUST_TARGET="aarch64-apple-ios-sim" ;;
    iphonesimulator:x86_64) RUST_TARGET="x86_64-apple-ios" ;;
    *) echo "Unsupported Rust iOS target: $PLATFORM_NAME/$ARCH" >&2; exit 1 ;;
  esac
  if command -v rustup >/dev/null 2>&1; then
    rustup target add "$RUST_TARGET"
  fi
  cargo build --manifest-path "$MANIFEST" --locked --release --target "$RUST_TARGET"
  LIBS+=("$MODULE_ROOT/rust/target/$RUST_TARGET/release/libmusiq_spotify_native.a")
done
mkdir -p "$BUILT_PRODUCTS_DIR"
lipo -create "${LIBS[@]}" -output "$BUILT_PRODUCTS_DIR/libmusiq_spotify_native.a"
SCRIPT
  }
end

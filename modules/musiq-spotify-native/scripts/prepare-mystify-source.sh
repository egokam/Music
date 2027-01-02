#!/usr/bin/env bash
set -euo pipefail

MODULE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SOURCE_ROOT="$MODULE_ROOT/rust/vendor/apple-music-rust"
SOURCE_REV="6957a4f2743c0fed9c27ff1ee7a53b71fb7c0938"

if [[ ! -f "$SOURCE_ROOT/vendor/mystify-backend/crates/mystify-core/Cargo.toml" ]]; then
  mkdir -p "$(dirname "$SOURCE_ROOT")"
  git clone --filter=blob:none --no-checkout https://github.com/egokam/Music.git "$SOURCE_ROOT"
fi

if [[ ! -f "$SOURCE_ROOT/crates/am-audio/Cargo.toml" || ! -f "$SOURCE_ROOT/vendor/rust-glass/Cargo.toml" ]]; then
  git -C "$SOURCE_ROOT" sparse-checkout init --cone
  git -C "$SOURCE_ROOT" sparse-checkout set crates vendor/mystify-backend vendor/rust-glass
  if ! git -C "$SOURCE_ROOT" cat-file -e "$SOURCE_REV^{commit}" 2>/dev/null; then
    git -C "$SOURCE_ROOT" fetch --depth=1 origin "$SOURCE_REV"
  fi
  git -C "$SOURCE_ROOT" checkout --detach "$SOURCE_REV"
fi

python3 - "$SOURCE_ROOT/vendor/mystify-backend/Cargo.toml" <<'PY'
import pathlib
import sys

manifest = pathlib.Path(sys.argv[1])
text = manifest.read_text()
old = 'reqwest = { version = "0.12", features = ["json", "socks"] }'
new = 'reqwest = { version = "0.12", default-features = false, features = ["json", "socks", "rustls-tls-webpki-roots", "cookies", "gzip"] }'
if old in text:
    manifest.write_text(text.replace(old, new, 1))
elif new not in text:
    raise SystemExit("Mystify reqwest manifest changed; update the mobile TLS compatibility patch.")
PY

python3 - "$SOURCE_ROOT/crates/am-output/src/shared.rs" <<'PY'
# cpal 0.15's CoreAudio iOS backend rejects every Fixed buffer size. Let AVAudioUnit
# choose its supported callback size on iOS, as we already do on Linux.
import pathlib
import sys

source = pathlib.Path(sys.argv[1])
text = source.read_text()
old = 'if cfg!(target_os = "linux") {'
new = 'if cfg!(any(target_os = "linux", target_os = "ios")) {'
if old in text:
    source.write_text(text.replace(old, new, 1))
elif new not in text:
    raise SystemExit("Mystify CPAL buffer-size code changed; update the iOS output compatibility patch.")
PY

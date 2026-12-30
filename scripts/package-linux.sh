#!/usr/bin/env bash
# Packages a program already built, in dist/.
# Usage: bash scripts/package-linux.sh <tar|deb|rpm> <program> <name>
# Example: bash scripts/package-linux.sh deb target/release/apple-music-rust linux-x64
set -euo pipefail

KIND="${1:?tar, deb or rpm}"
PROGRAM="$(realpath "${2:?the program}")"
NAME="${3:?a name such as linux-x64}"
cd "$(dirname "$0")/.."

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
SUMMARY="Lossless Apple Music player"
OUT="$PWD/dist/apple-music-rust-$NAME"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p dist

# The files of an installed app: program, menu entry, icon and licences.
tree() {
  local root="$1"
  install -Dm755 "$PROGRAM" "$root/usr/bin/apple-music-rust"
  install -Dm644 crates/am-ui/assets/app-icon.png \
    "$root/usr/share/icons/hicolor/256x256/apps/apple-music-rust.png"
  install -Dm644 -t "$root/usr/share/doc/apple-music-rust" LICENSE* crates/am-auth/LICENSE-hiro
  mkdir -p "$root/usr/share/applications"
  cat > "$root/usr/share/applications/apple-music-rust.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Apple Music Rust
Comment=$SUMMARY
Exec=apple-music-rust
Icon=apple-music-rust
Terminal=false
Categories=AudioVideo;Audio;Player;
DESKTOP
}

case "$KIND" in
  tar)
    install -m755 "$PROGRAM" "$WORK/apple-music-rust"
    tar -C "$WORK" -czf "$OUT.tar.gz" apple-music-rust
    ;;
  deb)
    tree "$WORK/deb"
    mkdir "$WORK/deb/DEBIAN"
    chmod 755 "$WORK/deb"
    cat > "$WORK/deb/DEBIAN/control" <<CONTROL
Package: apple-music-rust
Version: $VERSION
Architecture: $(dpkg --print-architecture)
Maintainer: egokam <egokam@users.noreply.github.com>
Section: sound
Priority: optional
Homepage: https://github.com/egokam/Music
Depends: libc6 (>= 2.35), libasound2 | libasound2t64, libxkbcommon0, libvulkan1, libstdc++6, libx11-6, libxcb1, libxrandr2, libxcursor1, libxi6, libwayland-client0
Recommends: mesa-vulkan-drivers
Description: $SUMMARY
 A desktop app for Apple Music written in Rust. It needs a subscription.
CONTROL
    dpkg-deb --root-owner-group --build "$WORK/deb" "$OUT.deb"
    ;;
  rpm)
    tree "$WORK/files"
    cat > "$WORK/app.spec" <<SPEC
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: apple-music-rust
Version: $VERSION
Release: 1
Summary: $SUMMARY
License: (MIT OR Apache-2.0) AND AGPL-3.0-only
URL: https://github.com/egokam/Music
Requires: libvulkan.so.1()(64bit)
Requires: libxkbcommon.so.0()(64bit)
Requires: libstdc++.so.6()(64bit)
Requires: libasound.so.2()(64bit)
Requires: libX11.so.6()(64bit)
Requires: libxcb.so.1()(64bit)
Requires: libXrandr.so.2()(64bit)
Requires: libXcursor.so.1()(64bit)
Requires: libXi.so.6()(64bit)
Requires: libwayland-client.so.0()(64bit)

%description
A desktop app for Apple Music written in Rust. It needs a subscription.

%install
cp -a "$WORK/files/." "%{buildroot}/"

%files
/usr/bin/apple-music-rust
/usr/share/applications/apple-music-rust.desktop
/usr/share/icons/hicolor/256x256/apps/apple-music-rust.png
/usr/share/doc/apple-music-rust
SPEC
    rpmbuild -bb --define "_topdir $WORK/rpm" "$WORK/app.spec"
    cp "$WORK"/rpm/RPMS/*/*.rpm "$OUT.rpm"
    ;;
  *)
    echo "unknown kind: $KIND" >&2
    exit 1
    ;;
esac
ls -l dist

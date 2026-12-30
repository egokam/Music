#!/bin/sh
# Runs the bit-perfect test on ALSA's virtual cable inside a virtual machine, since the
# kernels of clouds and CI have no sound at all.
#
#   scripts/loopback-vm.sh <test program>
#
# Needs: qemu-system-x86 busybox-static kmod zstd libasound2-data, on Ubuntu or Debian.
set -eu

program=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root
mkdir -p "$work/packages" "$work/kernel" "$root/bin" "$root/proc" "$root/sys" "$root/dev" "$root/tmp"

release=$(apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks \
    --no-replaces --no-enhances linux-image-generic |
    sed -n 's/^linux-image-\([0-9].*-generic\)$/\1/p' | sort -V | tail -1)
echo "kernel $release"
cd "$work/packages"
for package in linux-image linux-modules linux-modules-extra; do
    # Newer releases have no package of extra modules: they are all in the first.
    apt-get download "$package-$release" || [ "$package" = linux-modules-extra ]
done
cd - >/dev/null
for package in "$work"/packages/*.deb; do
    dpkg-deb -x "$package" "$work/kernel"
done

for module in soundcore snd snd-timer snd-pcm snd-aloop; do
    file=$(find "$work/kernel" -name "$module.ko*" | head -1)
    case $file in
        *.zst) zstd -qdc "$file" >"$root/$module.ko" ;;
        *.ko) cp "$file" "$root/$module.ko" ;;
        *) [ "$module" = soundcore ] || { echo "no module $module"; exit 1; } ;;
    esac
done

cp "$(command -v busybox)" "$root/bin/busybox"
cp "$program" "$root/test"
ldd "$program" | grep -o '/[^ ]*' | while read -r library; do
    mkdir -p "$root$(dirname "$library")"
    cp -L "$library" "$root$library"
done
mkdir -p "$root/usr/share"
cp -r /usr/share/alsa "$root/usr/share/"

cat >"$root/init" <<'INIT'
#!/bin/busybox sh
/bin/busybox --install -s /bin
export PATH=/bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
for module in soundcore snd snd-timer snd-pcm snd-aloop; do
    [ ! -f /$module.ko ] || insmod /$module.ko
done
ip link set lo up
cat /proc/asound/cards
export AM_CABLE_OUT=hw:CARD=Loopback,DEV=0 AM_CABLE_IN=hw:CARD=Loopback,DEV=1
/test --ignored --nocapture && echo THE-CABLE-IS-EXACT
poweroff -f
INIT
chmod +x "$root/init"
(cd "$root" && find . | busybox cpio -o -H newc 2>/dev/null | gzip -1) >"$work/initramfs"

fast=
[ -w /dev/kvm ] && fast="-enable-kvm -cpu host"
# shellcheck disable=SC2086
timeout 300 qemu-system-x86_64 $fast -m 1024 -smp 2 -nographic -no-reboot -nic none \
    -kernel "$(find "$work/kernel/boot" -name 'vmlinuz-*' | head -1)" -initrd "$work/initramfs" \
    -append "console=ttyS0 quiet panic=-1" | tee "$work/log"
grep -q THE-CABLE-IS-EXACT "$work/log"

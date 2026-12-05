#!/bin/sh
# Assemble a bootable fungOS QEMU disk (qcow2) from the reproducible base tar.
#
# Inputs are the artifacts the existing builders already produce:
#   - fungOS/base/scripts/build.sh amd64 qemu-disk  -> fungos-qemu-disk-amd64.tar
#   - pinned component binaries (see --components)
# Nothing here rebuilds a distro: this step only lays a GPT disk, installs the
# base root filesystem, adds the component binaries and first-boot units, and
# writes the EFI bootloader. Requires root for loop mounts.
#
# Usage:
#   sudo ./build-qcow2.sh --base TAR --components DIR --out IMAGE.qcow2 [--size 4G]
#                         [--name fungos-qemu] [--serial]
#
# --components DIR must contain the binaries to install under /usr/local/bin:
#   mycelium (required), fungos-vfs (required), unibus-hub (optional),
#   loam (optional; recorded as absent when missing)
#
# Exit codes: 0 ok, 2 usage, 1 build failure.

set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
overlay="$script_dir/rootfs-overlay"
state_size=
esp_size=512MiB

base=
components=
out=
size=4G
name=fungos-qemu
serial_args="console=tty0 console=ttyS0,115200n8"

usage() {
  sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
}

while [ $# -gt 0 ]; do
  case "$1" in
    --base) base=$2; shift 2 ;;
    --components) components=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --size) size=$2; shift 2 ;;
    --state-size) state_size=$2; shift 2 ;;
    --esp-size) esp_size=$2; shift 2 ;;
    --overlay) overlay=$2; shift 2 ;;
    --name) name=$2; shift 2 ;;
    --no-serial) serial_args="console=tty0"; shift ;;
    -h|--help) usage ;;
    *) echo "unknown argument: $1" >&2; usage ;;
  esac
done

[ -n "$base" ] && [ -f "$base" ] || { echo "--base TAR is required" >&2; exit 2; }
[ -n "$components" ] && [ -d "$components" ] || { echo "--components DIR is required" >&2; exit 2; }
[ -n "$out" ] || { echo "--out IMAGE.qcow2 is required" >&2; exit 2; }
[ "$(id -u)" -eq 0 ] || { echo "must run as root (loop mounts, chroot)" >&2; exit 2; }

for bin in mycelium fungos-vfs; do
  [ -x "$components/$bin" ] || { echo "components: $bin is required" >&2; exit 2; }
done

work=$(mktemp -d "${TMPDIR:-/tmp}/fungos-disk.XXXXXX")
rootfs="$work/rootfs"
raw="$work/disk.raw"
esp_label=FUNGOS-ESP
root_label=fungos-root
root_uuid=$(cat /proc/sys/kernel/random/uuid)
loop=
mnt="$work/mnt"

cleanup() {
  set +e
  mountpoint -q "$mnt/boot/efi" && umount "$mnt/boot/efi"
  mountpoint -q "$mnt/dev" && umount "$mnt/dev"
  mountpoint -q "$mnt/proc" && umount "$mnt/proc"
  mountpoint -q "$mnt/sys" && umount "$mnt/sys"
  mountpoint -q "$mnt" && umount "$mnt"
  [ -n "$loop" ] && losetup -d "$loop" 2>/dev/null
  find "$work" -maxdepth 1 -name 'loop*' -exec losetup -d {} \; 2>/dev/null
  rm -rf "$work"
}
trap cleanup EXIT INT TERM

say() { printf '==> %s\n' "$*"; }

say "base tar: $base"
say "components: $components"
mkdir -p "$rootfs"
tar --numeric-owner -xpf "$base" -C "$rootfs"

say "installing component binaries"
install -d -m 0755 "$rootfs/usr/local/bin"
for bin in mycelium fungos-vfs unibus-hub; do
  if [ -x "$components/$bin" ]; then
    install -m 0755 "$components/$bin" "$rootfs/usr/local/bin/$bin"
    say "  $bin $(sha256sum "$components/$bin" | cut -d' ' -f1)"
  else
    say "  $bin absent"
  fi
done
if [ -x "$components/loam" ]; then
  install -m 0755 "$components/loam" "$rootfs/usr/local/bin/loam"
  say "  loam $(sha256sum "$components/loam" | cut -d' ' -f1)"
else
  say "  loam absent (recorded in /usr/lib/fungos/disk-image.json)"
fi

say "applying disk-image overlay: $overlay"
cp -a "$overlay/." "$rootfs/"

# systemd-backed overlays only; OpenRC overlays carry their own runlevels.
if [ -d "$overlay/etc/systemd" ]; then
# systemd wants the units enabled by symlink; the overlay ships unit files only.
enable() {
  unit=$1
  install -d -m 0755 "$rootfs/etc/systemd/system/$2.wants"
  ln -sfn "/etc/systemd/system/$unit" "$rootfs/etc/systemd/system/$2.wants/$unit"
}
enable fungos-first-boot-identity.service multi-user.target
enable fungos-boot-receipt.service multi-user.target
enable unibus-hub.service multi-user.target
# mycelium.service is installed but deliberately not enabled: an unenrolled
# peer is inert, and enabling it would only produce a restart loop.
install -m 0644 "$overlay/etc/systemd/system/mycelium.service" \
  "$rootfs/etc/systemd/system/mycelium.service"
fi

# No baked identity or credentials: the base build already empties machine-id
# and removes ssh host keys; assert it here so the image cannot regress.
: > "$rootfs/etc/machine-id"
rm -f "$rootfs"/etc/ssh/ssh_host_*_key "$rootfs"/etc/ssh/ssh_host_*_key.pub
rm -rf "$rootfs/var/lib/mycelium"
printf 'fungos\n' > "$rootfs/etc/hostname"
[ ! -e "$rootfs/etc/fungos/first-contact.env" ] || {
  echo "refusing to bake a first-contact environment" >&2; exit 1; }
[ ! -s "$rootfs/etc/unibus/hub.json" ] || {
  echo "refusing to bake an unibus hub configuration" >&2; exit 1; }

kver=$(basename "$(ls "$rootfs"/boot/vmlinuz-* | head -1)" | sed 's/^vmlinuz-//')
[ -n "$kver" ] || { echo "no kernel in base tar" >&2; exit 1; }

say "writing component manifest"
install -d -m 0755 "$rootfs/usr/lib/fungos"
{
  echo "image_profile=qemu-disk"
  echo "base_artifact=$(basename "$base")"
  echo "base_artifact_sha256=$(sha256sum "$base" | cut -d' ' -f1)"
  echo "kernel_version=$kver"
  echo "root_uuid=$root_uuid"
  for bin in mycelium fungos-vfs unibus-hub loam; do
    if [ -x "$rootfs/usr/local/bin/$bin" ]; then
      echo "component_$bin=$(sha256sum "$rootfs/usr/local/bin/$bin" | cut -d' ' -f1)"
    else
      echo "component_$bin=absent"
    fi
  done
  echo "built_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$rootfs/usr/lib/fungos/disk-image.json"
cat "$rootfs/usr/lib/fungos/disk-image.json"

say "partitioning $raw ($size)"
truncate -s "$size" "$raw"
to_bytes() { printf '%s' "$1" | sed 's/MiB$/M/; s/GiB$/G/; s/KiB$/K/'; }
esp_end=$(( 1 + $(numfmt --from=iec "$(to_bytes "$esp_size")") / 1048576 ))
if [ -n "$state_size" ]; then
  size_mb=$(( $(numfmt --from=iec "$(to_bytes "$size")") / 1048576 ))
  state_mb=$(( $(numfmt --from=iec "$(to_bytes "$state_size")") / 1048576 ))
  root_end=$(( size_mb - state_mb ))
  [ "$root_end" -gt $(( esp_end + 64 )) ] || { echo "state partition leaves no root space" >&2; exit 1; }
  parted -s "$raw" mklabel gpt \
    mkpart ESP fat32 1MiB "${esp_end}MiB" \
    set 1 esp on \
    mkpart root ext4 "${esp_end}MiB" "${root_end}MiB" \
    mkpart state ext4 "${root_end}MiB" 100%
else
  parted -s "$raw" mklabel gpt \
    mkpart ESP fat32 1MiB "${esp_end}MiB" \
    set 1 esp on \
    mkpart root ext4 "${esp_end}MiB" 100%
fi
loop=$(losetup --find --show --partscan "$raw")
p1="${loop}p1"
p2="${loop}p2"
[ -b "$p1" ] && [ -b "$p2" ] || { echo "loop partition scan failed" >&2; exit 1; }
p3=
state_label=FUNGOS-STATE
if [ -n "$state_size" ]; then
  p3="${loop}p3"
  [ -b "$p3" ] || { echo "no state partition" >&2; exit 1; }
  mkfs.ext4 -q -F -L "$state_label" "$p3"
fi
mkfs.vfat -F 32 -n "$esp_label" "$p1" >/dev/null
mkfs.ext4 -q -F -L "$root_label" -U "$root_uuid" "$p2"

say "installing root filesystem"
mkdir -p "$mnt"
mount "$p2" "$mnt"
tar --numeric-owner -xpf "$base" -C "$mnt"
cp -a "$rootfs/." "$mnt/"

if [ -n "$p3" ]; then
  say "populating persistent state partition"
  mnt_state="$work/state"
  mkdir -p "$mnt_state"
  mount "$p3" "$mnt_state"
  mkfs_state_label=$([ -n "${FUNGOS_STATE_LABEL:-}" ] && echo "$FUNGOS_STATE_LABEL" || echo "FUNGOS-STATE")
  for d in etc var home; do
    if [ -d "$mnt/$d" ]; then cp -a "$mnt/$d" "$mnt_state/$d"; else mkdir -p "$mnt_state/$d"; fi
  done
  : > "$mnt_state/.fungos-state"
  umount "$mnt_state"
fi

say "installing EFI bootloader"
mkdir -p "$mnt/boot/efi"
mount "$p1" "$mnt/boot/efi"
for d in dev proc sys; do mount --bind "/$d" "$mnt/$d"; done

initrd=$(ls "$mnt"/boot/initrd.img-* 2>/dev/null | head -1)
[ -n "$initrd" ] || initrd=$(ls "$mnt"/boot/initramfs-* 2>/dev/null | head -1)
[ -f "$initrd" ] || { echo "no initramfs in base tar" >&2; exit 1; }

if [ -n "$p3" ]; then root_mode=ro; extra_cmdline=""; else root_mode=rw; extra_cmdline="systemd.journald.forward_to_console=1 rd.neednet=0"; fi
cat > "$mnt/boot/grub/grub.cfg" <<EOF
set timeout=0
set default=0
serial --unit=0 --speed=115200
terminal_input serial console
terminal_output serial console

menuentry 'fungOS' {
  linux /boot/vmlinuz-$kver root=UUID=$root_uuid $root_mode rootfstype=ext4 $serial_args \
    ${extra_cmdline}
  initrd /boot/$(basename "$initrd")
}
EOF

chroot "$mnt" grub-install --target=x86_64-efi --efi-directory=/boot/efi \
  --boot-directory=/boot --removable --no-nvram >/dev/null
chroot "$mnt" update-grub >/dev/null 2>&1 || true
# update-grub may rewrite the menu; restore the serial-first configuration.
cat > "$mnt/boot/grub/grub.cfg" <<EOF
set timeout=0
set default=0
serial --unit=0 --speed=115200
terminal_input serial console
terminal_output serial console

menuentry 'fungOS' {
  linux /boot/vmlinuz-$kver root=UUID=$root_uuid $root_mode rootfstype=ext4 $serial_args \
    ${extra_cmdline}
  initrd /boot/$(basename "$initrd")
}
EOF

for d in dev proc sys; do umount "$mnt/$d"; done
umount "$mnt/boot/efi"
umount "$mnt"

say "converting to qcow2"
mkdir -p "$(dirname "$out")"
rm -f "$out"
qemu-img convert -f raw -O qcow2 -o lazy_refcounts=on "$raw" "$out"
# A root build must not leave an image the invoking user cannot boot.
if [ -n "${SUDO_USER:-}" ]; then chown "${SUDO_UID:-}:${SUDO_GID:-}" "$out"; fi
qemu-img info "$out" | sed -n '1,4p'

say "wrote $out"
echo "image_sha256=$(sha256sum "$out" | cut -d' ' -f1)"
echo "image_size_bytes=$(stat -c %s "$out")"
echo "root_uuid=$root_uuid"
echo "kernel_version=$kver"

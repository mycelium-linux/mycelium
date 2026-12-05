#!/bin/sh
# Build the pinned Alpine fungOS root filesystem.
#
# A second bootstrap backend for the same base profile set: the Debian backend
# stays in build.sh, and both feed the same disk-image assembly. No forked
# distribution: this script only produces the root filesystem tar + manifest.
#
# Pinning: the Alpine minirootfs release is pinned by version and SHA-256; the
# apk repositories are pinned to a release branch. apk has no per-package
# snapshot pinning, so installed package versions are recorded in the manifest
# and must be reviewed when the branch moves.
set -eu

base_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
# shellcheck source=/dev/null
. "$base_dir/config/alpine.env"

optional=
while [ $# -gt 0 ]; do
  case "$1" in
    --optional) [ -n "${2:-}" ] || { echo "--optional needs a file" >&2; exit 2; }; optional="$optional $2"; shift 2 ;;
    amd64|arm64) arch=$1; shift ;;
    *) echo "usage: $0 {amd64|arm64} [--optional PACKAGES]" >&2; exit 2 ;;
  esac
done
arch=${arch:-amd64}
case "$arch" in
  amd64) alpine_arch=x86_64 ;;
  arm64) alpine_arch=aarch64 ;;
  *) echo "usage: $0 {amd64|arm64}" >&2; exit 2 ;;
esac

out_dir=${OUT_DIR:-"$base_dir/out"}
work_dir=${WORK_DIR:-"$base_dir/.work/alpine/$arch"}
rootfs="$work_dir/rootfs"
artifact="$out_dir/fungos-alpine-$arch.tar"
manifest="$out_dir/fungos-alpine-$arch.manifest"
packages_file="$base_dir/profiles/alpine-qemu.packages"

mkdir -p "$out_dir" "$work_dir"
[ ! -e "$rootfs" ] || { echo "refusing non-clean work directory: $rootfs" >&2; exit 1; }

mini="$work_dir/$ALPINE_MINIROOTFS"
if [ ! -f "$mini" ]; then
  curl -fL --retry 3 -o "$mini.tmp" "$ALPINE_MIRROR/$ALPINE_BRANCH/releases/$alpine_arch/$ALPINE_MINIROOTFS"
  mv "$mini.tmp" "$mini"
fi
echo "$ALPINE_MINIROOTFS_SHA256  $mini" | sha256sum -c -

mkdir -p "$rootfs"
tar -xzf "$mini" -C "$rootfs"

sed -e 's/[[:space:]]*#.*$//' -e '/^[[:space:]]*$/d' "$packages_file" > "$work_dir/packages"
# Optional profiles are opt-in and never part of the headless gate.
for opt in $optional; do
  [ -f "$opt" ] || { echo "optional profile not found: $opt" >&2; exit 1; }
  sed -e 's/[[:space:]]*#.*$//' -e '/^[[:space:]]*$/d' "$opt" >> "$work_dir/packages"
done
LC_ALL=C sort -u "$work_dir/packages" -o "$work_dir/packages"
packages=$(paste -sd' ' "$work_dir/packages")
printf '%s\n%s\n' "https://$ALPINE_MIRROR_HOST/$ALPINE_BRANCH/main" \
  "https://$ALPINE_MIRROR_HOST/$ALPINE_BRANCH/community" > "$rootfs/etc/apk/repositories"

cp /etc/resolv.conf "$rootfs/etc/resolv.conf"
for d in dev proc sys; do mount --bind "/$d" "$rootfs/$d"; done
cleanup() { for d in dev proc sys; do umount "$rootfs/$d" 2>/dev/null || true; done; }
trap cleanup EXIT INT TERM

chroot "$rootfs" /sbin/apk update
# shellcheck disable=SC2086
# apk's grub trigger runs grub-probe, which cannot resolve a device inside a
# plain chroot. The bootloader is installed onto the disk by the image builder,
# so a trigger failure here is tolerated; the required binaries are asserted.
chroot "$rootfs" /sbin/apk add --no-cache $packages || true
for bin in /sbin/openrc /sbin/apk /usr/sbin/grub-install; do
  [ -x "$rootfs$bin" ] || { echo "missing $bin after apk add" >&2; exit 1; }
done

# Remove package caches and host-specific state. Identity is generated at first
# boot: no machine-id, no SSH host keys, no user credentials.
rm -rf "$rootfs"/var/cache/apk/* "$rootfs"/etc/apk/keys/*-local
rm -f "$rootfs"/etc/ssh/ssh_host_*_key "$rootfs"/etc/ssh/ssh_host_*_key.pub
: > "$rootfs/etc/machine-id"
: > "$rootfs/etc/hostname.placeholder"
cat > "$rootfs/etc/hostname" <<'HOST'
fungos
HOST

cleanup
trap - EXIT INT TERM

(cd "$rootfs" && find . -xdev -print0 | xargs -0 touch -h --date="@$SOURCE_DATE_EPOCH")
tar --numeric-owner --owner=0 --group=0 --mtime="@$SOURCE_DATE_EPOCH" \
  --format=posix --pax-option=delete=atime,delete=ctime -C "$rootfs" -cf "$artifact" .

{
  echo "architecture=$arch"
  echo "alpine_branch=$ALPINE_BRANCH"
  echo "alpine_version=$ALPINE_VERSION"
  echo "minirootfs=$ALPINE_MINIROOTFS"
  echo "minirootfs_sha256=$ALPINE_MINIROOTFS_SHA256"
  echo "source_date_epoch=$SOURCE_DATE_EPOCH"
  echo "profile=alpine-qemu"
  echo "artifact=$(basename "$artifact")"
  echo "artifact_sha256=$(sha256sum "$artifact" | cut -d' ' -f1)"
  echo "packages_sha256=$(sha256sum "$work_dir/packages" | cut -d' ' -f1)"
  sed -n 's/^/package=/p' /dev/null
  chroot "$rootfs" /sbin/apk info -v 2>/dev/null | LC_ALL=C sort | sed 's/^/package=/'
} > "$manifest"
(cd "$out_dir" && sha256sum "$(basename "$artifact")") > "$artifact.sha256"
echo "built $artifact"

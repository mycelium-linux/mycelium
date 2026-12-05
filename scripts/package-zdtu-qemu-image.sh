#!/usr/bin/env bash
# Package the zdtu VFS+Records checkpoint binaries into a full fungOS qcow2.
#
# This is a release-candidate packaging helper, not a publisher. It copies the
# verified base image, installs the two binaries from the same source commit,
# records their digests inside the image, and emits a candidate manifest.
# The base image is never modified.
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: package-zdtu-qemu-image.sh \
  --base IMAGE.qcow2 --base-sha256 SHA \
  --backup-bin PATH --vfs-bin PATH \
  --source-commit COMMIT \
  --out NEW.qcow2

Environment: SUDO (default sudo -n), NBD_DEV (optional fixed /dev/nbdN).
USAGE
}

BASE= BASE_SHA= BACKUP_BIN= VFS_BIN= SOURCE_COMMIT= OUT=
while [ $# -gt 0 ]; do
  case "$1" in
    --base) BASE=$2; shift 2 ;;
    --base-sha256) BASE_SHA=$2; shift 2 ;;
    --backup-bin) BACKUP_BIN=$2; shift 2 ;;
    --vfs-bin) VFS_BIN=$2; shift 2 ;;
    --source-commit) SOURCE_COMMIT=$2; shift 2 ;;
    --out) OUT=$2; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
[ -n "$BASE" ] && [ -n "$BASE_SHA" ] && [ -n "$BACKUP_BIN" ] && [ -n "$VFS_BIN" ] && [ -n "$SOURCE_COMMIT" ] && [ -n "$OUT" ] || { usage >&2; exit 2; }
[ -f "$BASE" ] || { echo "missing base image: $BASE" >&2; exit 1; }
[ -x "$BACKUP_BIN" ] || { echo "missing backup binary: $BACKUP_BIN" >&2; exit 1; }
[ -x "$VFS_BIN" ] || { echo "missing VFS binary: $VFS_BIN" >&2; exit 1; }
[ ! -e "$OUT" ] || { echo "refusing existing output: $OUT" >&2; exit 1; }
for tool in qemu-img qemu-nbd sha256sum python3; do command -v "$tool" >/dev/null || { echo "missing $tool" >&2; exit 1; }; done

SUDO=${SUDO:-sudo -n}
$SUDO true
got=$(sha256sum "$BASE" | awk '{print $1}')
[ "$got" = "$BASE_SHA" ] || { echo "base digest mismatch: got $got want $BASE_SHA" >&2; exit 1; }
backup_sha=$(sha256sum "$BACKUP_BIN" | awk '{print $1}')
vfs_sha=$(sha256sum "$VFS_BIN" | awk '{print $1}')

work=$(mktemp -d)
mount_dir=$work/mnt
dev=${NBD_DEV:-}
cleanup() {
  [ -n "${dev:-}" ] && { $SUDO umount "$mount_dir" 2>/dev/null || true; $SUDO qemu-nbd -d "$dev" >/dev/null 2>&1 || true; }
  rm -rf "$work"
}
trap cleanup EXIT

qemu-img convert -U -O qcow2 "$BASE" "$OUT"
if [ -z "$dev" ]; then
  for n in $(seq 0 15); do
    if [ -e "/dev/nbd$n" ] && [ ! -s "/sys/block/nbd$n/pid" ]; then dev=/dev/nbd$n; break; fi
  done
fi
[ -n "$dev" ] || { echo "no free nbd device" >&2; exit 1; }
$SUDO qemu-nbd -c "$dev" "$OUT"
sleep 1
$SUDO mkdir -p "$mount_dir"
$SUDO mount "${dev}p2" "$mount_dir"
$SUDO install -m 0755 "$BACKUP_BIN" "$mount_dir/usr/local/bin/fungos-vfs-backup"
$SUDO install -m 0755 "$VFS_BIN" "$mount_dir/usr/local/bin/fungos-vfs"
$SUDO mkdir -p "$mount_dir/etc/fungos"
$SUDO tee "$mount_dir/etc/fungos/zdtu-component.json" >/dev/null <<JSON
{
  "schema": "fpl.fungos.zdtu-component.v1",
  "source_repo": "github.com/mycelium-linux/fungos-vfs",
  "source_commit": "$SOURCE_COMMIT",
  "target": "x86_64-unknown-linux-musl",
  "base_image_sha256": "$BASE_SHA",
  "components": {
    "/usr/local/bin/fungos-vfs": "$vfs_sha",
    "/usr/local/bin/fungos-vfs-backup": "$backup_sha"
  },
  "note": "Both binaries are from the same source commit so the VFS state layout matches checkpoint restore."
}
JSON
$SUDO sync
$SUDO umount "$mount_dir"
$SUDO qemu-nbd -d "$dev"
dev=
qemu-img check "$OUT" >/dev/null
candidate_sha=$(sha256sum "$OUT" | awk '{print $1}')
python3 - "$OUT" "$candidate_sha" "$BASE" "$BASE_SHA" "$BACKUP_BIN" "$backup_sha" "$VFS_BIN" "$vfs_sha" "$SOURCE_COMMIT" <<'PY'
import json, sys
out, out_sha, base, base_sha, backup, backup_sha, vfs, vfs_sha, commit = sys.argv[1:]
print(json.dumps({
  "schema": "muse.zdtu.qemu-candidate.v1",
  "candidate": {"path": out, "sha256": out_sha, "size_bytes": __import__("os").path.getsize(out)},
  "base": {"path": base, "sha256": base_sha},
  "components": {
    "/usr/local/bin/fungos-vfs": vfs_sha,
    "/usr/local/bin/fungos-vfs-backup": backup_sha,
  },
  "source": {"repo": "github.com/mycelium-linux/fungos-vfs", "commit": commit},
  "published": False,
}, indent=2))
PY

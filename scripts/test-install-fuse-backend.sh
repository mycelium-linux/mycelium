#!/usr/bin/env bash
# Tests for macOS FUSE backend selection: FUSE-T is preferred when it is already
# installed, macFUSE is the explicit fallback, and an explicit missing backend is
# reported instead of silently substituting the other one.
#
# Run: scripts/test-install-fuse-backend.sh
set -Eeuo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-fuse-backend.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$1"; }

MYCELIUM_INSTALL_LIB=1
export MYCELIUM_INSTALL_LIB
# shellcheck disable=SC1091
source "$ROOT/install.sh"

# Keep the probe entirely inside the fixture; no host paths or security state
# are inspected by the test.
uname() {
    case "${1:-}" in
        -s) printf 'Darwin\n' ;;
        -m) printf 'arm64\n' ;;
        *) command uname "$@" ;;
    esac
}
FUSE_T_LIB=$WORK/libfuse-t.dylib
FUSE_T_FRAMEWORK=$WORK/fuse_t.framework/fuse_t
FUSE_T_DAEMON=$WORK/go-nfsv4
MACFUSE_FS=$WORK/macfuse.fs

reset_probe() {
    rm -rf "$WORK/libfuse-t.dylib" "$WORK"/libfuse-t-*.dylib "$WORK/fuse_t.framework" "$WORK/go-nfsv4" "$WORK/macfuse.fs"
    FUSE_BACKEND=auto
}

reset_probe
resolve_fuse_backend
[ "$FUSE_BACKEND" = none ] || fail "auto selected $FUSE_BACKEND with no backend installed"
ok "auto reports no backend when neither is installed"

reset_probe
mkdir -p "$MACFUSE_FS"
resolve_fuse_backend
[ "$FUSE_BACKEND" = macfuse ] || fail "auto did not select macFUSE"
ok "auto selects an installed macFUSE"

reset_probe
touch "$FUSE_T_LIB"
mkdir -p "$MACFUSE_FS"
resolve_fuse_backend
[ "$FUSE_BACKEND" = fuse-t ] || fail "auto preferred $FUSE_BACKEND over FUSE-T"
ok "auto prefers FUSE-T over macFUSE"

reset_probe
touch "$WORK/libfuse-t-1.2.9.dylib"
resolve_fuse_backend
[ "$FUSE_BACKEND" = fuse-t ] || fail "a versioned FUSE-T dylib was not detected"
ok "a versioned FUSE-T dylib is detected"

reset_probe
mkdir -p "$(dirname "$FUSE_T_FRAMEWORK")"
touch "$FUSE_T_FRAMEWORK"
resolve_fuse_backend
[ "$FUSE_BACKEND" = fuse-t ] || fail "the FUSE-T framework was not detected"
ok "the FUSE-T framework is detected"

reset_probe
touch "$FUSE_T_LIB"
FUSE_BACKEND=macfuse
if resolve_fuse_backend; then fail "explicit macFUSE was accepted when only FUSE-T is present"; fi
[ "$FUSE_BACKEND" = macfuse ] || fail "a failed explicit selection changed the requested backend"
ok "an explicit missing macFUSE is refused without falling back"

reset_probe
mkdir -p "$MACFUSE_FS"
FUSE_BACKEND=fuse-t
if resolve_fuse_backend; then fail "explicit FUSE-T was accepted when only macFUSE is present"; fi
[ "$FUSE_BACKEND" = fuse-t ] || fail "a failed explicit selection changed the requested backend"
ok "an explicit missing FUSE-T is refused without falling back"

reset_probe
FUSE_BACKEND=none
resolve_fuse_backend
[ "$FUSE_BACKEND" = none ] || fail "explicit none selected $FUSE_BACKEND"
ok "explicit none disables the mount backend"

# The mount guard is what keeps an upgrade from booting out a live mount.
mount() { printf 'fungos on /Users/test/fungOS (macfuse, local)\n'; }
fuse_mount_active /Users/test/fungOS || fail "active mount was not detected"
if fuse_mount_active /Users/test/fungOS-other; then fail "mount guard matched a path prefix"; fi
ok "active VFS mount is detected exactly, not by prefix"

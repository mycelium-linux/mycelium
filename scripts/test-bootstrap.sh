#!/bin/sh
# Tests for the canonical POSIX bootstrap. No network, no host install, no
# service changes: every fixture is a temporary directory and a throwaway key.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-bootstrap-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM

fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$1"; }

MYCELIUM_BOOTSTRAP_LIB=1
export MYCELIUM_BOOTSTRAP_LIB
# shellcheck disable=SC1091
. "$ROOT/packaging/install.sh"

# --- detection and target selection -----------------------------------------
expect_ok() {
    label=$1; shift
    ( "$@" ) >/dev/null 2>&1 || fail "$label"
    ok "$label"
}
expect_fail() {
    label=$1; shift
    if ( "$@" ) >/dev/null 2>&1; then fail "$label"; fi
    ok "$label"
}

MYCELIUM_TEST_OS=FreeBSD
expect_fail "BSD is refused instead of being treated as Linux" detect_os

MYCELIUM_TEST_OS=Linux MYCELIUM_TEST_ARCH=x86_64 MYCELIUM_TEST_LIBC=musl
detect_os; detect_arch; detect_libc; select_target
[ "$TARGET" = x86_64-unknown-linux-musl ] || fail "musl target mismatch: $TARGET"
ok "Linux x86_64 musl selects the musl target"

MYCELIUM_TEST_OS=Linux MYCELIUM_TEST_ARCH=aarch64 MYCELIUM_TEST_LIBC=gnu
detect_os; detect_arch; detect_libc; select_target
[ "$TARGET" = aarch64-unknown-linux-gnu ] || fail "gnu target mismatch: $TARGET"
ok "Linux aarch64 glibc selects the gnu target"

MYCELIUM_TEST_OS=Darwin MYCELIUM_TEST_ARCH=arm64 MYCELIUM_TEST_LIBC=libSystem
detect_os; detect_arch; detect_libc; select_target
[ "$TARGET" = aarch64-apple-darwin ] || fail "Darwin target mismatch: $TARGET"
ok "macOS arm64 selects the Darwin target"

mkdir -p "$WORK/openrc-bin"
cat >"$WORK/openrc-bin/rc-service" <<'SH'
#!/bin/sh
exit 0
SH
chmod 755 "$WORK/openrc-bin/rc-service"
MYCELIUM_TEST_SERVICE_MANAGER=
OS=Linux
SERVICE_MANAGER=
OLD_PATH=$PATH
PATH="$WORK/openrc-bin"
detect_service_manager
PATH=$OLD_PATH
[ "$SERVICE_MANAGER" = openrc ] || fail "OpenRC was not detected"
ok "OpenRC is detected (native adapter intentionally absent)"

MYCELIUM_TEST_ARCH=riscv64
expect_fail "unsupported architecture is refused" detect_arch

MYCELIUM_TEST_ARCH=x86_64 MYCELIUM_TEST_LIBC=uclibc
expect_fail "unsupported libc is refused" detect_libc

# --- dry-run changes nothing -------------------------------------------------
: >"$WORK/dryrun.log"
DRY_RUN=1
ENROLL=yes
PREFIX=$WORK/dryrun-prefix
BINDIR=$PREFIX/bin
# install_release prints and returns; run_setup must not execute.
install_release >/dev/null
run_setup >/dev/null
[ ! -e "$PREFIX/bin" ] || fail "dry run created the install directory"
ok "dry run performs no installation or enrollment"
DRY_RUN=0

# --- signed release fixture --------------------------------------------------
TARGET=x86_64-unknown-linux-musl
release=$WORK/release/canary/$TARGET
mkdir -p "$release"
cat >"$WORK/mycelium" <<'BIN'
#!/bin/sh
printf '%s\n' "$*" >>"$MYCELIUM_TEST_LOG"
if [ "${1:-}" = doctor ]; then exit 0; fi
if [ "${1:-}" = setup ]; then
    while [ $# -gt 0 ]; do
        if [ "$1" = --claim-file ]; then
            mode=$(ls -l "$2" | awk '{print $1}')
            printf 'claim-mode %s\n' "$mode" >>"$MYCELIUM_TEST_LOG"
        fi
        shift
    done
fi
exit 0
BIN
chmod 755 "$WORK/mycelium"
cp "$WORK/mycelium" "$release/mycelium"
digest=$(sha256_file "$release/mycelium")
cat >"$release/release-manifests.json" <<JSON
[{"version":"0.0.0-test","channel":"canary","target":"$TARGET","protocol_version":1,"artifact_digest":"$digest","artifact_size":$(wc -c <"$release/mycelium"),"signer":"$(printf 'a%.0s' {1..64})","signature":""}]
JSON
ssh-keygen -q -t ed25519 -N '' -C release@fpl.dev -f "$WORK/key"
ssh-keygen -Y sign -f "$WORK/key" -n mycelium-release "$release/release-manifests.json" >/dev/null
SSH_SIGNER=$(cat "$WORK/key.pub")
export SSH_SIGNER
cp "$release/release-manifests.json" "$WORK/manifest.json"
cp "$release/release-manifests.json.sig" "$WORK/manifest.json.sig"

verify_release "$WORK/manifest.json" "$WORK/manifest.json.sig" "$release/mycelium" >/dev/null
ok "accepts a valid signed manifest and matching binary"

cp "$release/mycelium" "$WORK/tampered"
printf '\n# tampered\n' >>"$WORK/tampered"
expect_fail "rejects a tampered binary" verify_release "$WORK/manifest.json" "$WORK/manifest.json.sig" "$WORK/tampered"

TARGET=wrong-target
expect_fail "rejects a manifest without this target" verify_release "$WORK/manifest.json" "$WORK/manifest.json.sig" "$release/mycelium"
TARGET=x86_64-unknown-linux-musl

cp "$WORK/manifest.json" "$WORK/wrong-channel.json"
cp "$WORK/manifest.json.sig" "$WORK/wrong-channel.json.sig"
CHANNEL=stable
expect_fail "rejects a manifest for a different channel" verify_release "$WORK/wrong-channel.json" "$WORK/wrong-channel.json.sig" "$release/mycelium"
CHANNEL=canary

expect_fail "rejects a missing manifest signature" verify_release "$WORK/manifest.json" "$WORK/missing.sig" "$release/mycelium"

TRUSTED_KEYS=deadbeef
expect_fail "rejects a signer outside MYCELIUM_RELEASE_KEYS" verify_release "$WORK/manifest.json" "$WORK/manifest.json.sig" "$release/mycelium"
TRUSTED_KEYS=

# --- atomic/idempotent install and enrollment handoff -----------------------
BASE=file://$WORK/release
CHANNEL=canary
PREFIX=$WORK/prefix
BINDIR=$PREFIX/bin
mkdir -p "$BINDIR"
install_release >/dev/null
[ -x "$BINDIR/mycelium" ] || fail "binary was not installed"
[ "$(sha256_file "$BINDIR/mycelium")" = "$digest" ] || fail "installed binary digest mismatch"
ok "installs the verified binary atomically"

install_release >/dev/null
[ ! -f "$BINDIR/mycelium.previous" ] || fail "idempotent rerun created an unnecessary backup"
ok "idempotent rerun keeps the current binary"

export MYCELIUM_TEST_LOG=$WORK/mycelium.log
: >"$MYCELIUM_TEST_LOG"
ENROLL=no
run_setup >/dev/null
grep -q 'doctor --binary-only' "$MYCELIUM_TEST_LOG" || fail "binary-only doctor was not run"
ok "--no-enroll runs the binary-only readiness profile"

: >"$MYCELIUM_TEST_LOG"
ENROLL=yes
CLAIM=TEST-CLAIM
run_setup >/dev/null
grep -q 'claim-mode -rw-------' "$MYCELIUM_TEST_LOG" || fail "claim file was not 0600"
[ ! -f "$HOME/.mycelium/claim.txt" ] || fail "claim file was not removed"
ok "claim is written 0600 and removed after setup"

# --- interrupted/corrupt update keeps the old binary -------------------------
old_digest=$(sha256_file "$BINDIR/mycelium")
cp "$release/release-manifests.json" "$WORK/good-manifest.json"
printf 'corrupt' >"$release/release-manifests.json"
if (install_release) >/dev/null 2>&1; then fail "corrupt update was accepted"; fi
[ "$(sha256_file "$BINDIR/mycelium")" = "$old_digest" ] || fail "failed update replaced the current binary"
cp "$WORK/good-manifest.json" "$release/release-manifests.json"
ok "failed update leaves the previous binary in place"

# --- wrong-architecture / non-executable artifact ---------------------------
badbase=$WORK/bad-release/canary/$TARGET
mkdir -p "$badbase"
printf '#!/bin/sh\nexit 1\n' >"$badbase/mycelium"
chmod 755 "$badbase/mycelium"
bad_digest=$(sha256_file "$badbase/mycelium")
cat >"$badbase/release-manifests.json" <<JSON
[{"version":"0.0.0-bad","channel":"canary","target":"$TARGET","protocol_version":1,"artifact_digest":"$bad_digest","artifact_size":$(wc -c <"$badbase/mycelium"),"signer":"$(printf 'a%.0s' {1..64})","signature":""}]
JSON
ssh-keygen -Y sign -f "$WORK/key" -n mycelium-release "$badbase/release-manifests.json" >/dev/null
old_digest=$(sha256_file "$BINDIR/mycelium")
BASE=file://$WORK/bad-release
if (install_release) >/dev/null 2>&1; then fail "non-executable artifact was installed"; fi
[ "$(sha256_file "$BINDIR/mycelium")" = "$old_digest" ] || fail "non-executable artifact replaced the current binary"
ok "rejects a signed artifact that cannot execute on this host"

# --no-enroll uses binary-only doctor and fails closed on its failure.
cat >"$BINDIR/mycelium" <<'BIN'
#!/bin/sh
if [ "${1:-}" = doctor ]; then exit 1; fi
exit 0
BIN
chmod 755 "$BINDIR/mycelium"
ENROLL=no
if run_setup >/dev/null 2>&1; then fail "--no-enroll ignored a binary-only doctor failure"; fi
ok "--no-enroll binary-only doctor failure fails closed"

# A truncated .previous must not destroy the working binary.
cp "$BINDIR/mycelium" "$WORK/good-current"
printf 'truncated' >"$BINDIR/mycelium.previous"
chmod 755 "$BINDIR/mycelium.previous"
if (rollback_binary) >/dev/null 2>&1; then fail "truncated previous binary was accepted"; fi
[ "$(sha256_file "$BINDIR/mycelium")" = "$(sha256_file "$WORK/good-current")" ] || fail "failed rollback changed the current binary"
ok "truncated previous binary is refused without changing the current binary"

# --- previous-binary rollback -------------------------------------------------
printf '#!/bin/sh\nexit 0\n' >"$BINDIR/mycelium.previous"
chmod 755 "$BINDIR/mycelium.previous"
ROLLBACK=1
DRY_RUN=0
rollback_binary >/dev/null
[ -x "$BINDIR/mycelium" ] || fail "rollback removed the current binary"
[ -f "$BINDIR/mycelium.failed" ] || fail "rollback did not retain the failed binary"
ok "rollback restores the previous executable and retains the failed one"

# --- rollback staging is all-or-nothing ------------------------------------
stage_dir=$WORK/stage
mkdir -p "$stage_dir"
printf 'current\n' >"$stage_dir/mycelium"
printf 'old-rollback\n' >"$stage_dir/mycelium.previous"
chmod 500 "$stage_dir"
if ( stage_previous_backup "$stage_dir/mycelium" "$stage_dir/mycelium.previous" ); then
    chmod 700 "$stage_dir"
    fail "unwritable/ENOSPC-like backup failure was not reported"
fi
chmod 700 "$stage_dir"
[ "$(cat "$stage_dir/mycelium")" = current ] || fail "failed backup changed current binary"
[ "$(cat "$stage_dir/mycelium.previous")" = old-rollback ] || fail "failed backup overwrote known-good rollback"
ok "failed/ENOSPC-like backup preserves current and prior rollback copy"

stage_previous_backup "$stage_dir/mycelium" "$stage_dir/mycelium.previous"
[ "$(cat "$stage_dir/mycelium.previous")" = current ] || fail "verified backup did not become rollback copy"
[ "$(cat "$stage_dir/mycelium")" = current ] || fail "backup changed current binary"
ok "verified backup atomically replaces the rollback copy"

# Source-level guard: no distro package manager or service fork was added.
! grep -Eq 'apt-get|dnf |pacman|zypper|apk add|brew install' "$ROOT/packaging/install.sh" \
    || fail "bootstrap gained a distro-specific adapter"
ok "bootstrap contains no distro-specific package/service fork"

printf 'all bootstrap tests passed\n'

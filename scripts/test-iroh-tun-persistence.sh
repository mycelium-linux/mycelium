#!/usr/bin/env bash
# Regression for the reboot persistence boundary in install_vpn.
set -Eeuo pipefail
ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-iroh-persist.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$1"; }
MYCELIUM_INSTALL_LIB=1
export MYCELIUM_INSTALL_LIB
# shellcheck disable=SC1091
source "$ROOT/install.sh"
mkdir -p "$WORK/bin"
cat >"$WORK/bin/mycelium" <<'STUB'
#!/bin/sh
printf '%s\n' "$*" >>"$IROH_CONFIG_LOG"
STUB
chmod 755 "$WORK/bin/mycelium"
export IROH_CONFIG_LOG=$WORK/config.log
LOCAL_BIN=$WORK/bin
STATUS_PATH=$WORK/iroh-tun-status.json
write_iroh_tun_config mycelium0 fd7a::1/128
got=$(cat "$IROH_CONFIG_LOG")
case "$got" in
    *"iroh-tun config"*"--tun mycelium0"*"--overlay fd7a::1/128"*"--external true"*"--enabled true"*"--write"*) ;;
    *) fail "persistent config command is missing required arguments: $got" ;;
esac
ok "install_vpn writes the external tunnel config with --write"

# The generated root wrapper must make the status readable by the user daemon
# after a reboot/restart, and must not inherit a restrictive umask.
grep -q 'umask 022' "$ROOT/install.sh" || fail "root wrapper has no deterministic umask"
grep -Fq "chmod 644 '\$STATUS_PATH'" "$ROOT/install.sh" || fail "root wrapper does not make status readable"
wrapper=$(awk '/iroh-tun-root.*<<EOF/{f=1} f{print} f&&/^EOF$/{exit}' "$ROOT/install.sh")
printf '%s' "$wrapper" | grep -Fq -- '--mycelium' || fail "root wrapper lacks route source"
printf '%s' "$wrapper" | grep -Fq 'myceliumd.sock' || fail "root wrapper lacks daemon wait"
printf '%s' "$wrapper" | grep -Fq 'services --json' || fail "root wrapper lacks catalog readiness wait"
printf '%s' "$wrapper" | grep -Fq 'tuntap add' || fail "root wrapper lacks Linux tun creation"
printf '%s' "$wrapper" | grep -Fq 'i -lt 600' || fail "root wrapper assignment deadline is too short"
ok "root wrapper waits for the daemon and passes the route source at boot"

printf 'all iroh-tun persistence tests passed\n'

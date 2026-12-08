#!/bin/sh
# Canonical Mycelium bootstrap.
#
#   curl -fsSL https://fungos.dev/install.sh | sh
#   curl -fsSL https://fungos.dev/install.sh | sh -s -- --join MYC1-…
#   curl -fsSL https://fungos.dev/install.sh | sh -s -- --no-enroll
#
# This script is deliberately small and POSIX-only. It detects the host,
# verifies a signed release manifest, installs the binary atomically, and hands
# enrollment/service work to the native `mycelium` command. It does not contain
# distro-specific package, service, FUSE, or component installers.
#
# The release endpoint must publish, for each channel/target:
#   mycelium
#   release-manifests.json
#   release-manifests.json.sig
# The manifest is SSH-signed with the pinned release signer; the binary digest
# must match the manifest entry for this exact target. Missing/unsigned/bad
# manifests fail closed. Existing unsigned layouts are not accepted.
set -eu

PREFIX=${MYCELIUM_PREFIX:-$HOME/.local}
BASE=${MYCELIUM_RELEASE_URL:-https://releases.fungos.dev/mycelium}
CHANNEL=${MYCELIUM_CHANNEL:-canary}
SSH_SIGNER=${MYCELIUM_RELEASE_SSH_SIGNER:-"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAID9wzQ7aEGWgxHnwuL90yrHHgMJDPScqR57hjmBFSQtw release@fpl.dev"}
TRUSTED_KEYS=${MYCELIUM_RELEASE_KEYS:-}
DRY_RUN=0
CLAIM=""
MODE=join
ENROLL=yes
ROLLBACK=0
OS=
ARCH=
LIBC=
SERVICE_MANAGER=
TARGET=
BINDIR=

die() { printf 'install: %s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }

usage() {
    cat <<'USAGE'
usage: install.sh [--join CLAIM | --no-enroll | --new-principal | --rollback] [--dry-run]

  --join CLAIM     Redeem an invitation minted on a device you already trust.
  --no-enroll      Install/update the binary only; do not enroll.
  --new-principal  Refused until this node can mint its own authority CA.
  --rollback       Restore the immediately previous installed binary.
  --dry-run        Print detected host, target and verification plan; change nothing.
  -h, --help       Show this text.

This bootstrap verifies a signed release manifest before running anything. It
does not install distro packages or choose FUSE/service backends; the native
`mycelium setup` and `mycelium doctor` paths own those decisions.
USAGE
}

while [ $# -gt 0 ]; do
    case "$1" in
        --join) [ $# -ge 2 ] || die "--join needs a claim"; CLAIM=$2; shift 2 ;;
        --no-enroll) ENROLL=no; shift ;;
        --new-principal) MODE=new; shift ;;
        --rollback) ROLLBACK=1; shift ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown argument: $1" ;;
    esac
done

detect_os() {
    OS=${MYCELIUM_TEST_OS:-$(uname -s)}
    case "$OS" in
        Darwin|Linux) ;;
        *) die "unsupported operating system: $OS (BSD is deferred; no BSD adapter exists)" ;;
    esac
}

detect_arch() {
    ARCH=${MYCELIUM_TEST_ARCH:-$(uname -m)}
    case "$ARCH" in
        arm64|aarch64) ARCH=aarch64 ;;
        x86_64|amd64) ARCH=x86_64 ;;
        armv7l|armv7) ARCH=armv7 ;;
        *) die "unsupported architecture: $ARCH" ;;
    esac
}

detect_libc() {
    LIBC=${MYCELIUM_TEST_LIBC:-}
    [ -n "$LIBC" ] || {
        if [ "$OS" = Darwin ]; then
            LIBC=libSystem
        elif command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
            LIBC=musl
        elif ls /lib/ld-musl-*.so.1 >/dev/null 2>&1; then
            LIBC=musl
        else
            LIBC=gnu
        fi
    }
    case "$LIBC" in
        musl|gnu|libSystem) ;;
        *) die "unsupported libc: $LIBC" ;;
    esac
}

detect_service_manager() {
    SERVICE_MANAGER=${MYCELIUM_TEST_SERVICE_MANAGER:-}
    [ -n "$SERVICE_MANAGER" ] && return 0
    if [ "$OS" = Darwin ]; then
        SERVICE_MANAGER=launchd
    elif command -v systemctl >/dev/null 2>&1; then
        SERVICE_MANAGER=systemd
    elif command -v rc-service >/dev/null 2>&1 || command -v rc-update >/dev/null 2>&1; then
        SERVICE_MANAGER=openrc
    elif command -v s6-rc >/dev/null 2>&1; then
        SERVICE_MANAGER=s6
    elif command -v sv >/dev/null 2>&1; then
        SERVICE_MANAGER=runit
    else
        SERVICE_MANAGER=none
    fi
}

select_target() {
    case "$OS/$ARCH/$LIBC" in
        Darwin/aarch64/*) TARGET=aarch64-apple-darwin ;;
        Darwin/x86_64/*) TARGET=x86_64-apple-darwin ;;
        Linux/x86_64/musl) TARGET=x86_64-unknown-linux-musl ;;
        Linux/x86_64/gnu) TARGET=x86_64-unknown-linux-gnu ;;
        Linux/aarch64/musl) TARGET=aarch64-unknown-linux-musl ;;
        Linux/aarch64/gnu) TARGET=aarch64-unknown-linux-gnu ;;
        Linux/armv7/gnu) TARGET=armv7-unknown-linux-gnueabihf ;;
        *) die "unsupported target: $OS/$ARCH/$LIBC" ;;
    esac
}

fetch() {
    url=$1
    dest=$2
    case "$url" in
        file://*) cp "${url#file://}" "$dest" ;;
        *)
            if command -v curl >/dev/null 2>&1; then
                curl -fsSL "$url" -o "$dest"
            elif command -v wget >/dev/null 2>&1; then
                wget -qO "$dest" "$url"
            else
                die "need curl or wget"
            fi
            ;;
    esac
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# Canonical side-effect-free probe. New binaries implement --version; the
# older _self-check remains a compatibility fallback for already-verified
# artifacts.
probe_binary() {
    "$1" --version >/dev/null 2>&1 && return 0
    "$1" _self-check >/dev/null 2>&1
}

# Verify the pinned SSH signature over the manifest, then the exact target entry
# and the binary digest. The manifest never supplies commands or service names.
verify_release() {
    manifest=$1
    signature=$2
    binary=$3
    [ -s "$manifest" ] || die "missing release manifest"
    [ -s "$signature" ] || die "missing release manifest signature"
    command -v ssh-keygen >/dev/null 2>&1 || die "ssh-keygen is required to verify the release"
    allowed=$(mktemp "${TMPDIR:-/tmp}/mycelium-allowed.XXXXXX")
    printf 'release@fpl.dev %s\n' "$SSH_SIGNER" >"$allowed"
    ssh-keygen -Y verify -f "$allowed" -I release@fpl.dev \
        -n mycelium-release -s "$signature" <"$manifest" >/dev/null 2>&1 \
        || die "release manifest signature is not valid for the pinned signer"
    flat=$(tr '\n' ' ' <"$manifest" | sed 's/":/": /g')
    entry=$(printf '%s' "$flat" | grep -o '{[^{}]*}' | grep -F "\"target\": \"$TARGET\"" | head -1)
    [ -n "$entry" ] || die "release manifest has no entry for $TARGET"
    digest=$(printf '%s' "$entry" | sed -n 's/.*"artifact_digest": *"\([^"]*\)".*/\1/p')
    signer=$(printf '%s' "$entry" | sed -n 's/.*"signer": *"\([^"]*\)".*/\1/p')
    entry_channel=$(printf '%s' "$entry" | sed -n 's/.*"channel": *"\([^"]*\)".*/\1/p')
    [ -n "$digest" ] || die "release manifest entry for $TARGET has no artifact digest"
    [ "$entry_channel" = "$CHANNEL" ] \
        || die "release manifest entry is for channel '$entry_channel', not '$CHANNEL'"
    actual=$(sha256_file "$binary")
    [ "$actual" = "$digest" ] || die "binary digest mismatch (expected $digest, got $actual)"
    if [ -n "$TRUSTED_KEYS" ]; then
        trusted=0
        for key in $TRUSTED_KEYS; do
            [ "$key" = "$signer" ] && trusted=1
        done
        [ "$trusted" = 1 ] || die "release signer $signer is not among MYCELIUM_RELEASE_KEYS"
    fi
    rm -f "$allowed"
    VERIFIED_DIGEST=$digest
    VERIFIED_SIGNER=$signer
}

# Stage the currently installed binary as the rollback copy. The previous
# known-good copy is never overwritten until the new copy is complete, has the
# same full digest, and has been synced; all work is on the same filesystem.
stage_previous_backup() {
    dest=$1
    previous=$2
    temporary="${previous}.tmp.$$"
    rm -f "$temporary"
    if ! cp -p "$dest" "$temporary"; then
        rm -f "$temporary"
        return 1
    fi
    sync
    if [ "$(sha256_file "$temporary")" != "$(sha256_file "$dest")" ]; then
        rm -f "$temporary"
        return 1
    fi
    if ! mv -f "$temporary" "$previous"; then
        rm -f "$temporary"
        return 1
    fi
    sync
    return 0
}

install_release() {
    BINDIR=$PREFIX/bin
    if [ "$DRY_RUN" = 1 ]; then
        say "install: would verify signed $TARGET release on $CHANNEL and install $BINDIR/mycelium"
        return 0
    fi
    base=${BASE%/}/$CHANNEL/$TARGET
    tmpdir=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-bootstrap.XXXXXX")
    trap 'rm -rf "$tmpdir" "${BINDIR:-}/.mycelium.$$" "${BINDIR:-}/mycelium.previous.tmp.$$"' EXIT INT TERM
    manifest=$tmpdir/release-manifests.json
    signature=$tmpdir/release-manifests.json.sig
    binary=$tmpdir/mycelium
    say "install: fetching signed manifest for $TARGET"
    fetch "$base/release-manifests.json" "$manifest" || die "cannot fetch release manifest"
    fetch "$base/release-manifests.json.sig" "$signature" || die "cannot fetch release manifest signature"
    fetch "$base/mycelium" "$binary" || die "cannot fetch release binary"
    verify_release "$manifest" "$signature" "$binary"
    # A digest proves bytes, not that those bytes run on this host. Refuse a
    # wrong-architecture/corrupt executable before replacing the current one.
    probe_binary "$binary" \
        || die "release binary failed to execute (wrong architecture or corrupt artifact)"
    say "install: verified signer ${VERIFIED_SIGNER%...} digest ${VERIFIED_DIGEST%...}"
    mkdir -p "$BINDIR"
    dest=$BINDIR/mycelium
    if [ -f "$dest" ] && [ "$(sha256_file "$dest")" = "$VERIFIED_DIGEST" ]; then
        say "install: $dest is already current"
    else
        # Keep the old binary until the verified candidate is fully staged.
        # A failed/ENOSPC backup leaves both the current binary and the prior
        # rollback copy untouched.
        if [ -f "$dest" ]; then
            stage_previous_backup "$dest" "$dest.previous" \
                || die "cannot stage rollback copy; current binary and prior rollback copy unchanged"
        fi
        cp "$binary" "$BINDIR/.mycelium.$$"
        chmod 755 "$BINDIR/.mycelium.$$"
        mv -f "$BINDIR/.mycelium.$$" "$dest"
        say "install: installed $dest"
    fi
    rm -rf "$tmpdir"
    trap - EXIT INT TERM
}

rollback_binary() {
    BINDIR=$PREFIX/bin
    dest=$BINDIR/mycelium
    previous=$BINDIR/mycelium.previous
    [ -x "$previous" ] || die "no previous binary to roll back to"
    # Validate the candidate before touching the current binary; a truncated
    # .previous must not destroy a working install.
    probe_binary "$previous" \
        || die "previous binary is not executable; current binary was not changed"
    if [ "$DRY_RUN" = 1 ]; then
        say "install: would restore $previous over $dest"
        return 0
    fi
    if [ -x "$dest" ]; then cp -p "$dest" "$BINDIR/mycelium.failed"; fi
    mv -f "$previous" "$dest"
    say "install: restored previous binary"
}

run_setup() {
    if [ "$DRY_RUN" = 1 ]; then return 0; fi
    MYC=$PREFIX/bin/mycelium
    [ -x "$MYC" ] || die "mycelium was not installed at $MYC"
    if [ "$ENROLL" = no ]; then
        say "install: skipping enrollment (--no-enroll)"
        # A binary-only fixture has no daemon/frontdoor/identity yet. Doctor is
        # still run, but its service failures are reported without turning a
        # successful binary install into a failed install. Enrolled installs
        # remain fail-closed below.
        if ! "$MYC" doctor --binary-only; then
            say "install: binary-only readiness check failed"
            return 1
        fi
        return 0
    elif [ -n "$CLAIM" ]; then
        claim_file=${MYCELIUM_HOME:-$HOME/.mycelium}/claim.txt
        mkdir -p "$(dirname "$claim_file")"
        umask 077
        printf '%s\n' "$CLAIM" >"$claim_file"
        chmod 600 "$claim_file"
        say "install: redeeming invitation"
        "$MYC" setup --claim-file "$claim_file" || die "enrollment failed"
        rm -f "$claim_file"
    else
        say ""
        say "This node is installed but not enrolled."
        say "On a trusted device, mint an invitation, then rerun with --join CLAIM:"
        say "    mycelium pair --kind peer --site <site> --iroh --public-relays"
        say ""
    fi
    say "install: checking the node"
    if ! "$MYC" doctor; then
        say "install: node readiness check failed"
        return 1
    fi
    say "install: systems nominal"
}

main() {
    detect_os
    detect_arch
    detect_libc
    detect_service_manager
    select_target
    say "install: host $OS/$ARCH libc=$LIBC service=$SERVICE_MANAGER target=$TARGET"
    if [ "$MODE" = new ]; then
        die '--new-principal is not available yet: this node cannot mint its own authority CA. Join with --join.'
    fi
    if [ "$ROLLBACK" = 1 ]; then
        rollback_binary
        return 0
    fi
    install_release
    run_setup
}

if [ "${MYCELIUM_BOOTSTRAP_LIB:-0}" != 1 ]; then
    main
fi

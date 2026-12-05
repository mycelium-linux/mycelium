#!/bin/sh
# Tests for the bounded fungOS test-only enrollment envelope and adapter.
# No root, no mount, no QEMU and no live Mycelium authority are required.
set -eu

base=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

fail() {
    echo "FAIL: $*" >&2
    exit 1
}
assert_file() {
    [ -e "$1" ] || fail "missing $1"
}
assert_absent() {
    [ ! -e "$1" ] || fail "unexpected $1"
}
assert_eq() {
    [ "$1" = "$2" ] || fail "expected '$2', got '$1'"
}

ca=$tmp/ca.pem
wrong_ca=$tmp/wrong-ca.pem
printf '%s\n' '-----BEGIN CERTIFICATE-----' 'test-ca' '-----END CERTIFICATE-----' > "$ca"
printf '%s\n' '-----BEGIN CERTIFICATE-----' 'other-ca' '-----END CERTIFICATE-----' > "$wrong_ca"
instance=11111111-2222-3333-4444-555555555555
authority=http://192.0.2.1:8788
peer_name=muse-install-test-01
site=beachhead

make_claim() {
    name=$1
    kind=$2
    endpoint=$3
    payload=$(printf '{"endpoint":"%s","secret":"AAAA","name":"%s","kind":"%s"}' "$endpoint" "$name" "$kind")
    hex=$(printf '%s' "$payload" | od -An -tx1 | tr -d ' \n')
    printf 'MYC1-%s\n' "$hex"
}

claim=$tmp/claim
make_claim "$peer_name" peer "$authority" > "$claim"
assert_file "$claim"

# --- builder: valid envelope ------------------------------------------------
img=$tmp/enroll.img
"$base/scripts/build-enrollment-envelope.sh" \
    --claim "$claim" \
    --output "$img" \
    --instance-id "$instance" \
    --authority "$authority" \
    --ca "$ca" \
    --peer-name "$peer_name" \
    --site "$site" \
    --expires-at $(( $(date +%s) + 900 )) >/dev/null

metadata=$(debugfs -R 'cat /enrollment.env' "$img" 2>/dev/null)
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="SCHEMA"{print $2}')" "2"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="MODE"{print $2}')" "test-only"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="INSTANCE_ID"{print $2}')" "$instance"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="PEER_NAME"{print $2}')" "$peer_name"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="SITE"{print $2}')" "$site"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="AUTHORITY"{print $2}')" "$authority"
assert_eq "$(printf '%s\n' "$metadata" | awk -F= '$1=="CA_SHA256"{print $2}')" "$(sha256sum "$ca" | awk '{print $1}')"
staged_claim_sha=$(debugfs -R 'cat /claim' "$img" 2>/dev/null | sha256sum | awk '{print $1}')
assert_eq "$staged_claim_sha" "$(sha256sum "$claim" | awk '{print $1}')"
assert_eq "$(debugfs -R 'cat /first-contact.env' "$img" 2>/dev/null)" "PROFILE=fungos-qemu"

# --- builder: negative cases ------------------------------------------------
if "$base/scripts/build-enrollment-envelope.sh" \
    --claim "$claim" --output "$tmp/wrong-authority.img" \
    --instance-id "$instance" --authority http://192.0.2.2:8788 \
    --ca "$ca" --peer-name "$peer_name" --site "$site" >/dev/null 2>&1
then
    fail "builder accepted a claim for another authority"
fi

access_claim=$tmp/access-claim
make_claim "$peer_name" access "$authority" > "$access_claim"
if "$base/scripts/build-enrollment-envelope.sh" \
    --claim "$access_claim" --output "$tmp/access.img" \
    --instance-id "$instance" --authority "$authority" \
    --ca "$ca" --peer-name "$peer_name" --site "$site" >/dev/null 2>&1
then
    fail "builder accepted an access claim as a peer claim"
fi

if "$base/scripts/build-enrollment-envelope.sh" \
    --claim "$claim" --output "$tmp/expired.img" \
    --instance-id "$instance" --authority "$authority" \
    --ca "$ca" --peer-name "$peer_name" --site "$site" --expires-at 1 >/dev/null 2>&1
then
    fail "builder accepted an expired envelope"
fi

# --- shared library checks -------------------------------------------------
. "$base/rootfs-overlay/usr/libexec/fungos-enroll-lib"
export FUNGOS_ENROLL_LIB="$base/rootfs-overlay/usr/libexec/fungos-enroll-lib"
assert_eq "$(fungos_sha256 "$ca" | awk '{print $1}')" "$(sha256sum "$ca" | awk '{print $1}')"
if ! fungos_ca_pin_matches "$ca" "$(sha256sum "$ca" | awk '{print $1}')"; then
    fail "CA pin did not match itself"
fi
if fungos_ca_pin_matches "$wrong_ca" "$(sha256sum "$ca" | awk '{print $1}')"; then
    fail "CA pin accepted a different certificate"
fi
if fungos_valid_claim_file "$access_claim"; then
    : # The access claim is still a bounded MYC1 token; peer-kind is the gate.
fi
printf 'not-a-claim\n' > "$tmp/not-claim"
if fungos_valid_claim_file "$tmp/not-claim"; then
    fail "claim validator accepted a non-MYC1 file"
fi
printf '%s\n' "$instance" > "$tmp/instance"
FUNGOS_INSTANCE_ID_FILE=$tmp/instance
export FUNGOS_INSTANCE_ID_FILE
assert_eq "$(fungos_instance_id)" "$instance"
if fungos_valid_instance_id "00000000-0000-0000-0000-000000000000"; then
    fail "instance validator accepted the null UUID"
fi

# --- adapter success and pin/idempotence -----------------------------------
staging=$tmp/staging
home=$tmp/home
state=$tmp/state
unit=$tmp/mycelium.service
wants=$tmp/mycelium.service.wants
mkdir -p "$staging"
cp "$claim" "$staging/claim"
cp "$tmp/enroll.img" "$tmp/enroll-copy.img"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"

fake_mycelium=$tmp/fake-mycelium
cat > "$fake_mycelium" <<'EOF'
#!/bin/sh
set -eu
home=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --path) home=$2; shift 2 ;;
        --claim-file) shift 2 ;;
        *) shift ;;
    esac
done
[ -n "$home" ] || exit 1
mkdir -p "$home/pki"
cp "$FAKE_CA" "$home/pki/ca.pem"
printf 'node\n' > "$home/pki/node.pem"
printf 'key\n' > "$home/pki/node-key.pem"
chmod 600 "$home/pki/node-key.pem"
printf 'MYCELIUM_HOME=%s\n' "$home" > "$home/node.env"
EOF
chmod 0755 "$fake_mycelium"

fake_systemctl=$tmp/fake-systemctl
cat > "$fake_systemctl" <<'EOF'
#!/bin/sh
exit 0
EOF
chmod 0755 "$fake_systemctl"

export FAKE_CA=$ca
export MYCELIUM_BIN=$fake_mycelium
export FUNGOS_ENROLLMENT_STAGING=$staging
export FUNGOS_MYCELIUM_HOME=$home
export FUNGOS_ENROLLMENT_STATE=$state
export FUNGOS_SERVICE_UNIT=$unit
export FUNGOS_SERVICE_WANTS=$wants
export FUNGOS_SYSTEMCTL=$fake_systemctl
export FUNGOS_REQUIRE_SERVICE=1

"$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null
assert_file "$state/receipt.env"
assert_file "$state/receipt.json"
assert_file "$home/pki/node.pem"
assert_absent "$staging/claim"
assert_eq "$(fungos_kv "$state/receipt.env" CA_SHA256)" "$(sha256sum "$ca" | awk '{print $1}')"
assert_eq "$(fungos_kv "$state/receipt.env" INSTANCE_ID)" "$instance"

# The same envelope on the same instance is idempotent.
mkdir -p "$staging"
cp "$claim" "$staging/claim"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"
"$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null
assert_absent "$staging/claim"

# --- adapter: CA pin mismatch removes the partial test identity -------------
rm -rf "$home" "$state"
mkdir -p "$staging"
cp "$claim" "$staging/claim"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"
export FAKE_CA=$wrong_ca
if "$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null 2>&1; then
    fail "adapter accepted an unpinned CA"
fi
assert_absent "$home"
assert_absent "$state"
unset FAKE_CA

# --- adapter: instance mismatch is rejected before setup -------------------
rm -rf "$home" "$state"
mkdir -p "$staging"
cp "$claim" "$staging/claim"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"
printf '%s\n' 99999999-8888-7777-6666-555555555555 > "$tmp/instance-other"
export FUNGOS_INSTANCE_ID_FILE=$tmp/instance-other
if "$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null 2>&1; then
    fail "adapter accepted an envelope for another instance"
fi
assert_absent "$home"
export FUNGOS_INSTANCE_ID_FILE=$tmp/instance

# --- cleanup/revocation -----------------------------------------------------
"$base/rootfs-overlay/usr/libexec/fungos-enrollment-cleanup" --status >/dev/null 2>&1 || true
# Re-enroll for the cleanup path.
rm -rf "$home" "$state"
mkdir -p "$staging"
cp "$claim" "$staging/claim"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"
export FAKE_CA=$ca
"$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null
unset FAKE_CA

"$base/rootfs-overlay/usr/libexec/fungos-enrollment-cleanup" --revoke "test complete" >/dev/null
assert_absent "$home"
assert_absent "$state"
assert_file "$tmp/enrollment-revoked.env"
assert_eq "$(fungos_kv "$tmp/enrollment-revoked.env" INSTANCE_ID)" "$instance"
assert_eq "$(fungos_kv "$tmp/enrollment-revoked.env" REASON)" "test complete"

# A marker for another instance must not remove an identity.
rm -rf "$home" "$state"
mkdir -p "$home/pki" "$state"
printf 'node\n' > "$home/pki/node.pem"
printf 'SCHEMA=2\nMODE=test-only\nINSTANCE_ID=99999999-8888-7777-6666-555555555555\n' > "$state/test-mode"
if "$base/rootfs-overlay/usr/libexec/fungos-enrollment-cleanup" --revoke "wrong instance" >/dev/null 2>&1; then
    fail "cleanup removed an identity for another instance"
fi
assert_file "$home/pki/node.pem"

# An existing identity without a matching receipt is never replaced, even if a
# stale marker for the same instance exists.
rm -rf "$home" "$state"
mkdir -p "$home/pki" "$state" "$staging"
printf 'node\n' > "$home/pki/node.pem"
printf 'SCHEMA=2\nMODE=test-only\nINSTANCE_ID=%s\n' "$instance" > "$state/test-mode"
cp "$claim" "$staging/claim"
debugfs -R 'cat /enrollment.env' "$tmp/enroll-copy.img" 2>/dev/null > "$staging/enrollment.env"
printf 'PROFILE=fungos-qemu\n' > "$staging/first-contact.env"
if "$base/rootfs-overlay/usr/libexec/fungos-enroll-test" "$staging/first-contact.env" >/dev/null 2>&1; then
    fail "adapter replaced an existing identity"
fi
assert_file "$home/pki/node.pem"

echo "fungOS test-only enrollment envelope tests passed"

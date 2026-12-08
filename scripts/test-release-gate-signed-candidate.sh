#!/usr/bin/env bash
# Wiring test for the signed-candidate half of the QEMU release gate.
#
# This never boots a guest. It builds a small local release fixture, signs its
# release-manifests.json with a throwaway SSH key, and proves the gate accepts
# the signed candidate, rejects a tampered manifest, and rejects a candidate
# with no signed manifest at all.
set -Eeuo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-gate-test.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok - %s\n' "$1"; }
stage_assert() {
    python3 - "$1" "$2" "$3" <<'PY'
import json, sys
summary, stage, want = sys.argv[1:]
data = json.load(open(summary))
for item in data["stages"]:
    if item["stage"] == stage:
        if item["status"] != want:
            raise SystemExit(f"{stage}: got {item['status']}, want {want}: {item['detail']}")
        break
else:
    raise SystemExit(f"{stage}: missing from {summary}")
PY
}

version=0.0.0-gate-test
target=x86_64-unknown-linux-musl
release="$WORK/release"
archive_dir="$WORK/archive"
mkdir -p "$release" "$archive_dir"
components=(mycelium myceliumd mycelium-frontdoor mycelium-ingress mycelium-dns-resolver geoded iroh-tun)
for b in "${components[@]}"; do
    printf '#!/bin/sh\necho %s-test\n' "$b" >"$archive_dir/$b"
    chmod +x "$archive_dir/$b"
done
printf 'version=%s\n' "$version" >"$archive_dir/BUILD-INFO"
archive="mycelium-v$version-$target.tar.gz"
tar -C "$archive_dir" -czf "$release/$archive" .
archive_sha=$(sha256sum "$release/$archive" | awk '{print $1}')
bin_sha=$(sha256sum "$archive_dir/mycelium" | awk '{print $1}')

python3 - "$release/release-manifests.json" "$archive_dir/mycelium" "$version" "$target" "$bin_sha" <<'PY'
import json, os, sys
path, binary, version, target, bin_sha = sys.argv[1:]
data = [{
    "version": version,
    "channel": "stable",
    "target": target,
    "protocol_version": 1,
    "artifact_digest": bin_sha,
    "artifact_size": os.path.getsize(binary),
    "signer": "a" * 64,
    "signature": "",
}]
json.dump(data, open(path, "w"))
PY
ssh-keygen -q -t ed25519 -N '' -C release@fpl.dev -f "$WORK/manifest-key"
ssh-keygen -Y sign -f "$WORK/manifest-key" -n mycelium-release "$release/release-manifests.json" >/dev/null 2>&1
printf 'release@fpl.dev %s\n' "$(cat "$WORK/manifest-key.pub")" >"$release/allowed_signers"

gate() {
    local out=$1 manifest=$2 sig=$3
    "$ROOT/scripts/release-qemu-acceptance.sh" --smoke --no-require-vfs \
        --candidate "$release/$archive" --candidate-sha256 "$archive_sha" \
        --candidate-manifest "$manifest" --candidate-manifest-sig "$sig" \
        --allowed-signers "$release/allowed_signers" --out "$out"
}

gate "$WORK/out-pass" "$release/release-manifests.json" "$release/release-manifests.json.sig" >/dev/null
stage_assert "$WORK/out-pass/summary.json" candidate.signature pass
ok "accepts a signed candidate manifest and matching binary digest"

cp "$release/release-manifests.json" "$WORK/tampered.json"
python3 - "$WORK/tampered.json" <<'PY'
import json, sys
path = sys.argv[1]
data = json.load(open(path))
data[0]["version"] = "0.0.0-tampered"
json.dump(data, open(path, "w"))
PY
cp "$release/release-manifests.json.sig" "$WORK/tampered.json.sig"
if gate "$WORK/out-tampered" "$WORK/tampered.json" "$WORK/tampered.json.sig" >/dev/null 2>&1; then
    fail "a tampered signed manifest was accepted"
fi
stage_assert "$WORK/out-tampered/summary.json" candidate.signature fail
ok "rejects a manifest changed after signing"

mkdir -p "$WORK/unsigned"
cp "$release/$archive" "$WORK/unsigned/$archive"
if gate "$WORK/out-unsigned" "$WORK/unsigned/release-manifests.json" "$WORK/unsigned/release-manifests.json.sig" >/dev/null 2>&1; then
    fail "an unsigned candidate was accepted"
fi
stage_assert "$WORK/out-unsigned/summary.json" candidate.signature fail
ok "rejects a candidate with no signed manifest"

printf 'all signed-candidate release gate tests passed\n'

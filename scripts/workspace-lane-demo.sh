#!/usr/bin/env bash
# Local dogfood for the signed stable/canary lane client.
#
# This uses a generated test key and a local archive. It is a fixture, not a
# published release and not a macOS notarization claim.
set -Eeuo pipefail

ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycelium-workspace-lane.XXXXXX")
trap 'rm -rf "$WORK"' EXIT

say() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

target=$(case "$(uname -s)/$(uname -m)" in
    Darwin/arm64) printf 'aarch64-apple-darwin' ;;
    Darwin/x86_64) printf 'x86_64-apple-darwin' ;;
    Linux/x86_64) printf 'x86_64-unknown-linux-gnu' ;;
    Linux/aarch64|Linux/arm64) printf 'aarch64-unknown-linux-gnu' ;;
    *) die "no demo target for $(uname -s)/$(uname -m)" ;;
esac)

say "building the lane client"
cargo build --release --locked -p mycelium-workspace-lane
lane="$ROOT/target/release/mycelium-workspace"
[ -x "$lane" ] || die "build produced no $lane"

base="$WORK/release"
stage="$WORK/stage"
mkdir -p "$base" "$stage"
cp "$lane" "$stage/mycelium"
chmod 755 "$stage/mycelium"
archive="mycelium-v0.0.1-demo-$target.tar.gz"
tar -C "$stage" -czf "$base/$archive" mycelium
archive_sha=$(shasum -a 256 "$base/$archive" | awk '{print $1}')

head -c 32 /dev/urandom >"$WORK/release-key"
mycelium_bin=${MYCELIUM_BIN:-$(command -v mycelium || true)}
[ -n "$mycelium_bin" ] || die "the existing mycelium CLI is needed to sign the fixture"
"$mycelium_bin" releases manifest \
    --binary "$stage/mycelium" --version 0.0.1 --channel canary \
    --target "$target" --signing-key "$WORK/release-key" >"$WORK/manifest.json"
signer=$(python3 - "$WORK/manifest.json" <<'PY'
import json, sys
print(json.load(open(sys.argv[1]))["signer"])
PY
)
python3 - "$WORK/manifest.json" >"$base/release-manifests.json" <<'PY'
import json, sys
print(json.dumps([json.load(open(sys.argv[1]))], indent=2))
PY
cat >"$base/release-metadata.json" <<JSON
{"version":"0.0.1","channel":"canary","targets":[{"target":"$target","archive":"$archive","sha256":"$archive_sha"}]}
JSON
printf '%s  %s\n' "$archive_sha" "$archive" >"$base/SHA256SUMS"

lane_root="$WORK/lanes"
say "initializing isolated canary lane"
"$lane" --root "$lane_root" init --channel canary --base "file://$base" --key "$signer"
"$lane" --root "$lane_root" status
say "check, signed stage, atomic canary apply"
"$lane" --root "$lane_root" update --channel canary --write
say "explicit canary test receipt"
"$lane" --root "$lane_root" test --channel canary
say "launch through the lane (isolated home/cache/profile)"
"$lane" --root "$lane_root" launch --channel canary -- _self-check
say "stable lane remains uninitialized and untouched"
"$lane" --root "$lane_root" status --channel stable
say "deliberate rollback is unavailable until a previous generation exists"
if "$lane" --root "$lane_root" rollback --channel canary --write; then
    die "rollback unexpectedly succeeded without a previous generation"
else
    printf '    rollback correctly refused: no previous generation\n'
fi
say "fixture passed: $WORK"

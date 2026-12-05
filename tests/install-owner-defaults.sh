#!/usr/bin/env bash
# Owner-default posture: capability availability is opt-OUT.
# Extracts resolve_owner_defaults() from install.sh so the decision matrix can be
# tested without running an installer (which downloads a release and needs root).
set -euo pipefail
hdr=$(grep -n '^resolve_owner_defaults() {' install.sh | cut -d: -f1)
end=$(awk 'NR>'"$hdr"' && /^}$/ {print NR; exit}' install.sh)
eval "$(sed -n "${hdr},${end}p" install.sh)"
note() { :; }
fail=0
check() { # name expected_actual...
  local name=$1 want=$2 got=$3
  if [ "$want" = "$got" ]; then echo "ok   $name = $got"; else echo "FAIL $name want=$want got=$got"; fail=1; fi
}

# 1. owner default: nothing configured -> every ordinary resource is on
VPN=ask VFS=ask SOIL=ask BOB=ask OPERATOR=ask ENROLL=ask GEODE=ask
resolve_owner_defaults
check "vpn" yes "$VPN"; check "vfs" yes "$VFS"; check "soil" yes "$SOIL"
check "bob" yes "$BOB"; check "operator" yes "$OPERATOR"; check "enroll" yes "$ENROLL"

# 2. explicit opt-out survives (never re-enabled by defaults)
VPN=no VFS=ask SOIL=no BOB=ask OPERATOR=ask ENROLL=ask
resolve_owner_defaults
check "vpn_optout" no "$VPN"; check "soil_optout" no "$SOIL"; check "vfs_default" yes "$VFS"

# 3. sensitive broker is NOT enrolled implicitly: geode keeps its own consent
GEODE=no; resolve_owner_defaults; check "geode_consent" no "$GEODE"

# 4. all-opt-out stays all-off (an explicit opt-out machine is honoured)
VPN=no VFS=no SOIL=no BOB=no OPERATOR=no ENROLL=no
resolve_owner_defaults
for v in VPN VFS SOIL BOB OPERATOR ENROLL; do eval "got=\$$v"; check "${v}_allout" no "$got"; done

exit $fail

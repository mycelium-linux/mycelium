#!/bin/sh
# Read-only readiness check for the optional JupyterLab managed install.
set -eu
RECIPE_DIR=${MYCELIUM_MANAGED_DIR:-$(CDPATH= cd -- "$(dirname "$0")" && pwd)}
. "$RECIPE_DIR/common.sh"
validate_principal
validate_name
ensure_python
resolve_bind
if [ "$DISABLE_LEASE" != "1" ]; then
  command -v mycelium >/dev/null 2>&1 || fail "mycelium is required for the service lease"
  LEASE=$(lease_bin)
  [ -n "$LEASE" ] || fail "mycelium-lease is required for the service lease"
fi
if ! running "$JUPYTER_PID"; then
  port_free || fail "port $PORT is already in use on $BIND_ADDR"
fi
grep -q -- '--hash=sha256:' "$RECIPE_DIR/requirements.lock" || fail "requirements.lock has no wheel hashes; refusing unhashed install"
[ -n "$SOIL_REPL" ] && [ ! -x "$SOIL_REPL" ] && log "warning: native Soil REPL is not executable at $SOIL_REPL; soil kernel will be installed but not runnable"
log "ready: principal=$PRINCIPAL name=$NAME port=$PORT bind=$BIND_ADDR"
log "runtime lock: $RECIPE_DIR/requirements.lock"

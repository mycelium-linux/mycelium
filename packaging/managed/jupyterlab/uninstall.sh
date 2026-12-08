#!/bin/sh
# Stop the service and remove runtime. Notebook data is preserved unless purged.
set -eu
RECIPE_DIR=${MYCELIUM_MANAGED_DIR:-$(CDPATH= cd -- "$(dirname "$0")" && pwd)}
. "$RECIPE_DIR/common.sh"
[ -x "$STATE/bin/jupyterlabctl" ] && "$STATE/bin/jupyterlabctl" stop || true
if [ "${JUPYTERLAB_PURGE_DATA:-0}" = "1" ]; then
  rm -rf "$STATE"
  log "uninstalled and purged all JupyterLab state"
  exit 0
fi
rm -rf "$RUNTIME" "$VENV" "$VENV.next" "$VENV.previous" "$CONFIG" "$TOKEN_FILE" "$LEASE_MANIFEST" "$VENV_PY_FILE" "$JUPYTER_PID" "$LEASE_PID" "$LOGS"
find "$STATE" -mindepth 1 -maxdepth 1 ! -name principals ! -name receipt.json ! -name versions -exec rm -rf {} +
log "uninstalled; notebook data preserved at $NOTEBOOK_ROOT"

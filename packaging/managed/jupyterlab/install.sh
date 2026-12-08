#!/bin/sh
# Install one optional JupyterLab principal service. Idempotent; never prints the token.
set -eu
RECIPE_DIR=${MYCELIUM_MANAGED_DIR:-$(CDPATH= cd -- "$(dirname "$0")" && pwd)}
. "$RECIPE_DIR/common.sh"
validate_principal
validate_name
ensure_python
resolve_bind

mkdir -p "$STATE" "$DATA_ROOT" "$NOTEBOOK_ROOT" "$RUNTIME" "$LOGS" "$STATE/bin" "$RUNTIME/kernels/soil"
chmod 700 "$STATE" "$STATE/principals" "$DATA_ROOT" "$NOTEBOOK_ROOT"
umask 077

if [ "${JUPYTERLAB_SKIP_PIP:-0}" = "1" ]; then
  "$PYTHON_BIN" -c 'import jupyterlab, jupyter_server, ipykernel' \
    || fail "test python does not have the Jupyter runtime"
  printf '%s\n' "$PYTHON_BIN" >"$VENV_PY_FILE"
else
  [ -x "$VENV/bin/python" ] || "$PYTHON_BIN" -m venv "$VENV"
  # shellcheck disable=SC2086
  "$VENV/bin/python" -m pip install --disable-pip-version-check --require-hashes ${JUPYTERLAB_PIP_ARGS:-} -r "$RECIPE_DIR/requirements.lock"
  printf '%s\n' "$VENV/bin/python" >"$VENV_PY_FILE"
fi
chmod 600 "$VENV_PY_FILE"

if [ ! -s "$TOKEN_FILE" ]; then
  "$PYTHON_BIN" -c 'import secrets; print(secrets.token_urlsafe(32))' >"$TOKEN_FILE"
fi
chmod 600 "$TOKEN_FILE"

cp "$RECIPE_DIR/jupyter_server_config.py" "$CONFIG"
cp "$RECIPE_DIR/acl_hooks.py" "$RUNTIME/acl_hooks.py"
cp "$RECIPE_DIR/image_picker.py" "$RUNTIME/image_picker.py"
if [ -f "$RECIPE_DIR/image-picker-policy.example.json" ]; then cp "$RECIPE_DIR/image-picker-policy.example.json" "$STATE/image-picker-policy.example.json"; fi
cp "$RECIPE_DIR/common.sh" "$RUNTIME/common.sh"
cp "$RECIPE_DIR/lifecycle.sh" "$STATE/bin/jupyterlabctl"
cp "$RECIPE_DIR/requirements.lock" "$STATE/requirements.lock"
cp "$RECIPE_DIR/provenance.json" "$STATE/provenance.json"
cp "$RECIPE_DIR/soil-kernel/soil_kernel.py" "$RUNTIME/kernels/soil/soil_kernel.py"
cp "$RECIPE_DIR/soil-kernel/launch.py" "$RUNTIME/kernels/soil/launch.py"
python3 - "$RECIPE_DIR/soil-kernel/kernel.json" "$RUNTIME/kernels/soil/kernel.json" "$SOIL_REPL" <<'PY'
import json, sys
src, dst, repl = sys.argv[1], sys.argv[2], sys.argv[3]
spec = json.load(open(src))
spec.setdefault('env', {})['SOIL_REPL'] = repl
json.dump(spec, open(dst, 'w'), indent=2)
open(dst, 'a').write('\n')
PY
chmod 700 "$STATE/bin/jupyterlabctl" "$RUNTIME/common.sh"
chmod 600 "$CONFIG" "$TOKEN_FILE" "$RUNTIME/acl_hooks.py" "$RUNTIME/image_picker.py" "$STATE/image-picker-policy.example.json" "$RUNTIME/kernels/soil/"*.py "$RUNTIME/kernels/soil/kernel.json"

cat >"$LEASE_MANIFEST" <<LEASE
[spore]
id = "dev.fungos.jupyterlab"

[anycast]
name = "$NAME"
kind = "jupyter"
ttl_secs = 240
LEASE
chmod 600 "$LEASE_MANIFEST"

"$STATE/bin/jupyterlabctl" start
log "installed $ID $VERSION"
log "URL: $(logical_url) (token file: $TOKEN_FILE)"
log "data: $NOTEBOOK_ROOT"

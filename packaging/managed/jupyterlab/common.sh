#!/bin/sh
# Shared state and checks for the optional JupyterLab managed install.
set -eu

STATE=${MYCELIUM_MANAGED_STATE:-$HOME/.mycelium/managed/jupyterlab}
ID=${MYCELIUM_MANAGED_ID:-jupyterlab}
VERSION=${MYCELIUM_MANAGED_VERSION:-0.1.0}
PRINCIPAL=${JUPYTERLAB_PRINCIPAL:-$(id -un)}
NAME=${JUPYTERLAB_LOGICAL_NAME:-notebooks}
PORT=${JUPYTERLAB_PORT:-8888}
BIND_ADDR=${JUPYTERLAB_BIND_ADDR:-}
DISABLE_LEASE=${JUPYTERLAB_DISABLE_LEASE:-0}
PYTHON_BIN=${JUPYTERLAB_PYTHON:-python3}
SOIL_REPL=${JUPYTERLAB_SOIL_REPL:-$HOME/.local/share/soil/bin/soil-repl}

SAFE_PRINCIPAL=$(printf '%s' "$PRINCIPAL" | tr -c 'A-Za-z0-9._-' '-')
DATA_ROOT="$STATE/principals/$SAFE_PRINCIPAL"
NOTEBOOK_ROOT="$DATA_ROOT/notebooks"
RUNTIME="$STATE/runtime"
VENV="$STATE/venv"
CONFIG="$STATE/jupyter_server_config.py"
TOKEN_FILE="$STATE/token"
LOGS="$STATE/logs"
LEASE_MANIFEST="$STATE/notebooks.anycast.toml"
JUPYTER_PID="$STATE/jupyter.pid"
LEASE_PID="$STATE/lease.pid"
VENV_PY_FILE="$STATE/venv-python"
VENV_PY="$VENV/bin/python"
[ -s "$VENV_PY_FILE" ] && VENV_PY=$(cat "$VENV_PY_FILE")

running() { [ -s "$1" ] && kill -0 "$(cat "$1")" 2>/dev/null; }
fail() { echo "jupyterlab: $*" >&2; exit 1; }
log() { echo "jupyterlab: $*"; }

validate_name() {
  python3 - "$NAME" <<'PY'
import re, sys
name = sys.argv[1]
if not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", name):
    raise SystemExit("jupyterlab: logical name must be one lowercase DNS label")
PY
}

validate_principal() {
  [ -n "$PRINCIPAL" ] || fail "JUPYTERLAB_PRINCIPAL is empty"
  [ -n "$SAFE_PRINCIPAL" ] || fail "principal does not form a safe path component"
}

ensure_python() {
  command -v "$PYTHON_BIN" >/dev/null 2>&1 || fail "python3 is required"
  "$PYTHON_BIN" - <<'PY'
import sys
if sys.version_info < (3, 10):
    raise SystemExit("jupyterlab: Python 3.10 or newer is required")
PY
}

resolve_bind() {
  if [ -n "$BIND_ADDR" ]; then
    return 0
  fi
  if [ "$DISABLE_LEASE" = "1" ]; then
    BIND_ADDR=127.0.0.1
    return 0
  fi
  command -v mycelium >/dev/null 2>&1 || fail "mycelium is required for the service lease"
  BIND_ADDR=$(mycelium iroh-tun address --json 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)["address"].split("/")[0])') \
    || fail "no native iroh-tun overlay address"
  [ -n "$BIND_ADDR" ] || fail "no native iroh-tun overlay address"
}

node_id() {
  mycelium iroh-tun address --json 2>/dev/null | python3 -c 'import json,sys; print(json.load(sys.stdin)["node"])'
}

lease_bin() {
  if [ -n "${MYCELIUM_LEASE_BIN:-}" ] && [ -x "$MYCELIUM_LEASE_BIN" ]; then
    printf '%s\n' "$MYCELIUM_LEASE_BIN"
  elif [ -x "$HOME/.local/bin/mycelium-lease" ]; then
    printf '%s\n' "$HOME/.local/bin/mycelium-lease"
  else
    command -v mycelium-lease 2>/dev/null || true
  fi
}

endpoint() {
  case "$BIND_ADDR" in
    *:*) printf 'http://[%s]:%s\n' "$BIND_ADDR" "$PORT" ;;
    *) printf 'http://%s:%s\n' "$BIND_ADDR" "$PORT" ;;
  esac
}

logical_url() { printf 'https://%s.myc\n' "$NAME"; }

health_codes() {
  python3 - "$BIND_ADDR" "$PORT" "$TOKEN_FILE" <<'PY'
import json, sys, urllib.error, urllib.request
host, port, token_file = sys.argv[1], sys.argv[2], sys.argv[3]
if ':' in host and not host.startswith('['):
    host = '[' + host + ']'
base = f'http://{host}:{port}'
def code(path, auth=False):
    req = urllib.request.Request(base + path)
    if auth:
        req.add_header('Authorization', 'token ' + open(token_file).read().strip())
    try:
        with urllib.request.urlopen(req, timeout=5) as response:
            return response.status
    except urllib.error.HTTPError as error:
        return error.code
    except Exception as error:
        return type(error).__name__
print(json.dumps({'anon': code('/api/status'), 'auth': code('/api/status', True),
                  'lab': code('/lab', True), 'static': code('/static/lab/style.js')}))
PY
}

port_free() {
  python3 - "$BIND_ADDR" "$PORT" <<'PY'
import socket, sys
host, port = sys.argv[1], int(sys.argv[2])
family = socket.AF_INET6 if ':' in host else socket.AF_INET
sock = socket.socket(family, socket.SOCK_STREAM)
try:
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.bind((host, port))
except OSError:
    raise SystemExit(1)
finally:
    sock.close()
PY
}

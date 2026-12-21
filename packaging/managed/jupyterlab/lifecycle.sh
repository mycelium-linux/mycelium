#!/bin/sh
# jupyterlabctl: lifecycle for one optional JupyterLab principal install.
set -eu
STATE=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
export MYCELIUM_MANAGED_STATE="$STATE"
. "$STATE/runtime/common.sh"

running() {
  [ -s "$1" ] && kill -0 "$(cat "$1")" 2>/dev/null
}

wait_ready() {
  tries=${1:-30}
  i=0
  while [ "$i" -lt "$tries" ]; do
    codes=$(health_codes 2>/dev/null || true)
    auth=$(printf '%s' "$codes" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("auth"))' 2>/dev/null || true)
    [ "$auth" = "200" ] && return 0
    i=$((i + 1))
    sleep 1
  done
  return 1
}

start_service() {
  mkdir -p "$LOGS" "$NOTEBOOK_ROOT"
  if running "$JUPYTER_PID"; then
    log "already running (pid $(cat "$JUPYTER_PID"))"
    return 0
  fi
  [ -s "$TOKEN_FILE" ] || fail "missing token file; reinstall the recipe"
  [ -s "$CONFIG" ] || fail "missing Jupyter config; reinstall the recipe"
  resolve_bind
  JUPYTERLAB_TOKEN=$(cat "$TOKEN_FILE") \
  JUPYTERLAB_STATE="$STATE" \
  JUPYTERLAB_PRINCIPAL_ROOT="$NOTEBOOK_ROOT" \
  JUPYTERLAB_LOGICAL_NAME="$NAME" \
  JUPYTERLAB_BIND_ADDR="$BIND_ADDR" \
  JUPYTERLAB_PORT="$PORT" \
  JUPYTER_PATH="$RUNTIME" \
  PYTHONPATH="$RUNTIME" \
  nohup "$VENV_PY" -m jupyterlab --config="$CONFIG" --no-browser \
    >>"$LOGS/jupyterlab.log" 2>&1 &
  echo $! >"$JUPYTER_PID"
  chmod 600 "$JUPYTER_PID"
  if ! wait_ready 30; then
    tail -n 40 "$LOGS/jupyterlab.log" >&2 || true
    stop_service
    fail "JupyterLab did not become healthy"
  fi
  if [ "$DISABLE_LEASE" = "1" ]; then
    log "started without lease (test mode) on $(logical_url)"
    return 0
  fi
  [ -f "$LEASE_MANIFEST" ] || fail "missing lease manifest"
  LEASE=$(lease_bin)
  [ -n "$LEASE" ] || fail "mycelium-lease is required for service publication"
  NODE=$(node_id)
  nohup "$LEASE" publish \
    --node-id "$NODE" \
    --manifest "$LEASE_MANIFEST" \
    --endpoint "$(endpoint)" \
    --attribute authentication=token \
    --attribute transport=iroh \
    --attribute protocol=http \
    --attribute healthz=/api/status \
    --ttl 240 --every 80 >>"$LOGS/lease.log" 2>&1 &
  echo $! >"$LEASE_PID"
  chmod 600 "$LEASE_PID"
  log "started; logical URL $(logical_url)"
}

stop_service() {
  for file in "$LEASE_PID" "$JUPYTER_PID"; do
    if running "$file"; then
      pid=$(cat "$file")
      kill -TERM "$pid" 2>/dev/null || true
      i=0
      while [ "$i" -lt 20 ] && kill -0 "$pid" 2>/dev/null; do
        i=$((i + 1)); sleep 0.25
      done
      kill -KILL "$pid" 2>/dev/null || true
    fi
    rm -f "$file"
  done
  log "stopped"
}

case "${1:-status}" in
  start) start_service ;;
  stop) stop_service ;;
  restart) stop_service; start_service ;;
  status)
    echo "id: $ID $VERSION"
    echo "principal: $PRINCIPAL"
    echo "logical_name: $NAME"
    echo "logical_url: $(logical_url)"
    echo "state: $STATE"
    echo "data: $NOTEBOOK_ROOT"
    running "$JUPYTER_PID" && echo "jupyter_pid: $(cat "$JUPYTER_PID")" || echo "jupyter_pid: stopped"
    running "$LEASE_PID" && echo "lease_pid: $(cat "$LEASE_PID")" || echo "lease_pid: stopped"
    echo "health: $(health_codes 2>/dev/null || echo unavailable)"
    ;;
  logs) tail -n "${2:-80}" "$LOGS/jupyterlab.log" "$LOGS/lease.log" 2>/dev/null ;;
  upgrade)
    target=${2:-${JUPYTERLAB_UPGRADE_LOCK:-}}
    [ -n "$target" ] && [ -f "$target" ] || fail "upgrade needs a requirements lock path"
    [ -x "$VENV/bin/python" ] || fail "upgrade requires the managed venv (not test mode)"
    stop_service
    rm -rf "$VENV.next"
    "$PYTHON_BIN" -m venv "$VENV.next"
    # shellcheck disable=SC2086
    if ! "$VENV.next/bin/python" -m pip install --disable-pip-version-check --require-hashes ${JUPYTERLAB_PIP_ARGS:-} -r "$target"; then
      rm -rf "$VENV.next"
      start_service
      fail "upgrade failed; previous runtime restored"
    fi
    rm -rf "$VENV.previous"
    [ -d "$VENV" ] && mv "$VENV" "$VENV.previous"
    mv "$VENV.next" "$VENV"
    [ -f "$STATE/requirements.lock" ] && cp "$STATE/requirements.lock" "$STATE/requirements.previous"
    cp "$target" "$STATE/requirements.lock"
    start_service
    ;;
  rollback)
    [ -d "$VENV.previous" ] || fail "no previous runtime to roll back to"
    stop_service
    rm -rf "$VENV.current"
    [ -d "$VENV" ] && mv "$VENV" "$VENV.current"
    mv "$VENV.previous" "$VENV"
    [ -f "$STATE/requirements.previous" ] && mv "$STATE/requirements.previous" "$STATE/requirements.lock"
    start_service
    ;;
  *) fail "usage: jupyterlabctl start|stop|restart|status|logs|upgrade LOCK|rollback" ;;
esac

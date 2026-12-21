#!/bin/sh
# Read-only post-install proof: process, authenticated API, denial, assets, kernel.
set -eu
RECIPE_DIR=${MYCELIUM_MANAGED_DIR:-$(CDPATH= cd -- "$(dirname "$0")" && pwd)}
. "$RECIPE_DIR/common.sh"
validate_principal
resolve_bind
"$STATE/bin/jupyterlabctl" status
python3 - "$BIND_ADDR" "$PORT" "$TOKEN_FILE" "$RUNTIME/kernels" "$DISABLE_LEASE" "$NAME" "$SOIL_REPL" <<'PY'
import json, os, sys, urllib.error, urllib.request
host, port, token_file, kernels, no_lease, name, soil_repl = sys.argv[1:8]
if ':' in host and not host.startswith('['):
    host = '[' + host + ']'
base = f'http://{host}:{port}'
token = open(token_file).read().strip()
def req(path, method='GET', auth=False, body=None):
    data = json.dumps(body).encode() if body is not None else None
    request = urllib.request.Request(base + path, data=data, method=method)
    if auth:
        request.add_header('Authorization', 'token ' + token)
    if data is not None:
        request.add_header('Content-Type', 'application/json')
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()
anon, _ = req('/api/status')
auth, _ = req('/api/status', auth=True)
lab, _ = req('/lab', auth=True)
static, _ = req('/static/lab/style.js')
specs, body = req('/api/kernelspecs', auth=True)
spec = json.loads(body).get('kernelspecs', {}) if specs == 200 else {}
start, body = req('/api/kernels', method='POST', auth=True, body={'name': 'python3'})
kid = json.loads(body).get('id') if start in (200, 201) else None
delete = None
if kid:
    delete, _ = req('/api/kernels/' + kid, method='DELETE', auth=True)
print(json.dumps({'anon': anon, 'auth': auth, 'lab': lab, 'static': static,
                  'kernelspecs': sorted(spec), 'kernel_start': start, 'kernel_delete': delete,
                  'logical_name': name, 'lease_enabled': no_lease != '1'}, sort_keys=True))
if anon != 403 or auth != 200 or lab != 200 or static != 200 or start not in (200, 201) or delete not in (204, 200):
    raise SystemExit('verify failed')
if os.access(soil_repl, os.X_OK) and 'soil' not in spec:
    raise SystemExit('verify failed: optional Soil REPL is executable but soil kernelspec is not discovered')
PY
log "verify: PASS"

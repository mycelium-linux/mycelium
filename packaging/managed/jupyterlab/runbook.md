# JupyterLab optional install runbook

## What it installs

- A pinned Python virtual environment under
  `~/.mycelium/managed/jupyterlab/venv` (or the managed state directory).
- JupyterLab with per-principal data under
  `~/.mycelium/managed/jupyterlab/principals/<principal>/notebooks`, mode `0700`.
- A `jupyterlabctl` lifecycle controller: `start`, `stop`, `restart`, `status`,
  `logs`, `upgrade`, `rollback`.
- A provisional Soil kernelspec (`Soil (provisional 17-test)`) as an optional
  kernel. It is not the default kernel and canonical kernel acceptance is a
  separate owner decision.
- An application-owner lease manifest for logical name `notebooks` (configurable
  with `JUPYTERLAB_LOGICAL_NAME`). Existing Frontdoor/DNS/route owners turn that
  lease into `notebooks.myc`; this recipe does not add a route, certificate,
  hosts entry or listener.

## Before install

- `python3` 3.10+ and network access for the pinned PyPI runtime.
- An enrolled Mycelium node with `mycelium` and `mycelium-lease` available.
- A principal name. One install owns one principal root; use a separate
  `JUPYTERLAB_PRINCIPAL`, port and logical name for another principal.
- Optional native Soil REPL at `JUPYTERLAB_SOIL_REPL`; the host-installed
  `~/.local/share/soil/bin/soil-repl` is not assumed to be portable.

Environment knobs:

```text
JUPYTERLAB_PRINCIPAL       default: current user
JUPYTERLAB_LOGICAL_NAME    default: notebooks (one DNS label)
JUPYTERLAB_PORT            default: 8888
JUPYTERLAB_BIND_ADDR       default: native iroh-tun overlay address
JUPYTERLAB_SOIL_REPL       optional Linux soil-repl
JUPYTERLAB_DISABLE_LEASE   test-only: do not publish a lease
JUPYTERLAB_PURGE_DATA      uninstall-only: remove notebook data too
```

## Verify

```sh
mycelium managed plan jupyterlab
mycelium managed apply jupyterlab --write
~/.mycelium/managed/jupyterlab/bin/jupyterlabctl status
~/.mycelium/managed/jupyterlab/bin/jupyterlabctl logs 80
```

`status` checks the authenticated `/api/status`, the anonymous denial, the
logical URL, and whether the lease process is alive. The token lives in
`~/.mycelium/managed/jupyterlab/token`, mode `0600`; it is never printed by this
recipe.

## Lifecycle

```sh
jupyterlabctl start      # start Jupyter + lease, wait for health
jupyterlabctl stop       # stop lease + Jupyter
jupyterlabctl restart
jupyterlabctl upgrade /path/to/new/requirements.lock
jupyterlabctl rollback
```

Upgrade keeps the previous venv and requirements lock for rollback. Notebook
data is never replaced by upgrade or rollback.

## Uninstall

```sh
mycelium managed uninstall jupyterlab --write
```

Uninstall stops the service, removes runtime/venv/token, and **preserves**
`principals/<principal>/notebooks`. It stops its own lease process; the lease
expires naturally. It does not call a shared `withdraw --kind jupyter`, because
that could remove another Jupyter owner's lease.

Set `JUPYTERLAB_PURGE_DATA=1` only when the notebook data is deliberately being
destroyed.

## Distribution, signing and status

- Managed-install only; no Spore package, no separate `soil-store` index entry.
- `requirements.lock` and `provenance.json` are evidence, not signed manifest
  fields.
- `requirements.lock` is hash-locked (`pip --require-hashes`), targeting CPython
  3.14 on Linux x86_64 and macOS arm64. Other targets fail closed.
- The source manifest is unsigned. The existing release/catalog trust owner must
  sign it with `signer`/`signature` non-empty before managed apply or Store
  one-click install. Until the accepted signature scope covers them,
  `platforms`/`provides` are review-only.
- Upgrade/rollback commands are implemented but not exercised in the disposable
  canary; install/reopen/remove and data preservation were exercised.

## Common failures

- `no native overlay address`: enrol/repair iroh-tun before installing.
- `port is in use`: choose another `JUPYTERLAB_PORT` or stop the other service.
- `prereq mycelium`: this recipe is for an enrolled node; there is no hosted
  fallback and no public exposure path.
- WebSocket failure: the recipe does not own the Frontdoor upgrade proxy. Use
  the existing Frontdoor/WS acceptance; the app-side origin/XSRF settings already
  permit `https://<logical>.myc`.

# soil:journals — proposed typed contract

This is a **proposed** WIT package (`soil:journals@0.1.0`) over the existing
Jupyter provider. No journals WIT package was found in the inspected Soil, Loam
or Theseus trees. The naming convention in those trees is
`soil:<domain>@<semver>` (for example `soil:vfs@1.0.0`, `soil:records@0.1.0`,
`soil:mcp@0.1.0`), with interfaces inside the package. Therefore the proposed
names are:

```text
soil:journals@0.1.0
  control   create/list/open/insert/update/move/delete with revision CAS
  execution execute/receipts
  session   descriptor/open-url
```

They are **not** claimed as an accepted canonical package or as
`journals:control`/`journals:execution`/`journals:session`; the canonical owner
must confirm/version them.

The adapter reuses the existing Jupyter MCP provider implementation. It does not
implement a second notebook store, Jupyter transport, ACL, registry, or MCP
server. `jupyter-mcp-journals-ipc.py` imports that provider's `METHODS` and
forwards a line-delimited JSON method/payload to it, which is the shape used by
the existing Loam IPC adapter pattern.

## Operation mapping

| WIT | Existing provider method | Effect |
|---|---|---|
| `control.list` | `list` (alias of `discover`) | read |
| `control.create` | `create` | write |
| `control.open` | `open` (read + stable URL) | read |
| `control.insert-cell` | `insert` | write |
| `control.update-cell` | `edit` | write |
| `control.move-cell` | `move` | write |
| `control.delete-cell` | `delete` | write |
| `execution.execute` | `execute` | write |
| `execution.receipts` | `receipts` | read |
| `session.descriptor` | environment descriptor | read |
| `session.open-url` | `open` URL helper | read |

Cells are typed markdown/Soil source. Raw `.ipynb` JSON is not an input or output
of this contract. Stable cell ids and revision CAS come from the existing
provider; the adapter does not add a second locking or merge path.

## Loam/IPC boundary

The adapter is a sidecar adapter, not a wasm plugin. It speaks one JSON request
per line and one JSON response per line:

```json
{"method":"open","payload":{"path":"projects/reactive-devex/journals/fpl-shared-journal-1209.ipynb"}}
```

The host must provide `JUPYTER_URL`, `JUPYTER_TOKEN`, `JUPYTER_ROOT`,
`JUPYTER_VFS_ROOT`, `JUPYTER_STATE`, `JUPYTER_LOCK`, `JUPYTER_DESKTOP`, and
`JUPYTER_PUBLIC_URL`. The token is supplied by the existing Geode/registry
credential path; this adapter never logs, returns, or embeds it.

A wasm `loam:plugin/ipc` adapter is the next packaging step. The existing
`loam-musl-audio/crates/loam/fixtures/mcp-adapter` is the reference pattern:
`fungos:mcp@0.1.0` exports `soil:mcp@0.1.0` and imports
`loam:plugin/ipc@0.1.0`. There is no live Linux `wit-bindgen` generator in this
lane; the macOS `soil-witgen` binary cannot be run here. The WIT and Tend
convenience source are review artifacts until the platform owner builds and
publishes the generated binding.

## Spore packaging

The existing JupyterLab managed recipe is a host managed install, not a signed
Spore package. No Spore `[module]`/`ui` or Loam image was fabricated. The
spore-service packaging and `[grants]` declaration remain an owner-reviewed
step; see the parent receipt.

## Working test evidence (authorized FPL dev instance)

```text
adapter smoke: list/open/create/insert/edit/move/delete/save PASS
MCP registry projection: create/open/insert/edit/move/delete/save PASS
VFS snapshot: projects/reactive-devex/journals/journals-contract-test-1209.ipynb
              blake3:bb13f9ed4ed2873fe3bafe4e755af96031fb09af39dc9f96aeddec9c889e242f
execution receipt: execute returned status=error (soil REPL unavailable), receipt
                   stored and receipts(path) returned 1; kernel cleaned up
```

The execution error is an honest legacy/standalone kernel limitation. Storage,
typed cells, stable IDs, CAS and receipts are independent of native Loam eval.

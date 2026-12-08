# Journals operations and tested behavior

The typed contract is `soil:journals@0.1.0` (proposal; no existing journals WIT
was found). The MCP record is `providers/jupyter.provider.json`; it maps the same
operations to the existing Jupyter provider.

## Tested on the FPL dev instance

```text
adapter create/list/open/insert/update/move/delete/save  PASS
stale revision edit                                     conflict PASS
MCP provider-registry projection                        PASS
VFS exact snapshots                                      PASS
execution receipt                                        stored, status=error
```

The execution error is the legacy missing Soil REPL; it is not a storage failure.
Kernel cleanup was performed.

## Example create

```json
{"method":"create","payload":{"path":"projects/reactive-devex/journals/notes.ipynb","cells":[{"cell_type":"markdown","id":"intro","source":"# Notes"},{"cell_type":"code","id":"demo","source":"(+ 40 2)"}]}}
```

Then use the returned `revision` for every mutation. `open` returns the stable
`open_url`; never construct a token-bearing URL.

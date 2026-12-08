# SKILL: Journals (FPL/Personal Desktop)

Use this skill when an authorized user or MCP consumer needs to create, inspect,
or edit a Desktop-scoped journal notebook through the existing Jupyter backend.

## Identity and scope

- A journal is addressed by its **Desktop** (`fpl` or `personal`) and a
  desktop-relative `.ipynb` path. The stable resource id is the canonical
  Desktop VFS path (`vfs://fpl/...` or `vfs://personal/...`).
- Never pass a host filesystem path, a host URL, a raw notebook JSON document, or
  a token in a request.
- The provider tenant/subject and Desktop must be supplied by the existing
  Mycelium MCP/Geode context. Do not invent a principal or widen a scope.
- The current FPL dev instance is owner-scoped; shared JW/JM access requires the
  auth/VFS grants listed in `docs/AUTH-BLOCKERS.md`.

## Operations (same WIT and MCP projection)

All operations return typed cells with stable ids and the current revision.

```text
list(prefix, cursor, limit)                  -> journal summaries
create(path, cells[typed markdown/soil])     -> notebook, revision, open_url
open(path)                                   -> typed cells, revision, open_url
insert(path, revision, index, source_kind, source)
update(path, revision, cell_id, source)      -> revision, open_url
move(path, revision, cell_id, index)         -> revision, open_url
delete(path, revision, cell_id)              -> revision, open_url
execute(path, revision, cell_id)             -> execution receipt
receipts(path, limit)                        -> execution receipts
```

- `source_kind` is `markdown` or `soil`; no raw `.ipynb` body is accepted.
- Every mutation takes the revision returned by the previous read/mutation.
  A stale revision returns `conflict` and must be reloaded, never overwritten.
- `execute` is the legacy standalone Soil path. The current dev kernel reports a
  typed error because the canonical Soil REPL is not executable; this does not
  affect storage, create/open, or revision CAS.

## Stable URL

Use the `open_url` returned by `open/create/update/move/delete`. It has the form:

```text
https://jupyter-fpl.myc/lab/tree/<desktop-relative-path>
https://jupyter-personal.myc/lab/tree/<desktop-relative-path>
```

The routes exist and return the Jupyter login page from Studio and Agora. The
Frontdoor certificates currently lack explicit SANs for these new names; the
cert/route owner must renew the certificate before claiming trusted browser TLS.
Until then, use the documented authenticated test path, not `-k` in production.

## Loam IPC adapter

The line-delimited sidecar adapter is `jupyter-mcp-journals-ipc.py`. One request
per line:

```json
{"method":"open","payload":{"path":"projects/reactive-devex/journals/example.ipynb"}}
```

The adapter imports `jupyter-mcp-provider.py`; it does not contain a second
notebook store, Jupyter transport, ACL, registry, or business logic. The host
supplies `JUPYTER_TOKEN` from the existing Geode credential path.

## Do not

- Do not create a second journal registry or a second MCP server.
- Do not treat a service lease as an ACL.
- Do not use `jw@fpl.dev`/`jm@fpl.dev` identities without their explicit grants.
- Do not claim real-time co-editing; this is revision-checked single-writer CAS,
  not CRDT.

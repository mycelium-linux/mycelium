---
name: journals
description: Authorized FPL Desktop Journals through the existing Jupyter MCP provider. Use for typed notebook list/create/read/edit with stable cell IDs, revision CAS, stable open URLs, and Git/VFS receipts. Do not use for Personal data or JW access without explicit owner grant.
---

# Journals

Use the registered `jupyter` MCP provider on the existing canonical MCP backend.
The current binding is the FPL Desktop; repository binding is installer-owned
and must not be changed by an MCP call.

## Quickstart

```text
providers_list
providers_inspect {"provider_id":"jupyter"}
providers_invoke {"provider_id":"jupyter","operation":"list","arguments":{}}
providers_invoke {"provider_id":"jupyter","operation":"create","arguments":{
  "path":"projects/reactive-devex/journals/example.ipynb",
  "cells":[{"cell_type":"markdown","id":"intro","source":"# Journal"}]
}}
providers_invoke {"provider_id":"jupyter","operation":"read","arguments":{
  "path":"projects/reactive-devex/journals/example.ipynb"
}}
providers_invoke {"provider_id":"jupyter","operation":"edit","arguments":{
  "path":"projects/reactive-devex/journals/example.ipynb",
  "revision":"<revision from read>",
  "cell_id":"intro",
  "source":"# Journal edited"
}}
```

Provider operations: `list`, `read`, `open`, `create`, `edit`.
No raw `.ipynb` JSON is accepted or returned. Use the returned `revision` for
every edit; a stale revision is a `conflict`. Use the returned stable
`open_url`; never construct a token-bearing URL.

## Boundaries

- FPL only for this binding.
- Personal notebooks are never published to the shared repo.
- JW access requires separate FPL Auth/MCP/VFS owner approval; do not substitute
  identity headers or tokens.
- Execution is separate (`journals-loam-execution`); this skill covers storage
  and authoring.

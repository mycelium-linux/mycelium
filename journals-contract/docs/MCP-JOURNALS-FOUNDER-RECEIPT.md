# FPL Journals MCP founder slice — 2026-12-08

## Registered provider

Registered through the existing canonical MCP provider registry:

```text
/etc/mycelium/mcp/providers/jupyter.json
schema mycelium.mcp.provider.v1
id jupyter
tenant fpl
command journals-contract/jupyter-mcp-journals-ipc.py
operations list/read/open/create/edit
```

The provider uses the existing MCP backend and the existing Geode broker. It
does not create a second registry or notebook store.

Credential refs (tenant-scoped, founder only):

```text
geode://jupyter/fpl/51447311366a9cff1b0ad48fd35e225e-read
geode://jupyter/fpl/51447311366a9cff1b0ad48fd35e225e-write
purposes jupyter.read / jupyter.write
```

The tokens were placed through the existing Geode operator `--put` path and
were never printed, returned by MCP, or put in a URL. Geode and the MCP backend
were restarted narrowly to load the new refs/provider.

## Actual discovery

Client: local canonical backend `127.0.0.1:18796/mcp`, founder identity
`avery@fpl.dev` (issuer `https://sso.fpl.dev`, tenant `fpl`) via a signed
delegation using the existing backend delegation secret. No JW identity was
used or simulated.

```text
tools/list: 68 tools
providers_list
providers_inspect
providers_invoke
providers_list: jupyter available=true
jupyter operations: list/read/open/create/edit
providers_inspect: list/read/open/create/edit
```

## Actual authoring proof

```text
path: projects/reactive-devex/journals/mcp-founder-slice-1209.ipynb
create: true revision 202aace188175c362e3a43f5d0c2675347ecbb9c
open_url: https://jupyter-fpl.myc/lab/tree/projects/reactive-devex/journals/mcp-founder-slice-1209.ipynb
read: cells intro,demo; revision matched
edit: true new revision 7e16fefe5d317c37e27c477fae6adb7dc217abc4
open: stable URL returned
cleanup: 204
```

No raw `.ipynb` JSON crossed MCP; the response contains typed cells, stable IDs,
revision, and the stable URL.

## Git/VFS receipt

The same provider was used to create/edit:

```text
projects/reactive-devex/journals/mcp-founder-git-1209.ipynb
create VFS cid blake3:31fd16ee17cc49e04bc177e1b018136132783436753dd5365a64324642492c04
edit   VFS cid blake3:6bb4e010fce72e9b39e67d76d3ba1567a33cdbe95f8630672c2db60baa59b2fc
VFS/Git sha256 682b890e8625c5132d0aa0a0e89a93c17314281fac61db3f1737fc22d9ade731
cmp: BYTE_IDENTICAL
Git commit: f6770a19d921bb429ece694f5ae4ddfa3129e978
remote master: f6770a19d921bb429ece694f5ae4ddfa3129e978
```

The live Jupyter copy was cleaned up after the receipt; the VFS snapshot and
private Git commit remain as evidence. Personal data was not touched.

## Package and skill

```text
journals-contract/journals-spore/spore.toml
journals-contract/journals-spore/SKILL.md
journals-contract/journals-spore/wit/soil-journals.wit
journals-contract/journals-spore/ipc/jupyter-mcp-journals-ipc.py
journals-contract/journals-spore/providers/jupyter.json
journals-contract/journals-spore/tests/README.md
```

Existing Spore schema 1 format. The compiled wasm module/plugin remains
owner-gated; this package does not claim a signed install artifact.

Published skill discovery through the existing authorized skill directory:

```text
/home/ajmwagar/.agents/skills/journals/SKILL.md
/home/ajmwagar/.pi/agent/skills/journals -> /home/ajmwagar/.agents/skills/journals
```

Quickstart uses exact tool names `providers_list`, `providers_inspect`,
`providers_invoke` and operations `list/read/open/create/edit`.

## Gitmyc note

Gitmyc clone/read works; `git-receive-pack` through Gitmyc still returns HTTP
400. The normal authorized upstream push was used (no force), then the existing
Gitmyc refs authority was updated via `/refs/update`:

```text
refs/heads/master -> f6770a19d921bb429ece694f5ae4ddfa3129e978
```

## JW / Personal

JW remains separate and unapproved:

```text
jw@fpl.dev FPL Auth: mcp:previews.read only
jw absent from MCP OAuth/identity/principal policy
FPL token against JW instance: 403
JW anonymous: 403
```

No broad grant, impersonation, Personal publication, or raw credential
extraction. JW owner approval and VFS/ACL/membership changes remain required.
`journals-loam-execution` and `journals-mu-rich-notebooks` remain open.

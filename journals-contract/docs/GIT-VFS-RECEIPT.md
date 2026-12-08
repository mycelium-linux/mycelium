# Journals Git/VFS + configurable binding + JW gate — 2026-12-08

## Private repository

```text
FuturePresentLabs/journals
https://github.com/FuturePresentLabs/journals
private: true
default branch: master
GitHub admin: ajmwagar (existing Forge token; not printed)
```

Created/verified through the existing Forge API and cloned through the existing
Gitmyc capability endpoint. No new registry or forge.

Backfill commit:

```text
c493a21419b5afa4170878ea1845031eeb4d3a9e
journals: backfill authorized FPL notebook and repository contract
```

Repository tree has only `fpl/...`, README, manifest.json and tests. No Personal
namespace/data is present.

## Configurable binding (not hardcoded)

Canonical schema: `mycelium.journals.install.v1`
`schema/journals-install.schema.json`.

Supported installer modes:

```text
existing-private   bind an existing authorized private Forge repo
create-private     create a new private repo through existing Forge authority
vfs-only           local VFS durable outbox only; no Git publication
```

FPL default suggestion is `FuturePresentLabs/journals`.
Personal default is a separate VFS-only config; it is not pointed at the shared
FPL repo and has no publication enabled.

Actual FPL config:
`/home/ajmwagar/journals-git/fpl.install.json`
(inspect/verify: private=true, permissions push/admin, remote_ok=true).

Actual Personal config:
`/home/ajmwagar/journals-git/personal.install.json`
(binding=null, sync disabled, remote_ok=true).

Binding test outputs:

```text
schema_validation PASS
inspect FPL: FuturePresentLabs/journals private=true remote_ok=true
verify FPL: remote_ok=true, branch master, dirty work visible
verify Personal: binding=null, sync disabled
vfs-only without --approve-change: refused; no migration/push
vfs-only with approval on temp config: config-only change
create-private --dry-run: would create private, no Forge POST
REPL inspect/verify: PASS; mutation remains CLI-only with approval
```

No automatic data migration or publication occurs on binding change. The
installer config is read by the worker; repository identity is not compiled into
the worker.

## VFS/Git worker

`git_vfs_sync.py --config <install.json>` uses the existing VFS durable outbox
(`fungos-vfs pending`/`ack`, backed by `sync_queue`):

```text
only config allowlisted FPL .ipynb
pending -> debounce -> exact-byte copy -> Git commit -> normal push -> ack
idempotent repeated scan -> no commit
dirty unrelated work preserved
no reset/stash/force push
no hydration-triggered writes
```

Actual config-bound roundtrip:

```text
path: projects/reactive-devex/journals/git-vfs-roundtrip-1209.ipynb
VFS content id: blake3:ec2a8ffeae97236d3ef98b42c56faa197dfdc9b6397f25f164d8d96882f1688c
VFS/Git sha256: b93ac3825a53dbb31b1f9fe6bd45c796c28ba7fa4ed1196cdafbf0351947c129
cmp: BYTE_IDENTICAL
Git commit: 0e00e6f91718625c6fb5dedd9156989f24835456
remote master: 0e00e6f91718625c6fb5dedd9156989f24835456
```

Stale revision conflict PASS; no overwrite. Personal worker skipped publication.

## Gitmyc push finding

Gitmyc clone/advertisement/read works. `git push` through Gitmyc's
`git-receive-pack` still returns HTTP 400 before pack acceptance. The normal
authorized GitHub upstream push was used (no force), and the Gitmyc refs
authority was updated via its existing `/refs/update` capability:

```text
refs/heads/master -> 0e00e6f91718625c6fb5dedd9156989f24835456
```

Exact platform owner action: fix/document Gitmyc receive-pack. Do not create a
second forge or bypass Gitmyc reads.

## JW access

No JW identity/consent was available; no impersonation or broad grant occurred.

```text
jw@fpl.dev FPL Auth: mcp:previews.read only
jw absent from MCP OAuth allowlist, identities and principals
JW Jupyter instance exists at 127.0.0.1:8901, separate private root
JW anonymous /api/status: 403
FPL token against JW instance: 403
```

Required owner actions, not performed:

1. FPL Auth resource-scoped journal grant, or at minimum `mcp:read,mcp:write`.
2. MCP OAuth/identity/principal for JW's verified subject; no wildcard grant.
3. Signed VFS ACL editor grant for the FPL journal resource with revocation.
4. Map shared FPL storage into JW's isolated server; keep kernels separate.
5. Actual JW SSO consent/login and owner approval.
6. Optional direct Git access: least-privilege private-repo collaborator/team;
   branches are not an ACL. Server-side sync needs no JW GitHub token.

## Docs / interfaces

```text
docs/INSTALLER-BINDING.md   modes, schema, safe migration, CLI
docs/INSTALLER-REPL.md      actual supported text REPL; no new GUI
docs/MCP.md                 existing Jupyter MCP projection; binding is installer-owned
examples/fpl.install.example.json
```

No new MCP registry, Forge, or notebook store. Existing Loam/JW priorities are
unchanged: `journals-loam-execution` and `journals-jw-access` remain open.

# Journals Git/VFS + JW access narrow slice — 2026-12-08

## Repository

Canonical repo created/verified private:

```text
FuturePresentLabs/journals
https://github.com/FuturePresentLabs/journals
default branch master
private: true
GitHub admin: ajmwagar (existing GitHub token; no token printed)
```

Existing Gitmyc capability clone:

```text
gitmycd clone through http://100.80.85.86:18200/git/FuturePresentLabs/journals.git
working tree /home/ajmwagar/journals-git/fpl
```

Backfill commit:

```text
c493a21419b5afa4170878ea1845031eeb4d3a9e
journals: backfill authorized FPL notebook and repository contract
```

Repository tree contains only `fpl/...` notebook sources, the private contract
manifest, README and a Gitmyc push probe. No Personal namespace or Personal
notebook is present.

## VFS/Git sync

`git_vfs_sync.py` is a narrow worker over the existing VFS durable outbox
(`fungos-vfs pending` / `ack`, backed by `sync_queue`). There is no second
journal store and no new listener.

Properties implemented and exercised:

```text
only allowlisted FPL .ipynb paths
VFS pending -> debounce -> exact byte copy -> Git commit -> normal push -> ack
idempotent: repeated scan with no pending produces no commit
dirty unrelated work preserved (tests/dirty-preserve.txt remained untracked)
no reset/stash/force push
no hydration-triggered put; hydration is not a write source
```

Actual roundtrip:

```text
VFS source: projects/reactive-devex/journals/git-vfs-roundtrip-1209.ipynb
VFS content id: blake3:5878819b04c6c7d7e63501735aa35869fb19352ea5133ab3d735e2fc6fed2fa7
Git file sha256: ad19cb22bf37faf9295cad00c889d8610ba9172f7c94bc8c802956e5de23a38d
VFS readback sha256: ad19cb22bf37faf9295cad00c889d8610ba9172f7c94bc8c802956e5de23a38d
cmp: BYTE_IDENTICAL
Git commit: 0b166364c5649576259b7826d647738e7f9aae1c
remote master: 0b166364c5649576259b7826d647738e7f9aae1c
```

Conflict test: stale notebook revision returned `conflict`; no overwrite.

## Gitmyc push finding

Read/clone/advertisement through Gitmyc works. `git push` through Gitmyc's
`git-receive-pack` returns HTTP 400 before the pack is accepted:

```text
error: RPC failed; HTTP 400 curl 22 The requested URL returned error: 400
```

The slice therefore used the existing authorized GitHub upstream for the normal
push (no force), then updated the Gitmyc refs authority through its existing
`/refs/update` capability endpoint:

```text
refs/heads/master -> 0b166364c5649576259b7826d647738e7f9aae1c
```

Exact owner/platform action: fix the Gitmyc `git-receive-pack` path or document
the supported push route. This is not a reason to bypass Gitmyc for reads or to
create another forge.

## JW access — owner approval required

No JW identity was obtained and no impersonation occurred. Current state:

```text
jw@fpl.dev FPL Auth: mcp:previews.read only
jw absent from MCP OAuth allowlist, identities and principals
JW Jupyter instance exists at 127.0.0.1:8901 but has a separate private root
JW /api/status anonymous: 403
FPL token against JW instance: 403
```

Required existing-owner changes (not performed):

1. FPL Auth: grant JW a resource-scoped journal read/write grant, or at minimum
   `mcp:read,mcp:write` through the normal member workflow.
2. MCP OAuth/identity/principal: add JW's verified issuer/subject and FPL Desktop
   principal; no wildcard project/desktop.
3. VFS/ACL: signed editor grant for
   `vfs:desktop/fpl/projects/reactive-devex/journals/` (or exact journal paths)
   with revocation/expiry enforcement.
4. Jupyter/kernel: map that shared FPL root into JW's isolated server (or a
   reviewed per-user shared front end); keep JW kernels separate.
5. Actual JW SSO consent/login and owner approval; no test identity header
   substitution.
6. Git repo access: server-side sync uses the existing owner GitHub credential,
   so JW does not need a GitHub token. If direct JW Git access is desired, add
   only a private-repo collaborator/team with least privilege; branches are not
   an ACL.

## Preserved

- Existing FPL/Personal Jupyter instances, stable URLs, notebooks and sessions
  were not migrated or replaced.
- Personal data was not copied to the Git repo.
- No forced push, no new listener, no new registry, no broad grant.
- No Loam execution changes; `journals-loam-execution` remains separate.

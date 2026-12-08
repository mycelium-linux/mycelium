# Exact auth/VFS/Geode/OAuth owner changes for JW/JM

No grant was made and no user was impersonated.

## FPL Auth member grants

Current:

```text
jw@fpl.dev  mcp:previews.read
jm@fpl.dev  mcp:previews.read
```

Required through the existing member-grant workflow:

```text
jw@fpl.dev  mcp:read,mcp:write
jm@fpl.dev  mcp:read,mcp:write
```

Prefer a resource-scoped journal grant if the existing policy supports it; do
not reuse `mcp:previews.read` as write authority and do not add wildcard
project/desktop grants.

## MCP OAuth / identity / principal policy

- Add `jw@fpl.dev` to `MYCELIUM_MCP_ALLOWED_EMAILS`.
- Add a verified `jw` issuer/subject to `MYCELIUM_MCP_IDENTITIES`.
- Add `jw` to `MYCELIUM_MCP_PRINCIPALS` with the intended FPL Desktop grant.
- Keep `jm` on the FPL Desktop; add only the intended write authority.
- Do not add a principal wildcard.

## VFS/Desktop ACL

Deploy the reviewed VFS/FUSE ACL enforcement and issue an explicit signed grant:

```text
resource: vfs:desktop/fpl/projects/reactive-devex
principals: jw@fpl.dev, jm@fpl.dev
role: editor
```

Viewer-only does not satisfy create/edit. Revocation/expiry must be checked on
write, flush/fsync, rename, and release. The current installed `fungos-vfs` has no
grant verbs and `/etc/mycelium/access.json` is absent.

## Jupyter per-principal execution

The FPL dev instance currently has one owner execution context. Shared storage
for JW/JM requires either the existing isolated per-user Jupyter servers pointed
at the shared FPL root, or a reviewed multi-user front end. Do not merge kernels
or expose the owner token.

## Geode and provider registration

Provision production per-subject refs with tenant, e.g.:

```text
geode://jupyter/{tenant}/{principal_key}-read
geode://jupyter/{tenant}/{principal_key}-write
```

with purposes `jupyter.read`/`jupyter.write`. Register only through the existing
provider workflow after the kernel/installer review closes. No `/etc` provider
entry or production registration was made.

## Ingress certificate

The explicit `jupyter-fpl.myc`/`jupyter-personal.myc` routes exist and return 302
from Studio/Agora. The local Frontdoor leaf certificate lacks explicit SANs for
these names; `*.myc` alone is not accepted. The route/certificate owner must
renew the Frontdoor cert and safely reload the single Frontdoor service. No cert
or auth change was made here.

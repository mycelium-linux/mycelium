# Journals Desktop ingress publish — FPL + Personal

**Status: routes and leases are live; authenticated create/open works through the
Studio route; trusted browser TLS is blocked by missing explicit Frontdoor SANs.
No production auth change, no cert renewal, and no Frontdoor restart was made.**

## Headroom check before provisioning

```text
available RAM   ~14 GiB (30 GiB total)
/tmp free       2.9 GiB of 16 GiB
load            declining from an earlier host-pressure spike
new Jupyter      ~109 MB RSS each
leases           small, existing mycelium-lease process
```

Both new instances were provisioned without changing the existing owner/JW/JM
processes. A QEMU fixture was present but resources remained above the safe
headroom threshold.

## Live instances

```text
FPL       jupyterlab-fpl-8921       pid 2976223   100.80.85.86:8921
Personal  jupyterlab-personal-8922  pid 2976521   100.80.85.86:8922
```

Both bind the existing Tailscale address because Studio's native iroh-tun route
for Agora currently reports `No route to host`; Tailscale is the reachable
existing path. Each has separate state, token, root, kernels, and journal
snapshot namespace.

## Leases / anycast / DNS

Published through the existing `mycelium-lease` application-owner path:

```text
application/jupyter-fpl       kind=jupyter-fpl       name jupyter-fpl.myc
  endpoint http://100.80.85.86:8921
application/jupyter-personal  kind=jupyter-personal  name jupyter-personal.myc
  endpoint http://100.80.85.86:8922
```

`mycelium services` now reports both as available. `mycelium dns zone` includes
the site-qualified records; `jupyter-fpl.myc` / `jupyter-personal.myc` resolve
through the existing `*.myc` local resolver path.

A pre-existing malformed `travel.myc` lease label (a dot is not a valid service
label) was preventing the whole application catalog from being consumed. The
local application-services view was normalized to `travel` only to allow the
existing scanner to publish the Journals leases. The travel/trek owner must
make that label permanent; no travel route was changed.

## Frontdoor routes

Explicit routes are configured in both places, preserving every prior route:

```text
Agora  jupyter-fpl.myc       -> http://100.80.85.86:8921
Agora  jupyter-personal.myc  -> http://100.80.85.86:8922
Studio jupyter-fpl.myc       -> http://100.80.85.86:8921
Studio jupyter-personal.myc  -> http://100.80.85.86:8922
```

Agora backups:

```text
~/.mycelium/frontdoor/routes.json.bak-journals-publish-20261208T200835Z
~/.mycelium/frontdoor/routes.json.bak-journals-tailscale-20261208T200934Z
```

Studio backups:

```text
~/.mycelium/frontdoor/routes.json.bak-journals-publish-20261208T200835Z
~/.mycelium/frontdoor/routes.json.bak-journals-tailscale-20261208T200935Z
```

Existing `notebooks.myc`, `jupyter.fpl.dev`, owner instance, JW/JM instances, and
their sessions were not changed.

## Reachability proof

From **Studio** (diagnostic TLS verification disabled only because the certificate
lacks the new SAN; no `-k` is used for production):

```text
FPL /api/status anon             403
FPL /api/status authorized       200
FPL /lab authorized              200
FPL create                       201
FPL open/read                    200
FPL /lab/tree notebook open      200
FPL delete                       204
Personal /api/status anon        403
Personal /api/status authorized  200
Personal /lab authorized         200
Personal create/open/lab/delete  201/200/200/204
FPL token against Personal       403
Personal token against FPL       403
```

From **independent Batty client** (Tailscale path, no TLS Frontdoor):

```text
FPL /api/status with FPL token       200
Personal /api/status with FPL token  403
```

From **Agora** Frontdoor:

```text
jupyter-fpl.myc/lab       302 login
jupyter-personal.myc/lab  302 login
```

## TLS blocker — exact

The route and certificate are separate. Both Frontdoors currently serve a leaf
certificate whose SAN list has `*.myc` plus existing names, but OpenSSL rejects
`*.myc` for the new names and there is no explicit SAN:

```text
openssl s_client -verify_hostname jupyter-fpl.myc
  Verify return code: 62 (hostname mismatch)
curl --cacert ... https://jupyter-fpl.myc/lab
  certificate subjectAltName does not match hostname
```

`mycelium frontdoor renew --dry-run` reports it would renew the certificate for
17 route/catalog names on Agora and 65 on Studio. Required owner action:

1. approve and run the existing Frontdoor renewal on Agora and Studio with the
   new routes present;
2. safely reload/restart **only the Frontdoor service** so the new leaf is loaded;
3. verify `jupyter-fpl.myc` and `jupyter-personal.myc` with the published CA.

Do not use `-k` for user-facing validation. No cert or Frontdoor change was made
without that owner approval.

## Code and contract

Branch/worktree `feat/journals-contract-1209` at
`/home/ajmwagar/src/jupyterlab-journals-1209`:

```text
d8a35af journals: enrich Spore manifest actions and point MCP record at FPL ingress
abaabd7 journals: add operations and auth-blocker docs
6fb656c journals: document tested operations, IPC use, and exact auth blockers
e3aa711 journals: add typed WIT, Loam IPC adapter, and MCP projection slice
```

Provider record (updated):
`journals-contract/providers/jupyter.provider.json`
sha256 `ac3f5e583a330ab5e039bf2efa03e3fd533cd52c1a1a66ef3ec5a71af25dd845`.

Actual MCP provider-registry projection after the ingress update:

```text
provider jupyter true
create/open/insert/edit/move/delete/save PASS
stable cell ids ['intro','demo']
list_contains true
open URL https://jupyter-fpl.myc/lab/tree/...
```

The `jupyter` provider is still **not registered** under `/etc/mycelium/mcp`;
the test record remains in the contract directory.

## Owner actions still required

- **Certificate/route owner:** renew explicit SANs and reload only Frontdoor.
- **FPL Auth owner:** `jw`: add `mcp:read,mcp:write`; `jm`: add
  `mcp:read,mcp:write` (prefer resource-scoped journal grants).
- **MCP OAuth/identity owner:** add `jw` to allowed emails, identities, and
  principal policy; add only intended FPL Desktop write authority to `jm`.
- **VFS/ACL owner:** deploy signed editor grant for
  `vfs:desktop/fpl/projects/reactive-devex` to JW/JM; no viewer-only shortcut.
- **Jupyter/kernel owner:** map shared FPL storage to per-principal kernels, or
  provide a reviewed multi-user front end; do not share one kernel context.
- **Credential owner:** provision production Geode refs and register the
  existing provider through its normal workflow.
- **Travel/trek owner:** emit the valid `travel` lease label permanently.

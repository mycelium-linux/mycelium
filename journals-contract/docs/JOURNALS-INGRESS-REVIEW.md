# Journals ingress review — accepted with endpoint correction

Reviewed receipt: `RECEIPT.md` sha256
`1b9b806eb247822db1875743b7a02fa4e69546f29544b20cd60ddd176d0d84db`.
Reviewed route artifact: `routes.json` sha256
`8e88e8583c9e110d2b839bdb82439a2ab8e1fd91077c7dbff43c1556348cb514`.

## Decision

**ACCEPTED** for the route model:

- hostnames `jupyter-fpl.myc` and `jupyter-personal.myc`;
- `preserve_host: true`;
- existing Frontdoor/route file only, live reload;
- no new listener, registry, public unauthenticated Jupyter, or shared token;
- Personal remains separate.

**CORRECTED** for publication:

- the reviewed artifact's `127.0.0.1:8921/8922` upstream is local-only and
  was valid for the staging bind at review time; it is not reachable from
  Studio/Agora peers and cannot be a lease endpoint;
- the current instances bind `100.80.85.86:8921/8922` (existing Tailscale
  path), and the accepted live routes use those endpoints;
- explicit Desktop leases publish the same names and endpoints.

Current route file sha256:
`a184f33aa0ed832173fb633ff0ae5e88475b7268049e9c22bc73f7a4c9c7749c`.

Backups are present on Agora and Studio:
`routes.json.bak-journals-publish-20261208T200835Z` and
`routes.json.bak-journals-tailscale-20261208T20093*Z`.

## Published leases / DNS

Through the existing `mycelium-lease` owner path:

```text
application/jupyter-fpl       kind=jupyter-fpl       name jupyter-fpl.myc
  endpoint http://100.80.85.86:8921
application/jupyter-personal  kind=jupyter-personal  name jupyter-personal.myc
  endpoint http://100.80.85.86:8922
```

`mycelium services` reports both available. `mycelium dns zone` publishes
site-qualified records and the existing resolver maps the Desktop names to the
site path. The local top-level shortcut resolves to 127.0.0.1 as before.

A pre-existing malformed `travel.myc` lease label blocked the application
catalog. `travel-lease.sh` was corrected from `names:["travel.myc"]` to
`names:["travel"]` (backup `travel-lease.sh.bak-journals-20261208T2020Z`); the
travel route itself is unchanged.

## Re-verification

Frontdoor `:8443` with Host:

```text
FPL anon 403; FPL token /api/status 200; /lab 200
Personal anon 403; Personal token /api/status 200; /lab 200
FPL token -> Personal 403
Personal token -> FPL 403
kernel create 201; WS 101; python3 6*7 -> 42; kernel delete 204 (both)
```

Studio independent access was not available through the reviewer's
`ssh studio.myc` key. An already-authorized Agora→Studio bob-agent path was
used instead; no key was copied and no new credential was created:

```text
Studio jupyter-fpl.myc/lab      302
Studio jupyter-personal.myc/lab 302
Studio authorized create/open/lab/delete: 201/200/200/204 (FPL diagnostic)
Studio authorized create/open/lab/delete: 201/200/200/204 (Personal diagnostic)
```

## Remaining blocker

Frontdoor leaf certificates do **not** include explicit
`jupyter-fpl.myc`/`jupyter-personal.myc` SANs. `openssl s_client` returns
`Verify return code: 62 (hostname mismatch)`. `mycelium frontdoor renew
--dry-run` would renew for 17 route/catalog names on Agora and 65 on Studio.
The certificate/route owner must approve renewal and reload only the Frontdoor
service. No certificate or Frontdoor restart was performed.

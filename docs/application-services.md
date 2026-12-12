# Application-owned service leases

Mycelium observes an optional `application-services.json` file in its home directory
during the existing scan. The application owns the file and service lifecycle;
Mycelium owns observation, topology provenance and gossip. No application protocol
adapter, proxy or permission issuer is introduced into Mycelium.

The document uses `fpl-resource-observation::ServiceCatalog` schema version 1.
Each observation must name the local mesh node as its provenance observer. An
optional `node_id` attribute must agree. Original observation/expiry timestamps
are preserved, with positive TTL at most 300 seconds. Expired entries disappear;
scanning never renews them. IDs must be unique and bounded. The file is limited to
64 KiB, 128 observations and 8 KiB per observation.

Endpoints may use HTTP, HTTPS, TCP, QUIC or Iroh schemes. Credentials, queries and
fragments are rejected. Loopback addresses remain loopback addresses, not guessed
remote routes. Applications must keep credentials and secrets out of attributes:
these observations are inventory metadata carried to mesh peers, not secret storage.

## Names

A service asks for names with `value.names`: one to eight DNS labels (lowercase,
1-63 characters, no dot, no leading or trailing hyphen), unique within the document.
A manifest declares the default labels; install writes them into the lease. The label
is a request, not an address: the zone composes it into `label.suffix` when it
publishes the catalog, so a lease can never claim a name in another zone.

The zone's `service_aliases` table (written with the resolver settings) overrides a
declared label for that kind, which is how a desktop renames a service it installed
without editing the owner's lease. The daemon publishes composed names in
`mycelium services --json`; DNS and the frontdoor both read them, so a name never
resolves without routing and never routes without resolving.

Conflicts are not resolved silently:

- Two leases in one document claiming one label is an error; the document is
  rejected as a whole.
- Two fresh leases on one node publishing one name is an error at the shared naming
  rule; the consumer reports it and keeps its other names.
- The same name on different nodes is the anycast case, not a conflict: each node
  answers `label.host.suffix`, and the zone names one apex observer for `label.suffix`.

## Zone addresses

Node names come in two shapes from one peer observation:

- `node.site.suffix` carries every publishable address: the path into that site
  (LAN, WireGuard mesh, Tailscale).
- `node.suffix` is the flat identity name and carries **AAAA only**: the address
  the node answers at from anywhere. IPv4 is a path, not an identity, so a flat
  IPv4 answer would name a route that only exists inside one site.

`mycelium_dns_policy::peers::host_records` is the only place the daemon's peer
view becomes records. The dnsmasq resolver and `mycelium dns zone` both call it
with the installed policy (suffix, admitted sites, reachable scopes, freshness,
delegations), so the preview and the live zone are the same record set, not
merely the same rules:

```console
$ mycelium dns zone --zone all --json      # == mycelium-dns-resolver plan records
$ dig +short @<resolver> pris.myc AAAA
fd7a:115c:a1e0::f034:8254
```

`publishable_address` decides which addresses a name may carry: the overlay's own
ULA space always publishes, everything else only inside a scope the installed
policy declares reachable (`reachable_prefixes`). `mycelium dns zone --reachable
CIDR...` previews an ad-hoc scope on a host with no installed resolver.

A localhost-only resolver keeps its local-gateway bootstrap (`address=/.myc/127.0.0.1`
for unknown names), but every published name that has no IPv4 address of its own
gets a more specific `local=/<name>/` in front of it. Without that, an A query for
an AAAA-only flat name would inherit `127.0.0.1` and a client would reach the local
host instead of the node.

A service name resolves to the address of the host record it is projected onto,
not an address of its own (`project_service_records`). Services project onto site
records only: a flat service name would collide across sites, and a service is an
entrance into one site.

## Metrics discovery

A Spore that grants `soil:metrics` already gets `GET /metrics` from its host. The
lease publisher reads that grant from `spore.toml` and adds the same capability to
the lease, plus `metrics=prometheus` and the gateway's `/healthz`/`/readyz` paths.
This is detection of an existing WIT grant, not a second metrics registry and not
a guess from a listening port.

Only leases that explicitly hold `soil:metrics` and name the `prometheus` dialect
become scrape targets. The observation catalog is then projected into Prometheus
file-SD shape, with one group per HTTP(S) endpoint (including an iroh-tun overlay
address) and labels for the service, node, kind, endpoint, capability and probes:

```console
$ mycelium-lease targets --tag soil:metrics > /etc/prometheus/file_sd/mycelium.json
[
  {
    "targets": ["[fd7a:115c:a1e0::1234]:9100"],
    "labels": {
      "__metrics_path__": "/metrics",
      "__scheme__": "http",
      "healthz": "/healthz",
      "kind": "health-smoke",
      "node": "pris.fpl.myc",
      "service": "health-smoke.pris.fpl.myc"
    }
  }
]
```

The frontdoor treats the same HTTP endpoint as an ordinary catalog candidate; an
endpoint over the iroh-tun overlay needs no separate route registry. Expiry,
ownership and renewal stay in the lease catalog, so Prometheus drops a target when
the lease stops renewing rather than when a hand-maintained list is edited.

## Storage capability metrics

A durable-storage owner publishes one ordinary application lease with the
existing `mycelium-lease` command. It opts into the same `soil:metrics`
capability as any other service; the frontdoor projects the lease's capacity
attributes on its existing metrics endpoint. There is no storage registry,
separate scrape config, or new grant.

```console
mycelium-lease publish --node-id "$NODE_ID" --kind storage \
  --endpoint "http://$STORAGE_HOST:$PORT" \
  --label storage --capability soil:metrics --metrics prometheus \
  --attribute storage_kind=nas \
  --attribute storage_site=studio \
  --attribute storage_failure_domain=rack-a \
  --attribute storage_total_bytes=1000000 \
  --attribute storage_free_bytes=600000 \
  --attribute storage_reserved_bytes=100000 \
  --attribute storage_health=healthy \
  --attribute storage_mounted_identity=fs:nas-a \
  --attribute storage_last_scrub_ms=1700000000000 \
  --attribute storage_pin_eligible=true
```

`storage_kind` is `nas`, `raid`, `local_disk`, or `object_store`; `storage_health`
is `healthy`, `degraded`, `full`, or `offline`. `storage_reserved_bytes`,
`storage_mounted_identity`, `storage_last_scrub_ms`, and
`storage_pin_eligible` are optional. A lease without the `soil:metrics`
capability, a missing capacity field, a non-positive total, or free/reserved
bytes larger than total is omitted rather than rendered as a zero.

The metrics are served by the frontdoor that already observes the service
catalog, at its existing endpoint:

```text
GET /.mycelium/metrics          # https://127.0.0.1:8443/.mycelium/metrics locally
```

Exact series (all gauges, labels `service_id,node,site,kind,failure_domain,health,mounted_identity`):

```text
mycelium_storage_capability_info                 1
mycelium_storage_up                              1 for healthy/degraded, else 0
mycelium_storage_capacity_bytes                  total bytes
mycelium_storage_free_bytes                      free bytes
mycelium_storage_reserved_bytes                  reserved bytes
mycelium_storage_headroom_bytes                  free - reserved
mycelium_storage_pin_eligible                    1/0
mycelium_storage_last_scrub_timestamp_seconds    emitted only when observed
```

The frontdoor does not choose a replica or alter a storage policy; it only
renders what a fresh lease publishes.

## Manual runbook

1. Have the local application atomically publish the shared catalog to its dedicated
   owner file, using private permissions and the canonical local node identity.
2. Run the normal Mycelium scan. Malformed, future-dated, wrong-owner or oversized
   documents produce a scan warning rather than a partial application catalog.
3. Inspect the service catalog for the application's kind, owner and original expiry.
   Observations use the existing topology advertisement and signed gossip path.
4. Renew leases in the application, not in Mycelium. Remove the owner file to disable
   future observation. Existing gossiped leases expire at their original timestamps;
   file removal is not immediate distributed revocation.

Consumers must enforce their own access policy. A service lease is availability
evidence, not an ACL, and a secure gateway does not secure a native LAN device.

## Verification

`cargo check -p myceliumd --tests`, then `cargo test -p myceliumd local_services`.
Tests cover bounds, credentials, identity, expiry, duplicate IDs, name labels and
conflicts, topology round-trip and service projection. An ignored interop test consumes an actual Unibus-exported
document via `FPL_TEST_OWNER_CATALOG_FILE`; it requires that fixture explicitly and
does not add a Unibus dependency to Mycelium.

# The daemon-owned L3 tunnel

`iroh-tun` is a userspace IP-over-iroh tunnel: one IP packet per QUIC datagram,
identity is an iroh endpoint id, and routes are learned from the service catalog.
The process is small and stateless; **myceliumd owns it**.

For the Alpine/OpenRC image contract, including enrollment-before-tunnel and
routing-isolation requirements, see
[alpine-fleet-access.md](alpine-fleet-access.md).

Registration is a daemon responsibility, not a client one. The catalog and the
observation lease are both daemon state. A client that registers itself leaves a
stale observation until its TTL when it crashes, and the node then looks alive
while routing nowhere. So the daemon keeps the key, spawns the child, restarts
it, and publishes an observation that expires on its own if the daemon stops.

## The split

| the daemon owns | the child owns |
|---|---|
| identity (key file), claimed overlay prefixes | the route table it actually learned |
| the process lifetime and its restart policy | the tun device and the iroh endpoint |
| the published observation and its expiry | the catalog beat and its failure count |

Nothing is published unless both agree. The daemon's claim is a function of
(config, child alive, status fresh); the child's evidence is the status document
it writes every beat. A wedged child disappears from the catalog instead of
lingering as a route to nowhere.

## Files

| path | what |
|---|---|
| `~/.mycelium/iroh-tun.json` | config; the file's existence is the enable switch |
| `~/.mycelium/iroh-tun.key` | 64 hex characters, 0600, created on first enable |
| `~/.mycelium/iroh-tun-status.json` | the child's own report, rewritten every beat |
| `~/.mycelium/iroh-tun.log` | child stdout/stderr; the last line is the exit reason |

Config is re-read on every supervisor tick, so `mycelium iroh-tun config --write`
takes effect without restarting the daemon. A config that cannot be parsed stops
the tunnel and is reported by `doctor`; running a tunnel the file contradicts
would be worse than being down.

```json
{
  "tun": "utun220",
  "mtu": 1280,
  "overlay": ["fd7a:115c:a1f0:0:5aab:28ee:ebe3:a67f/128"],
  "refresh_secs": 15,
  "listen": "192.0.2.10:4400"
}
```

`overlay` is the identity address this node answers for, normally the `/128`
derived by `mycelium iroh-tun address`. It is not a subnet to assign to the
interface: a site subnet belongs in the learned route table, where the child
installs it as a route to the tunnel rather than treating every address in it
as local.

Set `"external": true` when a root-owned LaunchDaemon or systemd unit runs
the child. In that mode this daemon still owns the key and publishes the
observation, but it never spawns or reaps a child; it reads the fresh status
document the privileged child writes. The installer uses this mode on macOS
and Linux. `status` can point at a root-owned runtime directory so a
user-created symlink cannot redirect a root write.

`overlay` is what this node answers for, as peers see it: prefixes are masked,
deduplicated and sorted, and a default route (`0.0.0.0/0`) is refused because a
claim about every address is not a claim about one node. Empty is legal — a
client-only node reaches the overlay and advertises nothing, which is how the
first node in a fleet bootstraps.

`binary` and `mycelium_binary` default to siblings of the daemon binary, then to
`PATH`. The child needs the `mycelium` CLI to read the catalog: without it the
child exits at startup with the reason in the log, rather than running blind.

## What peers see

One observation, kind `iroh-tun`, published through the same signed topology
gossip as every other service:

```json
{
  "kind": "iroh-tun",
  "endpoints": ["iroh://<endpoint-id>"],
  "protocols": ["quic"],
  "attributes": {
    "node_id": "neo",
    "endpoint_id": "<endpoint-id>",
    "overlay": "10.42.0.0/24,192.168.10.0/24",
    "tun": "utun220",
    "mtu": "1280",
    "routes": "2",
    "refresh_failures": "0",
    "addresses": "192.0.2.10:4400"
  }
}
```

`addresses` is only ever a specific socket address; a wildcard bind is not a
hint and is omitted. Consumers build `prefix -> endpoint id` routes from
`attributes.overlay`; `iroh-tun` itself reads exactly this shape from
`mycelium services --json`.

The lease is 60 seconds and is renewed every 30. A daemon that stops renewing
stops being on the overlay, and peers drop the route without a retraction.

## Runbook

```bash
mycelium iroh-tun config --tun utun220 --overlay 10.42.0.0/24 --write
mycelium iroh-tun status          # identity, what it claims, what it learned
mycelium doctor                   # is the kind published; does the tunnel route
mycelium doctor --fix             # bounce a configured tunnel that is not working
```

### Root-owned service

A normal user cannot create a utun on macOS. The installer therefore writes
`external: true` and installs a root-owned service (see
[docs/install.md](install.md)):

- the user daemon keeps the key, computes the endpoint id, and publishes the
  `iroh-tun` observation;
- root runs the child with the key and the same status path;
- root executes root-owned copies of `mycelium` and `iroh-tun`, never a binary
  from the user's home;
- the status file lives under `/var/run/mycelium` (macOS) or `/run/mycelium`
  (Linux), owned by root.

This is not the narrow fd-passing helper described below, but it removes the
user-level EPERM without running the whole daemon as root.

`doctor` asks two questions that `ifconfig` cannot answer: whether the local node
publishes the `iroh-tun` kind, and whether the tunnel has learned at least one
peer prefix. A device that exists with no peers looks identical to a healthy one
from the outside. "No peers yet" is a warning, not a failure: the first node on
an overlay has nobody to learn from and has to run before a second node can
exist.

## Kernel routes

The child is also the route-table owner. On every catalog refresh it adds newly
learned prefixes to the host and removes prefixes that left the catalog:

- macOS: `route -n add -inet|-inet6 <prefix> -interface <tun>`
- Linux: `ip -4|-6 route replace <prefix> dev <tun>`

It only removes routes it added, so a hand-written route on the same interface
survives a restart. A clean shutdown (SIGTERM or Ctrl-C) removes the table; a
killed process leaves routes behind, and the next start removes the prefixes
recorded in the previous status document before installing the fresh set. A
prefix the kernel refuses is reported in `kernel_error` and is absent from
`kernel_routes`; the tunnel then has a learned route it cannot actually carry.

`mycelium iroh-tun status` shows both counts, and `doctor` fails when a learned
prefix never reached the kernel. The installer assigns only the identity
`/128` to the interface. Do not assign a whole subnet there: that makes the
kernel treat every address in it as local and defeats peer routing.

The child still refuses oversize packets with a checksummed ICMP
fragmentation-needed notice and drops any packet whose source does not match a
prefix owned by the sending peer; both have unit tests in `iroh-tun`.

## Not yet implemented

- **Narrow privilege split.** The root service holds the tun fd and runs the
  whole child as root. A small helper that owns only the device and passes its
  fd remains the intended shape.

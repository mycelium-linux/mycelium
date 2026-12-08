# mycelium-service-lease

Publishes owner-scoped application service leases into the catalog `myceliumd`
reads, and now carries the bounded placement-claim primitive used by the Swiss
Watch fleet-recovery lane.

## Placement claims

`placement::Store` stores one placement observation per resource in the same
`application-services.json` catalog as service leases. It does **not** create a
second registry.

```rust
let store = placement::Store::new(home, verified_node_id);
let claim = placement::Claim {
    resource: "worker/one".into(),
    owner: verified_owner_from_fpl_auth.into(),
    epoch: 7,
    endpoint: "iroh://worker-one".into(),
    ttl_secs: 60,
};
store.claim(&claim)?;
store.check("worker/one", owner, 7)?;
store.with_current_claim("worker/one", owner, 7, || {
    // checkpoint pointer + committed side effect while the authority lock is held
    Ok(())
})?;
```

Semantics:

- the caller supplies the owner from verified FPL Auth/Mycelium identity; this
  crate never invents or elevates an identity;
- `epoch` must increase; a stale owner/epoch is refused;
- a live claim held by another owner is refused (`AlreadyExists`);
- expiry and revocation fail closed;
- a same-owner/same-epoch retry is idempotent while the claim is live;
- the withdrawn observation retains its epoch so an old worker cannot reclaim it;
- `with_current_claim` checks the exact owner/epoch under the authority lock and
  runs the checkpoint/commit closure before releasing it;
- a locked/unavailable authority returns an error rather than writing a lost
  update.

This is a **single-host authoritative transaction lock** over the existing
Mycelium owner-lease file. It is not distributed consensus and must not be
described as distributed CAS. A deployment that needs multi-host atomicity still
requires the Loam/Mycelium placement-epoch service (`mycelium-uasn`/`mycelium-xqfh`).

## Tests

```sh
cargo test -p mycelium-service-lease --lib
```

The test suite covers concurrent claims, stale-owner fencing at the side-effect
sink, expiry, revocation, idempotent crash retry, and the existing service-lease
publication/withdrawal contracts.

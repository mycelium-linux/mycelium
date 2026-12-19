# Runtime artifact admission — first native contract slice

Status: bounded daemon contract implemented with fixture-only tests; **sealed
execution and Soil Records CAS wiring are specifications, not implemented
claims.**

## Implemented native slice

`myceliumd::runtime_admission` defines the daemon-owned admission decision:

```json
{
  "schema": "mycelium.verified-artifact/1",
  "release_version": "0.2.31",
  "channel": "canary",
  "target": "x86_64-unknown-linux-gnu",
  "artifact_digest": "<64-hex sha256>",
  "artifact_size": 58558840,
  "signer": "<64-hex ed25519 public key>",
  "authority_source": "root|delegation|legacy",
  "delegation_id": "optional-delegation-id",
  "activation_epoch": 1
}
```

`Mesh::admit_verified_artifact(release, artifact_bytes, ActivationEpoch)`
performs the decision using only the daemon's boot-loaded policy:

- Reuses the existing signed update path: `ReleaseManifest::verify` and exact
  artifact size plus `sha256` digest match.
- Reuses the existing `AuthorityResolver::release` path: configured authority
  roots, active signed/revoked `release.publish` delegations, and legacy
  release trust keys loaded by the daemon at boot.
- Has **no caller-supplied trust-key parameter, CLI flag, or environment
  override** for runtime admission. Callers cannot substitute a trust root for
  this decision.
- Returns a typed `VerifiedArtifactIdentity` whose fields are private and whose
  serialization is produced only after signature, authority, size, digest, and
  nonzero `ActivationEpoch` checks pass. The identity is bound to the exact
  digest, size, signer, trust path, release coordinates, and activation epoch.

No grants, signing keys, delegation records, production daemon routes, or
SQLite/Records state are added or changed by this slice. Tests are fixture-only
(in-memory signing keys, manifests, and bytes), including empty trust roots,
untrusted signers, delegated/revoked authority, malformed/tampered manifests,
tampered artifact bytes/size, and nonzero activation epoch.

## Not yet implemented: Loam sealed execution integration

`VerifiedArtifactIdentity` proves what the daemon verified; it does not seal a
process identity. A Loam integration must preserve that distinction until the
native execution boundary below is implemented and tested:

1. Loam obtains the identity from the daemon's native boundary (or a trusted
   sibling library call backed by the same daemon policy); it must not accept
   trust keys from a Spore, CLI flag, or guest environment.
2. Loam opens the content-addressed artifact by the signed digest using a
   no-symlink, relative-path-rejecting descriptor; it verifies the opened
   descriptor's size and digest against the identity and executes that same
   descriptor (or an immutable root-owned sealed copy/handle such as
   `fexecve`/`execveat`/memfd) rather than re-opening a mutable path.
3. Loam binds the active execution to a monotonic activation epoch/generation
   from its own activation state. A successful activation records the identity
   digest and epoch; a stale epoch or digest mismatch is refused before
   replacement or rollback. Path replacement, TOCTOU changes between
   verification and execution, and caller-supplied trust roots must fail
   closed.
4. Loam's existing publisher/activation primitives remain the host-owned
   trust boundary; Fab may build artifacts but is not a runtime trust-root
   source. No new root/key is introduced by this contract.

Until Loam implements and adversarially tests that sealed execution path, the
system must not claim process-level sealing, path-race resistance, or
end-to-end artifact activation security.

## Not yet implemented: Soil Records CAS consumer contract

A native Soil/Director consumer of `VerifiedArtifactIdentity` must use the
existing `soil:records/compare-and-swap` capability over its existing
book/collection namespace, not direct SQLite or a new grant:

- Read the current activation record and its `Version { revision, origin }`.
- Compare-and-swap an activation record whose body contains the schema
  `mycelium.verified-artifact/1`, `artifact_digest`, `artifact_size`,
  `activation_epoch`, and the existing pause/activation fields.
- Require the current expected revision/origin to match; on conflict re-read
  and re-evaluate rather than overwrite. Reject a stale epoch (`activation_epoch`
  or pause epoch below the durable floor) and preserve operator pause.
- Treat the daemon identity as an admission receipt only; CAS commits the
  recorded activation state, while Loam's sealed execution boundary is still
  required before claiming the bytes are what is executing.

This first slice specifies that consumer contract but does not add a Soil
harness or Loam execution change.

# Fleet sync recovery — desired config and migration

This captures the 2026-12-06 Neo/Studio/Agora FPL recovery as reviewable desired
state, not host drift. It is a **config migration**, not a new updater and not a
binary installer. The signed release/OTA still owns artifact delivery; this
directory owns the exact config, invariants, activation order and rollback.

## Scope

- FPL Records audience `unibus:fpl-marbles`, book `fpl/avery/marbles`.
- Existing `soil-sync` service; no new daemon, feed, trust root, store or updater.
- `soil-sync` release must contain `trust_files` + one-permit-per-peer
  (`VerifierSet`). The 2026-11-08 installed binary does not.
- No broad grants. Trust documents are the signed pairings already verified:
  - `records.neo.fpl` `iroh:090479a0…` ↔ `records.studio.fpl` `iroh:755192bd…`
    (grant_id `fpl-neo`, scope `c359807e…`);
  - `records.studio.fpl` ↔ `records.agora.fpl` `iroh:42eb6a65…`
    (grant_id `fpl-marbles`, scope `5cfdf7a5…`).
- Personal `soil-records` is intentionally not changed here: its grant
  `not_after=1796476420` is expired and must be renewed by the identity owner.

## Why the emergency config differed

1. Neo FPL pointed at a trust document whose `grant_id` was `fpl-marbles`, while
   Studio's verifier expected `fpl-neo`; the assertion `jti` matched neither.
2. Studio's installed `soil-sync` held one permit, so adding Neo's trust to
   `trust_files` had no effect until the release binary was installed.
3. Agora ran `soil-sync serve`; local writes queued to `outbox` but no outbox
   sender drained them. It now runs the same config under `soil-sync run`.
4. Neo personal/FPL shared a bind port occupied by an SSH tunnel; FPL is 18797,
   personal is 18798.
5. Fixed 5 s anti-entropy caused unnecessary sessions; FPL is 60 s / 2 s push,
   personal is 300 s / 30 s push.

## Files

- `desired/trust/` — exact signed FPL trust documents.
- `desired/{neo,studio,agora}/` — exact desired config and service units.
- `migrations/20261206-fpl-trust-storm.json` — destinations, modes, activation,
  invariants.
- `apply.py` — atomic config migration with backup/restore; defaults to dry-run,
  never touches `outbox`, `sync_peers`, `meta`, Records rows, cursors or CAS.
- `verify_trust.py` — endpoint/permit/validity check; Ed25519 verification when
  `cryptography` is available.
- `release-candidate.json` — artifact digests/blockers for the OTA owner.

## Rollout (OTA owner)

1. Build and sign `soil-sync` from source commit `38e9795` for the target.
2. Verify the candidate digest and signed release manifest, then stage artifact
   in the existing release/package channel. No ad hoc binary copy.
3. Validate mixed version: old `soil-sync` to new for one link; cursors/outbox
   unchanged; `trust_documents` count and endpoint IDs match.
4. Apply one role at a time with 0–30 s jitter:
   - Studio: add Neo trust file, publish; then restart `dev.fungos.fpl-sync`.
   - Neo: correct trust document, bind 18797, install supervisor; keep personal
     on 18798.
   - Agora: change only `serve`→`run` and 60 s/2 s; restart existing unit.
5. After each role: compare key/revision/tombstone/body digest on all three
   nodes; outbox counts must not grow; 60 s quiet with no reconnect errors.
6. Roll back only by restoring the backup manifest and prior signed artifact.

No step resets an outbox, cursor, revision, tombstone, or CAS object.

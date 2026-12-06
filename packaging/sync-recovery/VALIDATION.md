# Validation receipt — 2026-12-06

## Trust and permit

`verify_trust.py --require-signature` PASS for:

- Neo/Studio `fpl-neo`: signer `ae0cb050…`, permit scope `c359807e…`,
  `records.neo.fpl` / `iroh:090479a0…` ↔ `records.studio.fpl` /
  `iroh:755192bd…`, records-only kinds, 16 MiB, window
  1796532710..1799000000.
- Studio/Agora `fpl-marbles`: signer `ae0cb050…`, permit scope `5cfdf7a5…`,
  `records.studio.fpl` / `iroh:755192bd…` ↔ `records.agora.fpl` /
  `iroh:42eb6a65…`, records-only kinds, 16 MiB.

The rejected Neo document used `grant_id=fpl-marbles`; its assertion `jti` did
not match Studio's `fpl-neo` verifier. The corrected document matches the signed
permit. No verifier was disabled and no scope was widened.

## Config migration

Dry-run against each live host:

- Studio: both desired files `same`; `outbox`, `sync_peers`, `meta` unchanged.
- Neo: all four desired files `same`; `outbox`, `sync_peers`, `meta` unchanged.
- Agora: all three desired files `same`; `outbox`, `sync_peers`, `meta` unchanged.

A temporary home write/backup/restore exercised `apply.py`; restore returned the
backup file. The migration script never writes the Records DB or VFS CAS.

## Live mixed-version proof

At the post-recovery quiet check:

- Studio/Neo run `soil-sync` 95e42e3e… (trust_files); Agora still runs old
  6fff6073… in the legacy-compatible path.
- All three nodes: `fpl/avery/marbles` count 10583, deleted 13,
  key/revision/tombstone sha256 `daceb8b1d0dba3a782c924ad20cbbec0279d83ea3b01c34d62c072aec519accf`,
  body sha256 `e7ce0d8d953ad8b33892401c15519986fc6f19a28a157f7c2c12648aa05a049c`.
- Outbox: Studio 0, Agora 0, Neo 4 (personal only; expired grant).
- FPL CPU settled to 0.0 % on Studio/Neo and 0.8 % on Agora with 60 s polling.
- No `session parameters exceed signed service permit` after the corrected
  trust document was loaded; the old error lines are historical.

## Historical queue reconciliation

- Neo→Studio FPL: all 27 `op_id`s present in Studio `ops`; 27 queue rows acked.
- Studio→Agora FPL: all 30 `op_id`s present in Agora `ops`; 30 rows acked.
- Agora→Studio FPL: all 1,330 `op_id`s present in Studio `ops`; 1,330 rows acked.
- 40 missing `migration-20261128` records delta-applied from Studio (71 KB ops).
- 3 differing projections: 2 equal-HLC resolved by origin tie-break; 1
  `transmog-42sz` HLC-scale conflict kept Neo/Agora under the existing numeric
  policy. All op history retained.

## Rollback

Full DB backups: Neo 279 MB before outbox ack; Studio 433 MB before the
`transmog` policy repair. Config backups are created by `apply.py`; live host
backups use `.bak-fleet-recovery-*` and `.bak-fleet-tune-*`. Restoring any
config and re-running the prior signed artifact is the rollback; no outbox or
cursor reset is required.

## Remaining blockers

- No authorized release/package signing key on this host; `release-candidate.json`
  and `package-plan.json` are unsigned inputs to the OTA owner.
- VFS artifacts 5876e…/14a673…/5b5805… and Records 8df691…/7d853c…/9d2c05…
  remain mixed; a unified signed VFS/Records set is required.
- Personal `soil-records` grant `not_after=1796476420` is expired; 4 ops retained.
- macOS launchd is not represented by `software-services.json`; the OTA/lifecycle
  owner must own activation there.

## Canonical candidate build

Built from canonical `mycelium-linux/loam` commit `13ecf6e`
(`feat/records-sync-retry`, which contains `trust_files`/`VerifierSet`):

- Linux x86_64: `8bb5f86db18c9fa54ce568a4cab688c73a5aab688bbe751a115e4882f7c7c748` (25,957,360 B).
- macOS arm64: `b2362a367889b3358937e0d9b9c6c6d89ceac07d7433733cde708bf1e40cbdc1` (17,639,056 B).
- `soil-sync-host` tests: 6 library + 7 binary, PASS.
- Live mixed-version proof used the earlier 95e42 Mac build and the old Agora
  6fff build; the canonical candidates were not activated because each
  production endpoint key is single-owner and already held by the running
  service. QEMU/mixed-version activation of the canonical candidates remains
  the OTA owner's gate.

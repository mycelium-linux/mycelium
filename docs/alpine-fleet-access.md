# Alpine fleet-managed Unix identity, SSH access and default iroh-tun

Status: **proposed implementation contract for founder review. Planning/contract only; no live config change.**

This is the repository form of the VFS ADR
`fpl/architecture/decisions/ADR-2026-12-05-alpine-fleet-unix-ssh-iroh.md`
(`blake3:15c359adf34a6dd6fea7bffecf24660a1a2dbd8ae1a3f90551564efed0701518`).
It reuses the signed authority model; it is not a second identity or ACL spec.
Date: 2026-12-05
Epic: `mycelium-7d68`
Tasks: `mycelium-ygdx` (fleet UID/GID mapping), `mycelium-5vds` (owner-approved SSH), `mycelium-3rba` (OpenRC/enrollment/iroh-tun)
Reused existing: `mycelium-29bf` (stable UID/GID, disable-only host lifecycle; repo-local book), `mycelium-msdx` (SSH renewal pulse), `mycelium-nj77`/`mycelium-6qrj` (iroh-tun routes/address/source auth; repo-local book).

## 1. Audit evidence (verified)

| Area | Evidence | What it does today |
|---|---|---|
| Signed Unix identity | `crates/mycelium-peer-protocol/src/lib.rs` `AccessStatement::Grant`; `UnixId` | Grant carries `unix_users` and authority-signed `unix_ids` map. Hosts use signed numbers; no local allocator authority. |
| Host lifecycle | `crates/mycelium-cli/src/host_accounts.rs` | Creates an account with the signed UID/GID, locks password, disables on removal, refuses renumbering/adopting an existing account without signed IDs. |
| Host enforcement | `crates/mycelium-cli/src/host_access.rs` | Recomputes signed grants/authority/revocations; range-checks IDs; detects duplicate UID/GID across all grants; rejects root; `sudo` is bounded `NOTAFTER`; no implicit root. |
| Local allocation ledger | `crates/mycelium-cli/src/unix_ids.rs` | Convenience ledger keyed by user only; not authority, not gossiped, no fleet field. |
| SSH issue/renew | `crates/mycelium-cli/src/ssh_access.rs`, `crates/myceliumd/src/ssh_renewal.rs` | Short-lived OpenSSH certs, role principals, KRL, host bundle, `sshd -t`, no root. Renewal cannot add roles/users/keys or revive expired access. |
| Authority/revocation | `crates/myceliumd/src/authority.rs`, `peer.rs` `access_view` | Signed issuer/revocation/expiry; revocation wins; no daemon `active` flag is trusted for privileged host decisions. |
| iroh-tun | `crates/myceliumd/src/iroh_tun.rs` | Daemon owns key/config/supervision; external root child supported; status freshness gates publication; default route rejected; route counts separate self/peer. |
| Packaged Linux | `packaging/linux/assets/mycelium.service` | systemd unit only; no OpenRC/Alpine unit found. |
| Docs | `docs/host-access-grants.md`, `docs/iroh-tun.md`, `docs/iroh-sync.md`, `docs/native-components.md` | Existing host/SSH/tunnel boundaries; route installation and per-packet source authorization remain gaps (`README`/`docs`). |

No Alpine image-worker source was found in this checkout. The contract below is therefore a design/acceptance contract, not a claim that an image is built or that OpenRC services exist.

## 2. Decisions

### 2.1 Fleet-scoped Unix mapping

The canonical mapping is:

```text
(fleet_id, unix_user) -> { uid, gid }
```

- Derived from a verified active `AccessStatement::Grant` carrying `unix_users` + `unix_ids` and exactly one `fleet:<id>` scope.
- `fleet_id` comes from the fleet contract (`mycelium-9vcg`); no site label, hostname, tailnet or certificate digest is accepted as a fleet ID.
- The mapping is host-local state, not a new authority. The signed grant remains the authority.
- A host stores the mapping root-only (`/var/lib/mycelium/access/fleet-unix-ids.json`, mode 0600) so a returning grant reuses the same UID/GID and a revoked ID is not silently reused.
- The existing local ledger (`~/.mycelium/access/unix-ids.json`) remains a convenience only.

Rules:

1. **Reserved IDs:** reject UID/GID 0, `< policy.unix_id_min`, `65534`, `u32::MAX`, and host policy reserved IDs. Reject reserved names/root.
2. **Host-local collision:** reject an ID already owned by a non-managed passwd/group entry, or another managed user, unless the existing mapping is the same `(fleet,user)`.
3. **Stable mapping:** same `(fleet,user)` must keep the same UID/GID. A changed signed ID is a hard error; explicit migration is required.
4. **Multi-fleet conflict:** the same `unix_user` may appear in multiple fleets only if all active fleets agree on the same UID/GID and host owner policy permits a shared account. Different IDs for the same user across fleets are denied, not silently chosen.
5. **Cross-user collision:** the same UID or GID for different users across fleets is denied.
6. **Revocation:** removes active login/sudo immediately at the serving node; the account is disabled/converted to `nologin`, not deleted or renumbered. The persisted mapping remains until an explicit operator purge.
7. **Legacy:** a grant without `fleet:` scope is single-fleet legacy only. Mixing legacy and multi-fleet grants for the same user is denied unless explicitly migrated.
8. **No implicit transitive grant:** a mapping does not create a role, login, sudo or resource grant beyond the signed grant.

Mapping record (root-only, versioned):

```json
{
  "version": 1,
  "mappings": [
    {
      "fleet": "<fleet_id>",
      "user": "alice",
      "uid": 4000,
      "gid": 4000,
      "first_seen": 1796460000,
      "last_grant_id": "grant-123",
      "state": "active|disabled|retired"
    }
  ]
}
```

No secret, token or private key is stored in this file.

### 2.2 Owner-approved SSH login and sudo

- Login/sudo requires **both** a valid signed grant and host-owner policy (`accepted_roles`, `sudo_roles`), both root-owned. Org eligibility alone cannot grant login or sudo on personal hardware.
- No implicit root: root account is never managed, root login is denied, and no grant creates a UID-0 account.
- Sudo is bounded by `NOTAFTER` no later than the grant expiry; no unconditional sudoers entry.
- Short-lived OpenSSH certificate is the default; existing authorized-key projection is allowed only when the key is explicitly signed into the grant. No password, no shared/default key, no password auth.
- Role-bound certificates must not also carry bare Unix-account principals; host `AuthorizedPrincipalsFile` maps roles to accounts.
- Renewal cannot add roles/users/keys, cannot revive expired access, and remains capped by the signed grant/identity.
- Revocation removes SSH principals, updates KRL, disables the account and removes sudo; already-issued certs are handled by KRL/host refresh, not by claiming access is recalled from a copied key.
- `sshd -t` and a second session probe are required before considering an install complete; rollback restores prior principals/KRL/config.

### 2.3 Default iroh-tun and enrollment-before-tunnel

- The Alpine image ships `iroh-tun` **enabled by default only after successful enrollment**. It must not start with a placeholder, stale or unenrolled identity.
- Boot order:

```text
network -> mycelium-enroll (one-shot) -> verify fleet membership + node cert
        -> myceliumd -> iroh-tun (external root service)
```

- The enrollment step is the existing signed enrollment/first-contact path; no second IdP, daemon or registry.
- Failed/revoked enrollment leaves `iroh-tun` stopped and does not publish a route/lease. A restart after revocation re-checks authority and fails closed.
- The image worker never bakes a node key, enrollment secret, user password or fleet-specific private identity. It installs pinned binaries, root-owned templates, CA trust and OpenRC scripts.
- Root-owned home layout under `/var/lib/mycelium`; status under `/run/mycelium/iroh-tun-status.json`; existing `iroh-tun.json`/key/pki layout is reused, no new config format.

Routing isolation:

- No default route; no LAN subnet advertisement; no DNS override; no IP forwarding; no NAT.
- Only signed fleet/tenant overlay prefixes from the service catalog/observation are installed, via the privileged child.
- Preserve Tailscale and existing host routes; do not remove/rewrite Tailscale routes.
- Route installation and per-packet source authorization remain child responsibilities; `mycelium-nj77`/`mycelium-6qrj` are the existing gaps.
- A stale child status must withdraw publication; a crashed child must not leave a route that looks live.

### 2.4 OpenRC integration contract

Use OpenRC native dependencies, not a bespoke supervisor:

```text
mycelium-enroll   oneshot, before myceliumd/iroh-tun, after network
myceliumd         daemon, needs enrollment evidence
iroh-tun          external root service, needs myceliumd/enrollment
```

Requirements:

- `rc-service` start/stop/restart are idempotent; `rc-update add` is the persistence path.
- `mycelium-enroll` runs once, is re-runnable, and fails loudly with a next step on missing/expired/revoked identity.
- `iroh-tun` does not start when enrollment is absent/invalid/revoked; no placeholder identity.
- Root-owned binaries/config; no world-writable/symlinked privileged paths.
- Keep the previous binary/config for rollback; rollback stops services, restores files, re-validates, restarts, and re-checks routes/status.
- Image worker acceptance runs in a disposable Alpine VM; no live host/router/switch change.
- Preserve Tailscale; do not edit Tailscale config, routes or DNS from the image worker.

## 3. Negative tests required

- No enrollment / expired / revoked / wrong fleet -> no `iroh-tun`, no route, no lease.
- Same `(fleet,user)` changed UID/GID -> deny.
- Same user across fleets with different IDs -> deny.
- Same UID/GID for different users -> deny.
- Reserved/system/root ID or existing non-managed account -> deny.
- Revocation disables login/sudo; home/account retained; no silent UID reuse.
- SSH: password auth denied, root denied, wrong role/audience/issuer/expiry/revocation denied, renewal cannot widen, KRL works.
- Owner policy absent/denies sudo -> login/sudo denied even with a valid grant.
- Route leak: default route, LAN prefix, DNS override, forwarding/NAT, Tailscale route replacement -> rejected.
- Reboot idempotence; wrong/replayed stale identity; rollback restores prior state.

## 4. Open questions / blockers

- Alpine image worker source/repo is not present in this checkout; OpenRC scripts and VM acceptance cannot be implemented here yet.
- Fleet-scoped mapping depends on the fleet/grant contracts (`mycelium-9vcg`, `mycelium-5b24`) and their mixed-version gate.
- `mycelium-nj77`/`mycelium-6qrj` own route installation/source authorization; this ADR does not claim they are implemented.
- `mycelium-29bf` is the existing host lifecycle implementation (PR #25 merged); it is repo-local book work and must be reconciled with the central epic metadata.
- Owner approval semantics need a founder/reviewer decision: is root-owned host policy sufficient, or is a per-owner signed consent record required?
- No production merge/cutover until PR #89/#90 compatibility gates and reliability acceptance gates pass.

## 5. Non-goals

- No LDAP, AD, second ACL, second IdP, shared default keys or passwords.
- No new daemon/service manager; reuse myceliumd/iroh-tun/OpenRC.
- No replacement of Tailscale or site routing.
- No live host/config change in this increment.

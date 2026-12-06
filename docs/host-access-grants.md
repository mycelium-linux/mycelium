# Linux host access from signed grants

`mycelium access host` reconciles local accounts, OpenSSH principals/KRL,
sudoers and PAM **account** authorization from the existing access/authority
records. It does not introduce another identity service or password database.

For the Alpine/OpenRC image contract covering fleet-scoped UID/GID mapping,
owner-approved SSH login/sudo and enrollment-before-tunnel, see
[alpine-fleet-access.md](alpine-fleet-access.md).

## Authority

Root-owned policy selects trusted public authority roots and, during migration,
legacy access issuer keys. The shared `AuthorityResolver` verifies root-signed
delegations. A peer or OIDC identity alone is not a grant issuer. An
`access_publish` delegation is powerful: it authorizes access publication, not
just a particular human's role. Do not give it to ordinary operators.

The privileged reconciler independently checks record signatures, local-time
validity and signed revocations. It ignores the carrier's `active` flags. Root
policy and the executable must be root-owned through every path ancestor, with
no writable directories or symlinks. Never point a root timer at a user's
self-updating binary.

## Policy and runbook

Install the tested Linux binary at a root-owned path such as
`/usr/local/libexec/mycelium-access/mycelium`. Keep the normal peer daemon under
its existing user. Create `/etc/mycelium/access.json`, owned by root, containing:

```json
{
  "version": 1,
  "authority_roots": ["PUBLIC_AUTHORITY_KEY_HEX"],
  "legacy_access_keys": [],
  "accepted_roles": ["network-admin", "home-operator"],
  "sudo_roles": ["network-admin"],
  "ca_public": "/etc/ssh/mycelium/user_ca.pub",
  "unix_id_min": 3000,
  "unix_id_max": 5999,
  "pam_services": ["sshd", "sudo"]
}
```

`unix_id_min`/`unix_id_max` bound the authority-signed UID/GID range this host
accepts. Grants may carry a `unix_ids` map keyed by `unix_users`; the authority
chooses those numbers so every host with shared VFS sees the same owner.
Grant reconciliation refuses to create a new account without a signed ID and
refuses to renumber an existing account whose UID/GID differs. Grants without
`unix_ids` remain readable for migration, but an existing account is only
adopted if it was already in the root-managed set; a missing account cannot be
created from a grant that lacks the signed identity.

Accepted roles are host admission policy; sudo roles must be a subset. Only
the root policy can map an admitted role to unrestricted passwordless sudo.
No grant creates a root account. Existing UID-zero aliases are rejected.

With a recovery SSH session open, run:

```sh
sudo env MYCELIUM_HOME=/home/OPERATOR/.mycelium MYCELIUM_NO_AUTOSTART=1 \
  /usr/local/libexec/mycelium-access/mycelium access host plan \
  --policy /etc/mycelium/access.json
sudo env MYCELIUM_HOME=/home/OPERATOR/.mycelium MYCELIUM_NO_AUTOSTART=1 \
  /usr/local/libexec/mycelium-access/mycelium access host apply \
  --policy /etc/mycelium/access.json --write
```

Verify a new SSH session, `id`, `sudo -n true`, rejection of an ungranted
identity, and `visudo -c` before enabling periodic enforcement:

```sh
sudo env MYCELIUM_HOME=/home/OPERATOR/.mycelium MYCELIUM_NO_AUTOSTART=1 \
  /usr/local/libexec/mycelium-access/mycelium access host install-timer \
  --policy /etc/mycelium/access.json --daemon-home /home/OPERATOR/.mycelium --write
systemctl status mycelium-host-access.timer mycelium-host-access.service
```

## Expiry, failure and recovery

Root-owned `/var/lib/mycelium/access/evidence.json` retains signed grants and
revocations. Daemon outage is reported explicitly; cached evidence still
expires against local time. Omission of a previously observed revocation
cannot resurrect a grant. Applies are serialized with an exclusive file lock.
The timer targets two-minute reconciliation, not instantaneous revocation;
failed enforcement remains a visible failed systemd service. Already-running
sessions/processes are not terminated.

Accounts and homes are retained after revocation. A managed account with no
current grant is disabled, not deleted: its shell moves to `nologin` and its
account expiry is set. A later grant with the same signed UID/GID re-enables the
same account, so VFS ownership and the home survive both revocation and return.
Managed sudo rules are replaced, SSH principals removed and PAM denies
previously managed accounts without current grants. Unmanaged recovery users
and unrelated sudoers rules are not changed; pre-existing unmanaged grants may
independently permit sudo. Account creation uses the signed UID/GID, creates the
matching primary group, and locks passwords on newly created accounts only. The
privileged reconciler passes `--no-accounts` to the SSH bundle so account
lifecycle has one owner; the standalone `host-bundle` command retains its
legacy manifest behavior for migration.

PAM uses the distribution's `pam_exec.so` to call the fixed root bootstrap's
offline `pam-check` account action for `sshd`/`sudo`. Retained signatures,
revocations and current-time validity are rechecked at each account evaluation.
Managed sudo rules have five-minute `NOTAFTER` leases clamped to grant expiry.
Authentication stacks, passwords and password rotation are not
modified. Original PAM stacks are retained as `.mycelium-pre` files. Sudo
candidates are validated before installation. Apply failures are reported;
this is a multi-file reconciliation, not a transaction across Linux account
databases. Keep recovery access until the full apply and verification finish.

For recovery, stop `mycelium-host-access.timer`; restore the affected PAM
stack from its root-owned `.mycelium-pre` backup and use the SSH host-apply
rollback copy if needed. Do not delete user homes or replace trusted issuers
as a troubleshooting shortcut. Certificate renewal and grant lifetime are
separate: renewing a certificate does not extend an expired access grant.

See [signed renewal and worker rollout](ssh-renewal-gossip.md) for automatic
credential renewal, identity-bound principals and the fixed bootstrap's
gossip-delivered worker updates.

The legacy SSH-only timer now refuses user-owned executable/home/policy paths.
Use the host-access timer for a user-run daemon. Existing fleet timers need an
explicit migration; installing this on one host does not replace every timer.

## Qualification

The initial implementation passed all 74 CLI tests, including signature
tampering, untrusted issuers, expiry, revocation ordering, issuer removal and
retained-evidence reauthorization. A disposable Ubuntu 26.04 canary exercised
native account creation, OpenSSH reload, passwordless sudo, PAM denial and
offline enforcement of an actually expired signed grant. Issuer removal denied
access; restoring the issuer restored valid access while the daemon remained
unavailable. User account/home data remained intact.

The Linux helper built on Agora from `54fde4c` plus `3e8d67a` and `342f9bf`
has SHA-256 `5cfb4d7f2d2f79a6ef770e2592a9595410afffd4f549796de00e30d32f55db6a`.
Titan's canary deployment verified a fresh personal SSH session, managed sudo,
preserved local-owner sudo/authorized keys and successful systemd timer apply.
This is a single-host qualification, not a fleet-wide rollout or automatic
grant renewal claim.

## Fleet-scoped grant migration

Active grants may carry a `fleet:<id>` scope. The host records the fleets it
observes, rejects a grant carrying more than one fleet scope, and refuses a
mixed set of legacy (no fleet scope) and fleet-scoped active grants until the
migration is complete. This is fail-closed: an old grant is not silently
interpreted as belonging to a new fleet. The plan exposes the observed fleets
for audit; it does not become a second fleet registry.

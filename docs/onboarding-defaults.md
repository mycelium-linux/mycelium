# Owner onboarding defaults: available by default, consent for what matters

A fresh owner install joins a fleet and can use its own ordinary resources
without walking a component menu. Capability availability is **opt-out**;
sensitive operations are **consent-gated**. This document is the contract the
installer, the CLI, and agents implement. It introduces no new registry: every
state below maps to a mechanism that already exists.

## Four states, never conflated

| State | Question it answers | Where it lives today |
|---|---|---|
| **Installed / available** | Is the component present on this host and healthy? | `mycelium doctor`, component services, `mycelium services --json` |
| **Discoverable** | Can an agent or peer see that this capability exists and what it needs? | `mycelium services --json`, `mycelium resources --json`, published capability names |
| **Authorized** | May *this principal* use it, within what bounds? | Signed authority grants (`mycelium access publish`), Unibus node grants, Soil `manifest ∩ grant ∩ policy` |
| **Sensitive consent** | For this specific sensitive use, did the human say yes just now? | Short-lived, narrowly scoped consent (see below) — not a standing grant |

Installed is not discoverable, discoverable is not authorized, and authorized is
not consent. A prompt or a settings toggle never upgrades one into another.

## Owner default set (on, no menu)

A fresh owner fleet exposes these to the owner principal by default, bounded by
the quotas each mechanism already enforces:

| Capability | Canonical mechanism | Default |
|---|---|---|
| Compute | existing fleet resource publication (`mycelium resources`) and fleet placement policy | available to the owner principal, bounded by the host's published capacity |
| Hardware inventory | resource observation / signed attachments (never use authority) | published to the owner fleet, read-only |
| VFS managed namespace | `fungos-vfs` managed root (projected workspace; never the raw CAS) | owner namespace, quotas on the managed root |
| Spore execution | Soil runtime: manifest ∩ grant ∩ policy, per-Spore budgets | owner can run owner-signed Spores |
| Unibus services | Unibus node grants (zones + namespaced capabilities) | local services visible to the owner principal |
| Iroh connectivity | enrolled peer + `iroh-tun` (activated after trusted enrollment) | on, overlay granted by enrollment |

"Ordinary authorized owner resources" means resources the owner already owns and
that the host already exposes. It does not mean any file, any device, or any
peer.

## Cross-principal and cross-fleet

Sharing with another principal or another fleet is **never implicit**. It
requires an explicit, scoped, signed grant naming the principal (or fleet id),
the capability, the bounds (quota, zone, expiry), and the issuing authority.
There is no wildcard "share everything" default, and installing a provider does
not share it.

## Sensitive operations need consent, not configuration

These require a fresh, narrowly scoped consent for the specific use, presented
with a reason and an expiry:

- camera, microphone, and screen capture;
- destructive or privileged operations (anything requiring root, disk or
  network mutation, service removal);
- sensitive device control (radio pairing, locks, actuators, recording).

Consent is **routable**: the approval is made on any eligible trusted device
belonging to the authorizing principal, not on the host asking for the
capability. The request is carried as a Unibus envelope to devices holding a
`consent.approve` grant; step-up uses WebAuthn/passkey with user verification,
TOTP as a policy-gated fallback, and a device PIN only as local authenticator
unlock. Approvals bind requester, resource, action, scope, audience, expiry and
a single-use nonce; agents cannot self-approve, and credentials are never
forwarded. See [consent-routing.md](consent-routing.md) for the envelope,
binding fields, replay protection, denial/timeout/offline paths, recovery and
the acceptance cases.

Consent rules:

1. Scope is the smallest thing that satisfies the request (one capture session,
   one device, one operation), with a short expiry and immediate revocation.
2. The platform permission is a floor: fungOS never bypasses macOS TCC, Linux
   portals, or Android permission prompts, and never grants what the OS denied.
3. A denial is final for that request. It is not retried behind the user's back,
   and it never becomes a standing grant by accident.
4. The reason and the remediation path are shown every time.

## What is never implicit

- Arbitrary existing host files outside the declared managed namespace.
- Root, or any privileged operation beyond an explicitly granted capability.
- Another principal's resources, another fleet's resources, or a peer's device.
- A consent obtained for one operation reused for another.

## Agent contract (no settings-only dead ends)

An agent must be able to:

1. **Discover** what exists and what it is allowed to use
   (`mycelium services --json`, `mycelium resources --json`, `mycelium doctor`),
   with the four states distinguishable.
2. **Request or enable a permitted provider programmatically** when policy
   already allows it, and say what it did.
3. **Present a narrowly scoped consent request in chat** — capability, scope,
   reason, duration, and a one-line remediation if the user declines or the
   platform denies. If an interactive prompt is unavailable, it must emit the
   exact command the user can run, not a pointer to a settings screen.
4. **Report failure with remediation**: "camera capture needs consent for
   `soil:surface` for 10 minutes: run `mycelium consent grant …` or approve in
   chat", never a silent no-op or a menu the user cannot reach.

## Opt-out persistence

`install.sh` applies owner defaults without prompting. Explicit opt-outs
(`--no-vpn`, `--no-vfs`, `--no-soil`, `--no-bob`, `--no-operator`, or
`--no-geode`) are written to `$MYCELIUM_HOME/install.defaults` (0600) and
re-applied on reinstall and upgrade: an opt-out is never silently re-enabled.
The installer still preserves the existing OS, existing services, and any
component it did not install.

## Test matrix (owner default happy path)

| Test | Expected |
|---|---|
| Fresh owner install with no component flags | all owner defaults on, no capability menu, enrolls with a claim, resources discoverable, no consent prompt for ordinary resources |
| Another principal requests an owner capability | denied unless an explicit scoped grant exists; denial names the missing grant |
| Sensitive operation (camera/mic/screen, destructive, device control) | consent requested with scope + reason; grant works once; revoke takes effect immediately; platform denial is not overridden |
| Opt-out persistence | `--no-vfs` survives reinstall/upgrade; the component is not re-enabled and its services stay absent |
| Existing host state | pre-existing services, files outside the namespace, and root are untouched |

## Status

Installed/discoverable/authorized are implemented by the mechanisms above. A
first-class **consent** verb does not exist yet: today the closest representation
is a short-lived scoped grant. Adding `mycelium consent request|grant|revoke`
(no new store; a bounded, expiring grant plus an audit line) is tracked as a
Marble, as is the end-to-end test of this matrix on a stock OS.

Step-up and trust boundaries reuse existing machinery and have one named gap:
Geode provides TOTP (`geode-otp`) and a software-key passkey connector, but its
own docs mark **relying-party passkey verification** a non-goal — that belongs to
the verifier (`fpl-auth`). A consent decision that claims WebAuthn+UV is therefore
only valid when that verifier confirms it; until it is wired, TOTP or a
device-bound local unlock is the available path, and the gap is tracked as a
Marble rather than papered over.

# Capability posture: available, discoverable, authorized, consented

Owner onboarding is **opt-out**. A fresh owner fleet does not present a menu of
optional components; it comes up with the ordinary owner resources enabled, and
an owner removes what they do not want.

## The four states

| State | Meaning | Who decides |
|---|---|---|
| **Installed / available** | the provider exists on this node (VFS, Soil runtime, Unibus service, iroh endpoint, build offload, operator surface) | installer profile default = **on**; `--no-<component>` turns it off and the opt-out persists in the written config |
| **Discoverable** | the node publishes the capability so the owner's own agents can find it (`mycelium capabilities`, Loam plugin list, service leases, MCP provider manifests) | automatic for installed providers; no separate registry |
| **Authorized** | a canonical grant binds the capability to a principal, device or fleet, with a bounded quota | owner policy by default; a cross-principal or cross-fleet grant must be **explicit and scoped** |
| **Consented** | the specific sensitive operation is permitted *now*, for this target | the place that can show a reason and a remediation, not a settings page |

Discovery and authentication never imply authorization, and authorization never
implies consent for a sensitive action.

## What is opt-out

VPN (iroh-tun), VFS content service + mount, Soil runtime/`fungOS.app`, build
offload, operator surface, DNS resolver and enrollment are all **on** by a
profile default and each has `--no-<component>`. A machine with no terminal gets
those defaults (`resolve_owner_defaults` in `install.sh`) instead of stopping to
ask for flags.

## What is consent, not default

These stay off until someone asks for them in context, because they reach past
the node or past the owner:

- **cross-principal / cross-fleet sharing** — requires an explicit scoped grant
  (fleet id, principal, device, action, quota, expiry); never implied by
  membership, never by discovery;
- **camera / microphone / screen capture** — per capture session, per target;
- **destructive or privileged operations** — delete, revoke, reformat, anything
  requiring root;
- **sensitive device control** — locks, power, firmware, actuators;
- **credential brokering (`--geode`)** — off by default for this reason.

Platform permissions are never bypassed: if the OS denies a device, the answer is
a remediation message, not a retry with more privilege. There is no implicit
access to arbitrary host files and no ambient root.

## Quotas

Every grant carries a bound: node count, VFS namespace prefix, spore cpu/mem
ceiling, Unibus service scope, iroh relay/bandwidth, retention. A grant without a
bound is a defect, not a default.

## What an agent must be able to do in chat

1. **discover** — list capabilities with their state (available / discoverable /
   authorized / needs consent), never a settings-only dead end;
2. **request** — ask the owner to enable a permitted provider programmatically,
   showing the exact grant being requested;
3. **present narrow consent** — one operation, one target, one duration, a
   stated reason, and a remediation line when it is refused;
4. **continue after refusal** — a denial returns the missing state and the next
   legal action, not a silent failure.

## Testing a fresh owner fleet

- owner default happy path: no manual toggles, resources visible and usable;
- unauthorized other-principal denial: a second principal sees `denied`, not an
  empty list;
- consent grant then revoke: the operation works, then stops working;
- opt-out persistence: `--no-vfs` (or removing a provider) survives reinstall.

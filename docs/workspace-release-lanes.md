# Workspace Alpha release lanes

`mycelium-workspace` is the side-by-side launcher/update client for a signed
workspace artifact. It exists because the workspace has two jobs at once:

- the **stable** lane is what a person runs every day;
- the **canary** lane is where a changed build is exercised against the same
  release contract before anyone promotes it.

The lane client is deliberately small. It does not replace `mycelium update`,
`install.sh`, Loam, or the Spore installer. It consumes the same
`ReleaseManifest` / `release-manifests.json` contract as the native updater and
owns only the parts a launcher needs: separate profiles, staging, an atomic
generation switch, a health gate, and rollback.

## Audit of the existing surfaces

| Surface | What exists today | What the lane client reuses | What it does not do |
|---|---|---|---|
| Native updater | `mycelium update status`, `update fetch`, `update apply`, `update policy`, `update auto-run`; Ed25519 signature over the binary digest, pinned in `release-source.json` / `MYCELIUM_RELEASE_KEYS` | `ReleaseManifest::verify`, the same manifest and key policy, the same channel names | It does not change the daemon's system binary, service units, or automatic rollout policy. |
| Packaging / installer | `install.sh` release path; stable keeps `~/.mycelium` + `~/.local`; canary keeps `~/.mycelium-canary` + `~/.local/canary` and a `mycelium-canary` wrapper; system DNS/ingress/tunnel stay with stable | The lane split and the rule that canary never takes system-wide ingress | It does not install or restart system services. |
| Signed releases | `scripts/release.sh` writes `release-manifests.json`, `release-metadata.json`, `SHA256SUMS`; publication requires a release key | The manifest is verified before any archive byte is trusted; the archive checksum is only a transport check | It does not publish releases or sign with a production key. |
| Loam lifecycle | `loam install` stages, verifies, composes, atomically switches, keeps a previous generation, and `loam rollback` exists | Single-owner generation and rollback semantics | A lane is not a Spore; Spore package identity, grants, WIT composition, and `loamd` are unchanged. |
| Shroud lifecycle | Shroud owns VM/floor-plan lifecycle on Batty; it is not an application release channel | Nothing in the lane client | No Shroud service, DHCP, ingress, or VM is touched. |
| VFS / CRDT | VFS is content-addressed and versioned; CRDT records are scoped by document/principal | Separate lane home and cache; the VFS is not a lane-private credential store | The lane client never copies `pki/`, node keys, or shared mutable state into a lane. |

The current macOS workspace client distribution is still blocked on a Developer
ID signing identity, notarization/stapling, and a reproducible Apple Silicon
artifact. `mycelium-workspace` does not claim to be that artifact. It is the
release/update mechanism that a signed client would use; an unsigned local
fixture is labelled as a fixture and is never presented as a downloadable
release.

## Lane layout

The default root is `$MYCELIUM_WORKSPACE_LANES`, or the platform data directory
(`~/Library/Application Support/Mycelium/WorkspaceLanes` on macOS,
`$XDG_DATA_HOME/mycelium/workspace-lanes` elsewhere).

```text
<root>/lanes/stable/
    profile.json          identity: dev.fpl.mycelium.workspace.stable
    home/                 MYCELIUM_HOME; 0700; no credentials copied
    home/release-source.json
    cache/                XDG_CACHE_HOME for the lane
    releases/<version>-<digest12>/
        mycelium
        manifest.json
        source.json
        staged.json
    current -> releases/<...>     atomic pointer
    previous -> releases/<...>    last-known-good
    state.json
    tests/<digest>.json           explicit health receipt
<root>/lanes/canary/...           same shape, different profile id
```

`init` creates the directories and the source file. It refuses to cross
channels: a stable lane cannot accidentally read the canary source. Stable is
read-only unless `--allow-stable` is passed; the normal path is canary first and
a separate, founder-gated promotion.

## Update UX

The launcher follows the same state sequence a person expects from a desktop
app updater:

1. **Check** — read `release-manifests.json`, reject any manifest whose
   signature or signer is not trusted, then select the highest semver for the
   lane's channel and target.
2. **Stage in the background** — download to the lane cache, verify the
   archive's transport checksum and `SHA256SUMS`, extract the binary, and
   verify its size and SHA-256 against the signed manifest. Nothing is visible
   in `releases/` until the whole stage is valid.
3. **Test** — run the candidate's `_self-check` before activation, then run it
   again through `current` after the atomic switch.
4. **Apply** — replace the `current` symlink by rename; replace `previous` with
   the old generation only after the post-switch health check passes.
5. **Fail safely** — a failed pre-check leaves the current generation alone; a
   failed post-check restores the old `current` immediately, records
   `last_error`, and keeps the last-known-good generation.
6. **Rollback** — `rollback --write` health-checks `previous`, switches to it,
   and makes the rejected generation the new `previous` so the rollback itself
   is still reversible.

Run it directly:

```sh
mycelium-workspace init --channel canary --base file:///srv/mycelium/releases \
  --key <64-hex-release-key>

mycelium-workspace update --channel canary --write
mycelium-workspace status --channel canary
mycelium-workspace test --channel canary
mycelium-workspace launch --channel canary -- _self-check
mycelium-workspace rollback --channel canary --write
```

The command prints each check/stage/apply step. `--json` is available on
`status`, `check`, `stage`, `apply`, `rollback`, and `test` for a native
launcher to render progress without scraping log text.

## Promotion

Promotion is not a flag on the canary lane. It requires both:

1. a passing canary `tests/<digest>.json` receipt for the exact active digest;
2. a stable-channel manifest, signed by the release owner, that names the same
   binary digest.

`promote --stable-base ... --stable-key ...` reports eligibility without
changing anything. `promote --write --allow-stable --gate FILE` additionally
requires a gate record naming the same digest and an `approved_by`; the signed
stable manifest remains the authority. No code path promotes a canary release
without that stable publication, and no code path silently moves the stable
lane from a canary check.

## What is deliberately not here

- No unsigned bypass. There is no `--insecure`, no "trust this URL", and no
  ad-hoc Gatekeeper exception.
- No production key or notarization step. The release script still has to
  `codesign`/notarize a macOS artifact before publishing; a local fixture uses
  a generated test key and is clearly not a release.
- No second scheduler. The client is invoked by a person or an existing
  launcher; it does not install a timer or daemon.
- No shared mutable state. A lane home starts empty, so stable credentials,
  node identity, and mutable app state are not inherited.
- No public ingress. Lane ingress metadata is explicit; stable remains the only
  owner of system ingress.

## Test fixture

`crates/mycelium-workspace-lane/tests/lane.rs` builds local signed releases and
covers:

- trusted selection, tampered manifest rejection, and untrusted-signer
  rejection;
- a tampered archive with matching transport checksums, rejected by the signed
  binary digest;
- canary apply with stable digest unchanged;
- a candidate that passes pre-activation health but fails post-activation,
  restoring the previous generation;
- deliberate rollback and launch environment isolation (home, cache, profile).

Run it with:

```sh
cargo test -p mycelium-workspace-lane
```

The repository demo script exercises the same binary from a local release
fixture:

```sh
scripts/workspace-lane-demo.sh
```

## Internal macOS Alpha/Canary testbed

`packaging/macos/build-lane-apps.sh` assembles two launcher bundles from the
existing `MyceliumMenuBar` source:

| | Alpha | Canary |
|---|---|---|
| App | `Mycelium A.app` | `Mycelium Canary.app` |
| Bundle ID | `dev.fpl.mycelium.alpha` | `dev.fpl.mycelium.canary` |
| Feed channel | `stable` | `canary` |
| Lane root | `~/.mycelium-lanes/alpha` | `~/.mycelium-lanes/canary` |
| VFS namespace | `alpha/vfs` | `canary/vfs` |
| Loam socket | `alpha/loam/loamd.sock` | `canary/loam/loamd.sock` |
| Loam port | 48901 | 48902 |
| Keychain service | `dev.fpl.mycelium.alpha` | `dev.fpl.mycelium.canary` |

Each bundle embeds `Contents/Resources/LaneProfile.json`. The app passes that
profile's home, socket, cache, VFS root, spores root, Loam socket/port, Keychain
service and update feed to every `mycelium` child process. The two bundles use
the same Swift executable but cannot share a lane by accident.

The Alpha bundle maps to the lane client's stable feed and is the only track
permitted to own system DNS/tunnel/privileged ingress. On a host where the
production install already owns those, the testbed leaves them alone and uses
the isolated lane paths; replacing production is a separate cutover.

Canary builds can be stamped without changing the semantic version:

```sh
MYCELIUM_BUILD_MARKER=canary-20261129 cargo build --release -p mycelium-cli --features iroh-sync
```

The marker appears only in `_self-check`; it is diagnostic and never participates
in version selection or signature verification.

Signing:

```sh
packaging/macos/build-lane-apps.sh \
  --identity "Developer ID Application: …" \
  --lane-root "$HOME/.mycelium-lanes"
```

`--notarize PROFILE` uses an existing `notarytool` keychain profile. Without one
the script still signs with Developer ID but says the app is un-notarized; that
is not a Gatekeeper pass and must not be presented as one.


### Shared device transport on a host whose production install owns the tunnel

A lane still owns its home, cache, VFS, Spores, Loam endpoint and release feed.
When the host's production install already owns the privileged iroh tunnel and
the enrolled device identity, the lane panel must not invent a second, empty
identity and must not report a fake green tunnel. `packaging/macos/build-lane-apps.sh`
accepts explicit transport coordinates:

```sh
packaging/macos/build-lane-apps.sh \
  --identity "Developer ID Application: …" \
  --lane-root "$HOME/.mycelium-lanes" \
  --transport-home "$HOME/.mycelium" \
  --transport-bin "$HOME/.mycelium/bin/mycelium" \
  --transport-socket "$HOME/.mycelium/myceliumd.sock"
```

The lane app reads `node status`, `fleet status` and `iroh-tun status` from that
shared home/bin. It keeps `frontdoor`, `_self-check`, VFS, Spores, Loam and the
release feed on the lane profile. The daemon and tunnel controls are read-only
in this mode; the shared owner remains production. Green is only shown when the
tunnel reports `publishing` from a fresh status, not merely `external: true`.

`--install --login-item` writes one `RunAtLoad` LaunchAgent per lane
(`dev.fpl.mycelium.alpha-menubar`, `dev.fpl.mycelium.canary-menubar`) next to the
installed bundle. It does not bootstrap over a running instance; quit the old
instance first, then bootstrap the agent (or log in again) so there is exactly
one tray per lane.

### Dock and menu-bar identity

Lane bundles are regular Dock applications while keeping their
`MenuBarExtra`. The builder removes `LSUIElement` from the lane bundle and the
app sets `NSApplication.ActivationPolicy.regular`; the source-build app remains
the historical menu-bar-only `accessory` app. No Dock or system UI preference is
changed.

Each lane has its own Dock and tray marks:

- Alpha: purple `M` with a cyan `A` badge.
- Canary: amber `M` with a coral `C` badge.

They reuse the existing brand mark and differ only by lane colour/badge, so the
same product remains recognisable at Dock and menu-bar size. The tray images are
non-template colour images for lane builds; production keeps the original
template treatment.

Clicking a running lane's Dock icon reopens the existing `Spores` window. It does
not create a second window, a second runtime, or a new UI surface.

### Canary Spore launches

The lane Spores window keeps the same UI and uses the packages already
installed in the lane's Spore root. It resolves three launch forms:

- a declared `[http] hosts` entry: open the existing URL;
- a `[module] path` with an existing module: launch the existing
  `fungOS.app` Canvas host with `--vfs-root` and `--spores` set to that lane;
- a declared static web surface: open the lane Loam listener
  (`http://127.0.0.1:LOAM_PORT/`).

No second app, runtime, or UI is introduced. The Canary lane's Loam daemon is
started with `MYCELIUM_VFS_ROOT` pointing at the lane VFS, so the Files web
surface can read the same isolated namespace the desktop apps use.

Theseus remains a separate image-runtime concern; it is not installed by this
Spore-launch bridge.

### Wry presentation

Static web surfaces are presented by the existing Wry host
(`~/.local/bin/loam-window`), not the system browser. Files opens the lane's
Loam Drive route; Docs is a launcher row backed by the existing
`docs-serve` slice until the Spores owner lands it as a Loam surface. The host
receives only the URL, title and size, and the lane profile supplies its
environment. Native Canvas/`soil:surface` packages continue to launch through
`canvas-winit` unchanged.

The lane profile carries `filesURL` and `docsURL`; both are loopback-only.
No public route, Safari handoff, second renderer or second app is introduced.

Dock reopen uses one AppKit window hosting the existing SwiftUI `SporesWindow`,
not a second SwiftUI window scene. That keeps a single launcher window per lane
and makes the click work before the menu bar panel has ever been opened.

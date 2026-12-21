# Mycelium menu bar (macOS)

A Tailscale-shaped surface for the machine Mycelium is installed on: one menu
bar item with live status, the two toggles worth having in a menu, a Spores
window, and a door to the browser for everything else.

It is a client, not a second daemon. Every value comes from a typed
Rust/Soil/Loam snapshot shared with the CLI/MCP/web surfaces, and every action
is a typed intent validated by that same Rust/Soil/Loam logic. Swift renders
and forwards; it does not own sync policy. It holds no credentials and opens
no privileged socket.

See [Sync UI contract](sync-ui-contract.md) for the required boundary.

## What is in the panel

- **Identity**: hostname, site, short node id, and a colour that means
  *daemon down*, *tunnel configured but stopped*, or *tunnel running*.
- **Overlay**: the addresses from `mycelium iroh-tun status --json`.
- **Peers**: the count and the first five rows from
  `mycelium fleet status --json`.
- **Frontdoor**: installed/listening from `mycelium frontdoor status --json`.
- **Toggles**: daemon start/stop, public relays (shown when the binary has
  `iroh-sync`; the switch reads `public_relays` from `iroh-sync.json`, so it
  agrees with the dashboard), and tunnel restart when a tunnel is configured.
- **Updates**: the panel shows the tray's own channel, installed/available
  version, progress and the exact error/permission state. **Check for Updates**
  reads the signed release the running daemon already trusts; **Install Update**
  fetches and activates it through the same `mycelium update fetch/apply
  --write` engine. A channel mismatch or a version older than the installed
  release disables installation. The tray never changes channels, downgrades
  silently, or invokes sudo.
- **Actions**: Open Home (`https://home.myc/`), Open Store
  (`https://store.myc/`), Spores…, Check for Updates, Install Update when
  available, Quit.

Anything that needs a form, a table, or an explanation opens in the browser at
`home.myc`; the panel deliberately stops where a native menu stops being the
right shape.

## Spores window

The window scans the two install roots the installer writes
(`~/Library/Application Support/fungOS/spores` and
`~/.local/share/fungos/spores`), reads each `spore.toml`, and lists the Spore's
title, id, and declared `[http] hosts`. **Open** goes to the Spore's own host
when it declares one, otherwise to `home.myc`; **Reveal** shows the bundle in
Finder. Installing, permissions, and updates stay in the Store.

## Build and install

```sh
apps/macos/MyceliumMenuBar/build.sh
apps/macos/MyceliumMenuBar/build.sh --install --login-item
```

The first form assembles `dist/macos/Mycelium.app`. The second copies it to
`~/Applications` and writes `dev.fpl.mycelium-menubar` as a LaunchAgent
(`RunAtLoad`, no `KeepAlive`, so Quit stays quit). `install.sh` performs the
same install when a bundle is available at `dist/macos/Mycelium.app` or passed
with `--menubar-app PATH`; `uninstall.sh` removes both the bundle and the
agent.

The app needs macOS 14 (for `MenuBarExtra` with a custom window) and the
`mycelium` CLI on `PATH` or at one of the installer's locations. Set
`MYCELIUM_BIN` to point it at a development build.

## Why not a Soil/Canvas surface

The menu bar item is a window-server object and a login item; that is native
authority in the same list as `canvas-winit` and `iroh-tun`. Rendering status
with a wasm Spore would still need a native host process to own the status
item, so the smaller program is this bundle, with the Spore-browsing surface
already living at `store.myc`/`home.myc`.


## Headless domain boundary

All sync/domain state, aggregation, policy, permissions, retries, persistence,
action validation and typed status/commands live in Rust/Soil/Loam and are
shared with CLI/MCP/web. Swift only decodes typed snapshots, forwards user
intents, and handles native lifecycle/accessibility/OS affordances. The panel
must not scan the filesystem for domain state, read credentials, or start a
second daemon. The acceptance tests are defined in
[`sync-ui-contract.md`](sync-ui-contract.md) and must run independently of the
native shell where possible.

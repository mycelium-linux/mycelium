# Sync UI contract: headless domain, dumb native menu bar

Status: required architecture for the existing macOS `MyceliumMenuBar`. This
does not create another tray icon, status item, menu bar application, daemon,
or UI process.

## Ownership

All sync/domain behavior belongs to Rust, Soil, and Loam and is shared by CLI,
MCP, web, and native clients:

- sync state machine, scheduling and retry policy;
- peer/device aggregation and selection;
- permissions, grants, account/tenant/Desktop policy;
- selective-sync, pin, hydration, conflict, tombstone and durability policy;
- durable journal and receipt persistence;
- typed status snapshots and typed command/intent validation;
- error classification, progress accounting, bandwidth limits, and
  local/remote availability.

The existing Swift menu bar is a **native presentation shell only**. It:

- decodes a versioned, typed snapshot supplied by the Rust/Soil/Loam command
  surface (the same snapshot used by CLI/MCP/web);
- renders the fields and OS affordances; it does not derive domain state;
- forwards user intents as typed command IDs/arguments to Rust/Soil/Loam;
- owns only native lifecycle, accessibility, status-item/window behavior and
  OS UI affordances;
- never scans the filesystem for domain state, reads credentials, runs a sync
  scheduler, validates actions, retries, persists sync state, or starts a
  second daemon.

## Headless contract

The Rust/Soil/Loam surface must expose:

1. A versioned `SyncStatusSnapshot` JSON document with, at minimum:
   `schema_version`, `generated_at`, `node`, `devices`, `peers`, `transfers`,
   `progress`, `errors`, `availability` (local/remote), `pins`, `conflicts`,
   `tombstones`, `receipts`, and `actions` permitted for the current principal.
2. Typed action commands (for example pause/resume/retry/pin/unpin/hydrate/
   resolve) validated against the same policy as CLI/MCP/web. Unknown or
   unauthorized action IDs fail closed.
3. Stable error codes and progress units; no Swift-side inference from stderr
   or filesystem timestamps.
4. No secrets, credentials, unrestricted host paths or second daemon socket in
   the snapshot.

The command surface may be a `mycelium` subcommand or an existing
Soil/Loam-backed endpoint; the implementation owner chooses the exact name and
records it in the snapshot schema. The menu bar must not add an alternative
source of truth.

## Tests

- **Headless contract test**: Rust/Soil emits a golden typed snapshot and
  rejects unknown/unauthorized actions independently of any UI.
- **Native rendering test**: Swift renders a committed snapshot fixture
  without invoking domain commands; no filesystem/domain scanning.
- **Action forwarding test**: a Swift fixture records the exact typed intent and
  verifies it is passed unchanged to the Rust/Soil/Loam action surface.
- **Single-process check**: one existing `Mycelium.app`/`MyceliumMenuBar`
  process and one existing status item; no second tray icon or daemon.
- **P0 gate**: sync convergence and byte-availability checks remain ahead of
  UI polish; a green menu does not substitute for convergence evidence.

## Non-goals

No new tray/menu bar app, no Swift sync model, no Swift permission engine, no
Swift retry/persistence, no credential access, no second scheduler, and no
filesystem scan used as sync state.

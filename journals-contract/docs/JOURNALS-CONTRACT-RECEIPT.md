# Journals contract/adapter — FPL dev slice

**Status: working storage/CAS adapter and MCP projection on the authorized FPL
dev instance; not registered, not a signed Spore, and not shared with JW/JM.**

## Inventory first

- **Existing WIT convention:** `soil:<domain>@<semver>` packages with interfaces
  (`soil:vfs@1.0.0`, `soil:records@0.1.0`, `soil:mcp@0.1.0`,
  `soil:spore@0.3.0`). No journals/notebook WIT exists in the inspected Soil,
  Loam, Theseus or Spore trees. The proposed `journals:control/execution/session`
  spelling therefore cannot be confirmed as canonical. The review proposal is
  `soil:journals@0.1.0` with interfaces `control`, `execution`, `session`.
- **Existing Spore manifests:** schema 1 with `[spore]`, `[engine]`,
  `[module]`/`[ui]`, `[launch]`, `[grants]`, `[denied]`, `[[actions]]`.
  The JupyterLab recipe is a **managed host install**, not a Spore package.
- **Existing Loam IPC:** the reference adapter is
  `loam-musl-audio/crates/loam/fixtures/mcp-adapter`: it exports
  `soil:mcp@0.1.0`, imports `loam:plugin/ipc@0.1.0`, and forwards newline-JSON
  requests to a sidecar.
- **Existing generator support:** no live Linux `wit-bindgen`/`soil-witgen`
  tool was found. The discovered `soil-witgen` is a macOS arm64 binary and cannot
  be run on Agora. Generated Soil bindings therefore remain pending.
- **Existing MCP support:** the Jupyter provider is test-only/unregistered;
  `/etc/mycelium/mcp/providers/jupyter.json` is absent. The provider registry
  already supports `providers_list/inspect/invoke`, signed delegation, effect
  scopes and Geode credential refs.

## Delivered components

```text
journals-contract/wit/soil-journals.wit       versioned WIT proposal
journals-contract/tend/journals.soil          Tend/Soil convenience projection
journals-contract/jupyter-mcp-journals-ipc.py line-delimited Loam-IPC adapter
journals-contract/providers/jupyter.provider.json MCP projection record
journals-contract/spore/spore.toml.draft      Spore package draft (not installed)
journals-contract/loam-plugin/plugin.wit      Loam plugin boundary draft
journals-contract/test/                       executable examples
```

The adapter imports the existing `jupyter-mcp-provider.py` and forwards
`METHODS`; it contains no duplicate notebook store, Jupyter transport, ACL,
registry, MCP server or business logic.

Provider sidecar hash:
`7055e573719779ec7c5a49a8ac13e8440aa17345c54d3da22f30385acdc9fb42`
Adapter hash:
`68e5b44b4177cf09245d2afdc59a6c1397c8f91b7480f4d4a7876816b01b9679`
WIT hash:
`462ac942a8e3e3326927801e51b60b43e60dbb62837d4743e37eeb8b47dd8535`
MCP record hash:
`516ae55afc9f729b42c4134877faeb9afe09c36aa7a663b1a44a962bd2148053`

## API / WIT mapping

```text
control.list         -> existing discover/list
control.create       -> existing create
control.open         -> existing read + stable URL
control.insert-cell  -> insert (stable id, bounded markdown/Soil)
control.update-cell  -> edit (revision CAS)
control.move-cell    -> move (revision CAS)
control.delete-cell  -> delete (revision CAS)
execution.execute    -> execute + execution receipt
execution.receipts   -> receipts
session.descriptor   -> desktop/instance descriptor
session.open-url     -> stable URL helper
```

Cells are typed source; the contract never accepts or returns raw `.ipynb` JSON.
Stable cell IDs and revision CAS are shared with the existing provider.

## Tests on the FPL dev instance

Instance: `jupyterlab-fpl-8921`, local `http://127.0.0.1:8921`, state
`/home/ajmwagar/.mycelium/managed/jupyterlab-fpl`.

Line-delimited IPC adapter smoke:

```text
list/open/create/insert/edit/move/delete/save  PASS
stale revision CAS refusal: conflict PASS
open URL: http://127.0.0.1:8921/lab/tree/projects/reactive-devex/journals/...
VFS snapshot: projects/reactive-devex/journals/journals-contract-test-1209.ipynb
              blake3:bb13f9ed4ed2873fe3bafe4e755af96031fb09af39dc9f96aeddec9c889e242f
```

Actual MCP provider-registry projection (disposable Geode broker, no token
printed):

```text
provider jupyter true
create revision/open URL PASS
open stable ids ['intro','demo'] PASS
insert/edit/move/delete PASS
save VFS cid blake3:e089458b19408999dc07d77e66b94e92ce7b0abfcc8ffa1e532637fca21e00d4
list_contains true
```

Execution receipt test:

```text
execute status=error   (canonical Soil REPL unavailable; legacy execution limitation)
receipt stored         true
receipts(path)         1
kernel cleanup         204
```

The execution failure is a **kernel/legacy execution blocker**, not a storage
contract failure. The storage/CAS path does not depend on native Loam eval.

## Auth / VFS / registration blockers

1. **FPL membership**
   - `jw@fpl.dev`: only `mcp:previews.read`; absent from MCP OAuth allowlist,
     identities and principals.
   - `jm@fpl.dev`: only `mcp:previews.read`; present in MCP principal with `fpl`
     Desktop but `write:[]`.
   - Shared JW/JM create/edit is not authorized and was not tested by
     impersonation.
2. **Live VFS/Desktop ACL**
   - `/etc/mycelium/access.json`, `/etc/mycelium/grants.json`: absent.
   - installed `fungos-vfs` has no grant verbs; FUSE ACL enforcement is not live.
   - The FPL dev instance root is owner-private; canonical VFS snapshots are
     present, but a shared member root is not safely enforceable yet.
3. **Desktop URL publication**
   - `jupyter-fpl.myc` resolves but Frontdoor returns 404; no route was added.
   - Proposed stable URL: `https://jupyter-fpl.myc/lab/tree/projects/reactive-devex/journals/...`.
   - Route owner action required; the wildcard certificate already covers `*.myc`.
4. **Provider registration**
   - No `/etc/mycelium/mcp/providers/jupyter.json`; no production Geode refs;
     no per-Desktop provider registration. The tested record is in the contract
     test directory only.
5. **Spore package**
   - No compiled Loam wasm adapter/module and no Linux WIT generator. The
     existing Jupyter recipe is not a signed Spore. `spore.toml.draft` is a review
     input, not an install artifact.
6. **Recipe hazard**
   - The managed ACL post-save hook chmods directories to 0600 when Jupyter
     creates nested directories. Directories were pre-created for this test; the
     recipe needs a file-vs-directory fix before broader use.

## Preserved / boundaries

- Existing public Jupyter process, JW/JM instances, notebooks and sessions:
  untouched.
- No production restart, route, certificate, DNS, auth, bridge, token or MCP
  registry change.
- No new access grants or credential exposure. Test subjects were synthetic
  (`journals-contract-test`, `journals-receipt-test`); no user was impersonated.
- No Loam image was started, attached, patched or evaluated. The adapter imports
  the existing Loam IPC contract shape only.

## Exact next owner actions

1. Platform/WIT owner: confirm or rename `soil:journals@0.1.0` and its three
   interfaces; provide Linux binding generation.
2. Loam owner: compile the `loam:plugin/ipc` adapter module from the draft
   boundary and review the sidecar packaging.
3. Installer/catalog owner: add the Spore/app manifest, module, lock, grants and
   Desktop-scoped state; no edit to the managed Jupyter recipe owner's contract.
4. FPL Auth/MCP owner: grant the intended JW/JM scopes and identities; provision
   production Geode refs.
5. VFS/ACL owner: live signed Desktop grant/enforcement plus the recipe
   file/directory fix.
6. Route owner: publish the chosen Desktop-scoped hostnames.

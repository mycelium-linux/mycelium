# JupyterLab (optional managed install)

This is an **optional** host-level install served by the existing Mycelium
managed-install catalog and Store. It is not a base dependency and it does not
create a second store, registry, route table or installer.

It installs a pinned JupyterLab runtime, a per-principal notebook root with an
ACL/atomic-save gate, an optional provisional Soil kernel, and a lifecycle
controller. Service publication uses the existing signed application-owner lease
and the existing Frontdoor; this recipe never edits `routes.json`, certificates,
DNS, listeners or auth configuration.

The Store/catalog owner accepts the signed manifest through the existing catalog
interface. This recipe ships unsigned in the source tree; production entries are
signed by the existing release/catalog trust path.

## Distribution and signing (catalog-owner ack)

- **Managed-install only.** The canonical interface is
  `mycelium-linux/mycelium/packaging/managed/jupyterlab/`, reviewed through the
  normal mycelium PR/CI and loaded with
  `mycelium managed --catalog packaging/managed`.
## Optional image picker

`image_picker.py` is an optional Jupyter server extension. It lists only images
allowed by an owner-supplied policy. This is explicitly a **single-user preview**
when Jupyter uses a shared token; it is not per-principal desktop scoping. It
reads pid/generation/scopes/capabilities from the existing Loam image API and is
disabled unless `JUPYTERLAB_IMAGE_PICKER=1`, `IMAGE_PICKER_LOAMD`,
`IMAGE_PICKER_SOCKET`, and a policy file are installed. No `/tmp` test defaults
are shipped. The policy references existing image IDs; it does not create a
second image registry. **Attach may start an authorized non-production image if
it is not already running**; it never patches, activates, replaces, or attaches
production images automatically.

## Soil syntax highlighting

The managed Soil kernel advertises JupyterLab 4.6.7's built-in Common Lisp
CodeMirror 6 mode through `language_info.codemirror_mode`. Soil cells show
colored comments, strings, numbers, `def*`/`cond`/`let`/`if`/`defmacro`
keywords, symbols, and delimiters. This is metadata-only and does not add a
Python Soil parser or a second runtime.

- **Not a Spore.** Do not add a Spore package or a signed `soil-store` index
  entry for JupyterLab. A future optional launcher/UI facade is a separate task
  and must not install or manage Jupyter.
- No Spore `[catalog]`/`[presentation]` fields belong in this managed manifest.
  Categories, keywords, icon, screenshots, license and homepage are a different
  listing layer.
- `requirements.lock` and `provenance.json` are evidence, not signed managed
  manifest fields unless the canonical owner adds them.
- `requirements.lock` is hash-locked and installed with `pip --require-hashes`.
  It targets CPython 3.14 on Linux x86_64 and macOS arm64; other targets fail
  closed until their wheel hashes are added.
- This source manifest is intentionally unsigned. The existing release/catalog
  trust owner must sign it with the existing key; `signer` and `signature` must
  be non-empty for acceptance. Until the signer/signature scope is confirmed,
  `platforms` and `provides` are review-only, not authority.
- No secrets or tokens are stored in the manifest.
- Upgrade/rollback command paths are implemented but have **not** been exercised
  in the disposable canary; install/reopen/remove and data preservation were.

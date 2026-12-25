# mycelium-vfs-raw — vfs.myc raw byte route

Allowlist-only raw serving of published VFS objects over HTTP, for browser
fetch of e.g. Soil WASM bundles from Canvas/chat surfaces on enrolled nodes.

- Binds loopback; frontdoor routes `vfs.myc` to it (enrolled-node TLS).
- Deny-by-default: only paths/CIDs in `VFS_RAW_ALLOWLIST`
  (`path<TAB>local-file<TAB>cid` per line) are served. Publishing a line is
  the ACL decision; this is not a general VFS export.
- `GET /raw/<path>` no-cache + ETag; `GET /cid/<cid>` immutable cache.
- CORS `*` + OPTIONS preflight, content-type by extension
  (`application/wasm` for `.wasm`).

files.myc remains the CID-browsing UI; vfs.myc is the raw CDN-shaped route.

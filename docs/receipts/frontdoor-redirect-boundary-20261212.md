# Frontdoor OIDC redirect boundary fix — 2026-12-12

## Root cause

The existing `mycelium-frontdoor` built its reqwest client with the default
redirect policy. A reverse proxy must relay upstream 3xx responses; instead the
frontdoor followed them internally.

Observed through the actual Tailscale URL before the fix:

- `/` → frontdoor followed `/auth/login` and then the issuer authorize redirect,
  returning the IdP HTML page instead of the canary's redirect.
- `/auth/login` → frontdoor followed the issuer 302 and returned IdP HTML.
- OIDC callback therefore could not carry the canary `302` + `Set-Cookie`
  boundary back to Safari; the browser never reached the app callback landing.

## Fix

`mycelium-frontdoor` now sets `reqwest::redirect::Policy::none()`. It relays
upstream status, `Location`, and `Set-Cookie` headers instead of following them.
This is the canonical proxy behavior; no auth bypass or new route.

## Verification

- `cargo test -p mycelium-frontdoor --test proxy` → **8 passed**
- Regression test `relays_upstream_redirects_and_cookies` asserts upstream
  `302`, `Location`, and `Set-Cookie` are relayed unchanged.
- Actual tailnet route after deploy:
  - `/` → `302 /auth/login`
  - `/auth/login` → `302 https://sso.fpl.dev/authorize...`
  - `/health` → `200`
  - `/mobile-live.js` → `200`
- Callback itself remains owner-gated; actual founder SSO callback was not
  claimed as tested. The controlled proxy test proves the redirect/cookie
  boundary.

## Deploy / rollback

- Binary: `/home/ajmwagar/.mycelium/bin/mycelium-frontdoor`
- Backup: `/home/ajmwagar/.mycelium/bin/mycelium-frontdoor.bak-redirect-fix-*`
- Process restarted on `127.0.0.1:8443`; route/config unchanged.

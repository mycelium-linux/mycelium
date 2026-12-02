# Mycelium app / Spore public-SSO inventory (2026-12-02)

Status: **read-only audit**. Canonical inventory persisted here; no new database, no ingress change, no public exposure, no credentials copied.

This document reconciles four previously separate surfaces: installed Spore records, managed-install records, frontdoor `.myc` routes, and public Palisade/FPL Auth ingress. It does not treat a public website as SSO: a `200` public page with no identity is recorded as a public site, not an SSO app.

## Scope and sources

- Reachable audit nodes: Studio (this Mac), `agora-one`, `batty`, `pris`.
- Offline / not inspectable: `neo` (no SSH/mesh filesystem path from this session), `beachhead` (no SSH), stale fleet entries (`avery`, old `neo` node IDs, ephemeral builders). Their local Spore/managed state is **unknown**, not empty.
- Installed Spores: `loam status --json` plus `~/.local/share/fungos/spores/.install/*.json` and manifests under the installed roots.
- Managed recipes: `mycelium managed list --catalog packaging/managed --json` plus `~/.mycelium/managed/**/receipt.json`.
- Internal routes: `~/.mycelium/frontdoor/routes.json` on Studio, `agora-one`, and `pris`; probes to `*.myc` through the local frontdoor with the local CA (`-k` only to separate TLS from app status).
- Public ingress: Palisade `server.*` domains on `batty`, FPL Auth client registrations (`oauth_clients` DB plus `FPL_AUTH_OIDC_CLIENTS`), and FPL launcher app catalog.
- Public probes: unauthenticated `GET /` with Host/SNI to each public hostname; no credentials, no follow-redirect login, no form submission.

## Summary

| Surface | Count | Public SSO ingress? |
|---|---:|---|
| Installed Spore records (all reachable nodes) | 33 records / 32 unique IDs | No direct public SSO ingress observed. A few have local `.myc` names; none has a working public SSO app root. |
| Managed recipes | 1 catalog entry; 1 install receipt (Studio) | No. Managed ingress recipe is not an app and has no SSO. |
| First-party public web apps / services | 43 canonical rows (below) | Mixed: 17 edge-vouch domains, 4 basic, 1 mTLS, plus app-level OIDC clients. |
| Public hostnames probed | 97 | 16 redirect-only SSO, 26 public 200 with no SSO, 10 origin-down (502), 3 Cloudflare 523, 10 DNS/TLS/timeout, rest 404/401/301. |
| FPL Auth client registrations | 23 rows; 18 unique names | 15 dynamic DB rows + 8 env-static rows; duplicates Claude x4, Claude Code x2, JARVIS x2. |

Key distinction: **edge vouch** protects a public host before the app; **app OIDC** lets the app start its own FPL Auth flow; **public site** has neither. Public DNS wildcard `*.fpl.dev` resolves even when no Palisade vhost exists, so `home.fpl.dev`, `store.fpl.dev`, `travel.fpl.dev`, `colony.fpl.dev`, and `scribe.fpl.dev` return 404 rather than NXDOMAIN.

## Installed Spore records

`digest[:12]` is the install record digest, not a Git commit. `Public HTTP/SSO` records the public hostname and whether an actual public SSO ingress exists; most Spores have none.

| Canonical ID | Rev | Node | Runtime/surface | Internal `.myc` | Public host | Auth | SSO | ACL/tenant | Owner | Gaps |
|---|---|---|---|---|---|---|---|---|---|---|
| `dev.ajmwagar.surf` | 0.1.0 / `5b59b82052b6` | studio | Soil wasm + surf-host sidecar | — | — | n/a | absent | local grants | Avery | unsigned dev; no public surface |
| `dev.fungos.hue` | 0.1.0 / `c41f8aba95fb` | studio | Soil wasm/native | hue.myc (200) | — | none | absent | local grants | fungOS | local only |
| `dev.mycelium.acp-agents` | 0.1.0 / `1ab8def830b6` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Mycelium | unsigned dev |
| `dev.mycelium.acp-agents-cli` | 0.1.0 / `20c29548a2fb` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Mycelium | unsigned dev |
| `dev.mycelium.agents` | 0.1.0 / `18afe97f6c61` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Mycelium | unsigned dev |
| `dev.mycelium.agents-cli` | 0.1.0 / `7f08bf1ddcf8` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Mycelium | unsigned dev |
| `dev.mycelium.theseus-agents` | 0.1.0 / `3c2743c91e46` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Mycelium | unsigned dev |
| `fpl.fabrication-studio` | 0.1.0 / `54ee13de958a` | studio | Soil wasm/web | studio.myc (200) | — | none | absent | local grants | FPL | studio.fpl.dev is a different app; alias collision |
| `fpl.gtm-cli` | 0.1.0 / `4987cee59e4b` | studio | Soil wasm/canvas | — | — | n/a | absent | local grants | FPL | unsigned dev |
| `fpl.panopticon` | 0.2.0 / `1095a2924043` | studio | Soil wasm/canvas + sidecar | — | — | n/a | absent | local grants | FPL | panopticon.fpl.dev is a separate web app |
| `fpl.shopfloor` | 0.1.0 / `41a274363da6` | studio | Soil wasm/native | — | — | n/a | absent | local grants | FPL | shopfloor.fpl.dev is a separate web app; no route to this Spore |
| `fpl.transmog` | 0.1.0 / `a63727ace40b` | studio | Soil wasm/canvas + sidecar | — | — | n/a | absent | local grants | FPL | unsigned dev |
| `fpl.transmog-demo` | 0.1.0 / `a19ac179c517` | studio | Soil wasm/native | — | — | n/a | absent | local grants | FPL | unsigned dev |
| `fpl.twenty` | 0.1.0 / `7abf357a40b8` | studio | Soil wasm/canvas + sidecar | — | — | n/a | absent | local grants | FPL | unsigned dev; Twenty web app is separate |
| `fpl.twenty` | 0.1.0 / `c623e4ef5d19` | agora-one | Soil wasm/canvas + sidecar | — | — | n/a | absent | local grants | FPL | non-dev install; no public surface observed |
| `dev.fungos.chrome` | 0.1.0 / `e7bdb0121afa` | studio | Soil wasm/canvas | — | — | n/a | absent | local grants | fungOS | install record only |
| `dev.fungos.consent` | 0.1.0 / `1ae50c0a42ef` | studio | Soil wasm/native | — | — | n/a | absent | local grants | fungOS | install record only |
| `dev.fungos.contacts` | 0.1.0 / `5dfb702c32cf` | studio | Soil wasm/canvas | contacts.myc (200) | — | none | absent | local grants | fungOS | local only |
| `dev.fungos.crm` | 0.1.0 / `40985d6689d4` | studio | Soil wasm/canvas | — | — | n/a | absent | local grants | fungOS | crm.fpl.dev is EspoCRM, not this Spore |
| `dev.fungos.deadwax` | 0.1.0 / `d54096bf57d2` | studio | Soil wasm/canvas | deadwax.myc (200) | — | none | absent | local grants | fungOS | local only |
| `dev.fungos.dfm` | 0.2.0 / `6905404f6fca` | studio | Soil wasm/web | viewer.myc (403 client cert) | — | mTLS local | absent | local grants | fungOS | record 0.2.0; manifest generation has 0.3.0 |
| `dev.fungos.gallery` | 0.1.0 / `c4cf772df6fb` | studio | Soil wasm/canvas | — | — | n/a | absent | local grants | fungOS | install record only |
| `dev.fungos.git` | 0.1.0 / `2aa2803a37c5` | studio | Soil wasm/canvas | — | — | n/a | absent | local grants | fungOS | git.fpl.dev is Gitea, not this Spore |
| `dev.fungos.mush` | 0.1.0 / `41d8d3cf8a04` | studio | Soil wasm/native | — | — | n/a | absent | local grants | fungOS | install record only |
| `dev.fungos.spore-browser` | 0.1.0 / `8f5b311dfa2e` | studio | Soil wasm/canvas | home.myc? (not asserted) | — | n/a | absent | local grants | fungOS | launcher; route binding not proven |
| `dev.fungos.store` | 0.2.0 / `a2a9c0ebccce` | studio | Soil wasm/canvas | store.myc (502) | store.fpl.dev (404) | none | absent | local grants | fungOS | public Store host not provisioned; service down |
| `dev.fungos.worklog` | 0.1.0 / `29ea75d03899` | studio | Soil wasm/canvas | worklog.myc (502) | — | none | absent | local grants | fungOS | local service down |
| `org.skykeep.calendar-view` | 0.1.0 / `95d685a0556d` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Skykeep | install record only |
| `org.skykeep.calendar` | 0.1.0 / `312a83e9122f` | studio | unknown (manifest missing) | — | — | n/a | absent | local grants | Skykeep | install record without readable spore.toml |
| `org.skykeep.contacts-gpui` | 0.1.0 / `0f7ce11df852` | studio | Soil wasm/native | — | — | n/a | absent | local grants | Skykeep | install record only |
| `org.skykeep.contacts` | 0.1.0 / `6b28c7954588` | studio | unknown (manifest missing) | — | — | n/a | absent | local grants | Skykeep | install record without readable spore.toml |
| `org.skykeep.photos-view` | 0.1.0 / `1ba2fc244e7c` | studio | unknown (manifest missing) | — | — | n/a | absent | local grants | Skykeep | install record without readable spore.toml |
| `org.skykeep.photos` | 0.1.0 / `3c459290adea` | studio | unknown (manifest missing) | — | — | n/a | absent | local grants | Skykeep | install record without readable spore.toml |

Unmanaged manifest directories without a matching Loam/`.install` record: `dev.ajmwagar.theseus`, `dev.fungos.files`, `dev.fungos.inbox`, `dev.fungos.mcp`, `dev.fungos.notify`, `dev.fungos.terminal`. Some back active `.myc` routes (`files.myc`, `term.myc`), so their install provenance is a real gap, not a harmless leftover.

## Managed recipes

| Canonical ID | Version | Node | Install evidence | Public host | Auth | SSO | Owner | Gaps |
|---|---|---|---|---|---|---|---|---|
| `cloudflared-tunnel` | 1.0.0 | studio | receipt `cc0f7a80…`; catalog entry is `signed:false`, `trusted:false` | n/a (ingress helper) | n/a | n/a | Mycelium | Unsigned/untrusted catalog entry; no managed receipt on `batty`, `pris`, or `agora-one` even though all three run cloudflared processes. |

## First-party web apps and public services

Rows are canonical app groups, not one row per alias. Node is the observed backend/ingress node where evidence exists; `unknown` means the public host is reachable but the backend node was not asserted. `Public HTTP` is the unauthenticated root response; a redirect to `sso.fpl.dev` is `redirect-only`, never proof of a completed login.

| Canonical ID | App | Node | Runtime/revision | Internal `.myc` | Public host | Public HTTP | Auth mode | SSO evidence | ACL/tenant | Owner | Gaps |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `web.chat` | Chat / LibreChat | batty | container registry.fpl.dev/librechat:sha-452cab8d2 | — | `chat.fpl.dev` | 302 | vouch(oidc:librechat) + OIDC client librechat | redirect-only | FPL member grants | FPL | chat recovery separately assigned |
| `web.comfy` | ComfyUI | pris | container comfyui:c45605099137 | — | `comfy.fpl.dev` | 302 | vouch(comfy.access) | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.heimdall` | Heimdall | batty | container registry.fpl.dev/heimdall | — | `heimdall.fpl.dev` | 302 | vouch(heimdall.user) | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.elmers` | Elmers | batty | container registry.fpl.dev/elmers | elmers.myc (agora 200) | `elmers.fpl.dev` | 302 | vouch; vouch(elmers.mcp) on /mcp | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.ai` | AI / Bifrost | studio, agora-one, pris (aliases) | Bifrost/llama service | ai.myc, api.myc (404) | `ai.fpl.dev` | 404 | none | absent | none observed | FPL | no public app root; alias set split across nodes |
| `web.fab` | Fab | agora-one | app | — | `fab.fpl.dev` | 302 | vouch(oidc:fab) | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.grafana` | Grafana | batty | container grafana/grafana | — | `grafana.fpl.dev` | 302 /login; /login/generic_oauth -> sso | OIDC client grafana | redirect-only after app login | FPL member grants | FPL | app login not exercised |
| `web.prom` | Prometheus | batty | container prom/prometheus | — | `prom.fpl.dev` | 302 | vouch | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.registry` | Registry | pris | container/host registry | — | `registry.fpl.dev` | 401 | basic | absent (basic) | basic credential | FPL | SSO absent by design |
| `web.registry-direct` | Registry direct | pris | container/host registry | — | `registry-direct.fpl.dev` | ERR/TLS | mTLS | absent (mTLS) | mTLS fingerprint | FPL | self-signed chain; not reachable with normal TLS |
| `web.crates` | Crates / Kellnr | pris | container pris-cargo-registry-1 | — | `crates.fpl.dev` | 200 | OIDC client kellnr | configured-not-exercised | FPL member grants | FPL | app login not exercised |
| `web.alfalfa` | Alfalfa | agora-one | app | — | `alfalfa.fpl.dev` | 302 | vouch(oidc:alfalfa) + OIDC client alfalfa | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.mcp` | Mycelium MCP | agora-one backend; batty ingress | Node mycelium-mcp | mcp.myc (406) | `mcp.fpl.dev` | 404 root; POST /mcp 401 | OAuth issuer + client mycelium-mcp | configured-not-exercised | MCP scopes + tenant | Mycelium/FPL | actual OAuth login not exercised |
| `web.mcp-bridge` | MCP bridge / desktop gateway | batty | container librechat-fpl-mcp-bridge-1 | — | `mcp-bridge.fpl.dev` | 200 /health | no edge auth observed | unknown | connector scopes | FPL | public health JSON; inspect app auth before exposure decisions |
| `web.directors` | Directors / fleet | studio | app | fleet.myc (200) | `directors.fpl.dev` | 404 | none | absent | none observed | FPL | public host has no app root |
| `web.sso` | FPL Auth SSO | batty | container fpl-auth:preview-reauth-a9b7f7e | — | `sso.fpl.dev` | 200 | OIDC issuer | login page served; not exercised | FPL domain + member grants | FPL | issuer discovery 200 |
| `web.previews` | Previews | studio | app | — | `previews.fpl.dev` | 302 | vouch(mcp:previews.read) | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.shopfloor` | Shopfloor web | batty | app | — | `shopfloor.fpl.dev` | 502 | none | absent | none observed | FPL | origin down; no SSO client |
| `web.crm-espocrm` | CRM / EspoCRM | pris | container espocrm | espocrm.myc (200) | `crm.fpl.dev` | 200 | OIDC client espocrm | configured-not-exercised | FPL member grants | FPL | app login not exercised |
| `web.crm-twenty` | CRM / Twenty | batty | containers twenty-server-1, twenty-worker-1 | — | `twenty.fpl.dev` | 200 | OIDC client Twenty | configured-not-exercised | FPL member grants | FPL | app login not exercised |
| `web.storeadmin` | Store admin | batty | container registry.fpl.dev/gsg/admin-panel | — | `storeadmin.fpl.dev` | 302 | vouch | redirect-only | FPL member grants | FPL | not the Spore Store |
| `web.storeapi` | Store API | batty | container registry.fpl.dev/gsg/gateway | — | `storeapi.fpl.dev` | 404 | none | absent | none observed | FPL | not the Spore Store; no app root |
| `web.rfq` | Shopfloor RFQ | studio | app | rfq.myc (403 client cert) | `rfq.fpl.dev` | 302 | vouch(oidc:fab) | redirect-only | FPL member grants | FPL | internal mTLS; public SSO redirect |
| `web.marbles` | Marbles web | agora-one | app | marbles.myc (200) | `marbles.fpl.dev` | 502 | none | configured-not-exercised (client localhost only) | FPL tenant on marbles client | FPL | origin down; public client redirect is localhost only |
| `web.wiki` | Wiki | batty | container wiki | wiki.myc (502) | `wiki.fpl.dev` | 302 | vouch(oidc:wiki) | redirect-only | FPL member grants | FPL | origin down internally |
| `web.tracker` | Tracker | batty | app | — | `tracker.fpl.dev` | 302 | vouch(oidc:tracker) | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.edgerunner` | Edgerunner | agora-one | container edgerunner | — | `edgerunner.fpl.dev` | 302 | vouch | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.sellbird` | Sellbird | pris | container sellbird-sellbird-1 | — | `sellbird.fpl.dev` | 302 | vouch | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.actual` | Actual Budget | batty | container actual-actual_server-1 | — | `actual.fpl.dev` | 302 | vouch + OIDC client actual | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.gsgadmin` | GSG Admin | batty | app | — | `gsgadmin.fpl.dev` | 302 | vouch | redirect-only | FPL member grants | FPL | no full login exercised |
| `web.studio-public` | Synesthesia Studio | batty | container synesthesia-studio-1 | — | `studio.fpl.dev` | 200 | none | absent | none observed | FPL | not the Studio Spore; alias collision |
| `web.corpus` | Synesthesia Corpus | batty | container synesthesia-corpus-1 | — | `corpus.fpl.dev` | 404 | none | absent | none observed | FPL | no app root |
| `web.macro` | Macro | pris | macro-live stack | — | `macro.fpl.dev` | 302 /app/? | none | app-login/configured-not-exercised | unknown | FPL | app login not inspected |
| `web.enroll` | JARVIS enrollment | batty | container jarvis-enrollment | — | `enroll.fpl.dev` | 200 | OIDC client jarvis | configured-not-exercised | FPL member grants | FPL | callback without state returns 401 |
| `web.m` | Mycelium Desktop | unknown | Mycelium Desktop app | — | `m.fpl.dev` | 303 login | OIDC client Mycelium Desktop | redirect-to-app-login; OIDC configured | FPL member grants | Mycelium/FPL | node not asserted |
| `web.mm` | Mattermost | unknown | Mattermost | — | `mm.fpl.dev` | 200 | OIDC client Mattermost | configured-not-exercised | FPL member grants | FPL | node not asserted |
| `web.git` | Gitea | pris | container gitea | — | `git.fpl.dev` | 200; /user/oauth2/FPL 307 | OIDC client Gitea | redirect-only after app route | FPL member grants | FPL | app login not exercised |
| `web.warpgate` | Warpgate | unknown | Warpgate | — | `warpgate.fpl.dev` | 404 | OIDC client FPL Warpgate | unknown | unknown | FPL | no app root observed |
| `web.home` | Mycelium home | studio, agora-one, pris | frontdoor dashboard | home.myc (200) | `home.fpl.dev` | 404 | none observed | absent | local frontdoor | Mycelium | public host not provisioned; docs say SSO required |
| `web.store` | Spore Store | studio | Spore dev.fungos.store | store.myc (502) | `store.fpl.dev` | 404 | none | absent | local grants | fungOS | Store host not provisioned; service down |
| `web.travel` | TREK travel | agora-one | container trek:5.2.2 | travel.myc (200) | `travel.fpl.dev` | 404 | OIDC client trek-travel-myc | redirect-only (internal /api/auth/oidc/login -> sso) | FPL member grants | FPL | no public host; internal only |
| `web.colony` | Colony | studio | app | colony.myc (200) | `colony.fpl.dev` | 404 | none | absent | unknown | FPL | public host not provisioned |
| `web.scribe` | Scribe | studio, agora-one | app | scribe.myc (403 client cert) | `scribe.fpl.dev` | 404 | mTLS local | absent (mTLS) | mTLS | FPL | public host configured in route but no Palisade vhost |

## FPL Auth registrations

Safe fields only; no secret hashes. The authoritative DB is `fpl-auth/data/fpl-auth.db` table `oauth_clients` on `batty`; env-static entries are in `FPL_AUTH_OIDC_CLIENTS`.

| Source | Name | Redirect host(s) | Scopes | Notes |
|---|---|---|---|---|
| env-static | `librechat` | chat.fpl.dev | default | tenant `none` |
| env-static | `grafana` | grafana.fpl.dev | default | tenant `none` |
| env-static | `espocrm` | crm.fpl.dev | default | tenant `none` |
| env-static | `kellnr` | crates.fpl.dev | default | tenant `none` |
| env-static | `actual` | actual.fpl.dev | default | tenant `none` |
| env-static | `alfalfa` | alfalfa.fpl.dev | default | tenant `none` |
| env-static | `jarvis` | localhost:8765, enroll.fpl.dev | default | tenant `none` |
| env-static | `marbles` | localhost:17878 | openid email profile offline_access | tenant `fpl` |
| DB dynamic | `Claude` | claude.ai | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-08 13:56:41` |
| DB dynamic | `Claude` | claude.ai | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-08 13:59:20` |
| DB dynamic | `Claude` | claude.ai | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-08 14:52:44` |
| DB dynamic | `Claude` | claude.ai | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-08 15:00:20` |
| DB dynamic | `Claude Code (fpl-ai)` | localhost:3118 | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-09 04:07:55` |
| DB dynamic | `Claude Code (fpl-ai)` | localhost:39620 | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-12 19:39:59` |
| DB dynamic | `FPL Warpgate` | warpgate.fpl.dev | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-21 03:52:34` |
| DB dynamic | `Gitea` | git.fpl.dev | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-09-08 17:48:12` |
| DB dynamic | `JARVIS Tier-1` | localhost:18795 | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-10-03 03:30:00` |
| DB dynamic | `JARVIS Tier-1` | localhost:18797 | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-10-03 03:30:29` |
| DB dynamic | `Mattermost` | mm.fpl.dev | openid email profile | created `2026-11-27 18:25:40` |
| DB dynamic | `Mycelium Desktop` | m.fpl.dev | openid email profile | created `2026-11-28 02:51:08` |
| DB dynamic | `Twenty` | twenty.fpl.dev | openid email profile | created `2026-11-27 18:25:40` |
| DB dynamic | `mycelium-mcp` | mcp.fpl.dev | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-11-25 19:57:34` |
| DB dynamic | `trek-travel-myc` | travel.myc | openid email profile mcp:discover mcp:read mcp:write mcp:desktop offline_access | created `2026-12-01 05:28:34` |

Duplicates: `Claude` x4 and `Claude Code` x2 are separate dynamic registrations with the same redirect shape; `JARVIS Tier-1` x2 differ only by local callback port. These are registration duplicates, not separate apps.

## Duplicates, aliases, and prior store concepts

- `studio.myc` is the Fabrication Studio Spore; `studio.fpl.dev` is Synesthesia Studio. Same label, different app.
- `store.myc` is the Spore Store (`dev.fungos.store`); `storeadmin.fpl.dev` and `storeapi.fpl.dev` are the Chug admin/API, not the Spore Store.
- `crm.fpl.dev` = EspoCRM; `twenty.fpl.dev` = Twenty; `dev.fungos.crm` is a separate local Spore; `fpl.twenty` is the provider Spore.
- `git.fpl.dev` = Gitea; `dev.fungos.git` is a local Spore with no route.
- `ai.myc` / `api.myc` / `llama` / `bifrost` are the same AI service alias family; the public `ai.fpl.dev` root is 404.
- `rfq.myc` (client-cert local) and `rfq.fpl.dev` (vouch) are the Shopfloor RFQ app; `fpl.shopfloor` is the Spore, and `shopfloor.fpl.dev` is a separate web app that was down (502).
- `mcp.fpl.dev` is the unified Mycelium MCP OAuth resource; `mcp-bridge.fpl.dev` is the FPL MCP bridge/desktop gateway; `mcp.myc` is the internal frontdoor alias. They are not one app.
- Prior store concepts: Spore Store (`dev.fungos.store`), managed-install catalog, FPL launcher app list, and Palisade public vhosts are four different catalogs. This inventory is the reconciliation, not a fifth store.

## Public host appendix

All 97 probed hostnames. `SSO` is an observation from the unauthenticated response, not a login test. `ERR` includes DNS failure, handshake failure, or timeout; details are in the receipt.

| Public host | Node | HTTP | Edge auth | SSO observation |
|---|---|---|---|---|
| `007.fpl.dev` | batty | 502 | none | not-exercised (origin down) |
| `actual.fpl.dev` | batty | 302 | vouch | redirect-only |
| `admin.gsgmfg.com` | batty | ERR | none | unknown |
| `ai.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `alfalfa.fpl.dev` | agora-one | 302 | vouch(oidc:alfalfa) | redirect-only |
| `api.gsgmfg.com` | batty | ERR | none | unknown |
| `averywagar-blog.fpl.dev` | batty | 200 | none | absent |
| `averywagar-blog.sites.fpl.dev` | batty | ERR | none | unknown |
| `averywagar.com` | batty | 301 | none | app-login/configured-not-exercised |
| `averywagar.fpl.dev` | batty | 200 | none | absent |
| `bb.fpl.dev` | studio | 523 | none | not-exercised (origin down) |
| `blog.fpl.dev` | unknown | 200 | none | absent |
| `btcpay.gsgmfg.com` | batty | ERR | none | unknown |
| `caravan.fpl.dev` | pris | 200 | none | absent |
| `cellar.fpl.dev` | batty | 502 | basic | not-exercised (origin down) |
| `chat.fpl.dev` | batty | 302 | vouch(oidc%3Alibrechat) | redirect-only |
| `colony.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `comfy.fpl.dev` | pris | 302 | vouch(comfy.access) | redirect-only |
| `confluence.fpl.dev` | pris | 404 | none | absent (no app root) |
| `corpus.fpl.dev` | batty | 404 | none | absent (no app root) |
| `crates.fpl.dev` | pris | 200 | none | configured-not-exercised |
| `crm.fpl.dev` | pris | 200 | none | configured-not-exercised |
| `directors.fpl.dev` | studio | 404 | none | absent (no app root) |
| `docs.pedalkernel.com` | batty | 404 | none | absent (no app root) |
| `edgerunner.fpl.dev` | agora-one | 302 | vouch | redirect-only |
| `elmers.fpl.dev` | batty | 302 | vouch(elmers.mcp), vouch | redirect-only |
| `enroll.fpl.dev` | batty | 200 | none | configured-not-exercised |
| `fab.fpl.dev` | agora-one | 302 | vouch(oidc%3Afab) | redirect-only |
| `felicity.fpl.dev` | pris | 401 | none | absent |
| `floor-plan-editor.fpl.dev` | batty | 200 | none | absent |
| `forge.fpl.dev` | pris | 200 | none | absent |
| `forge.gsgmfg.com` | pris | ERR | none | unknown |
| `fosscad.io` | batty | 200 | none | absent |
| `git.fpl.dev` | pris | 200 | none | configured-not-exercised |
| `grafana.fpl.dev` | batty | 302 | none | app-login/configured-not-exercised |
| `gsgadmin.fpl.dev` | batty | 302 | vouch | redirect-only |
| `gsgmfg.com` | batty | ERR | none | unknown |
| `gsgmfg.fpl.dev` | batty | 200 | none | absent |
| `heimdall.fpl.dev` | unknown | 302 | vouch(heimdall.user) | redirect-only |
| `home.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `index.gsgmfg.com` | batty | ERR | none | unknown |
| `invoke.fpl.dev` | unknown | 502 | none | not-exercised (origin down) |
| `invoker.fpl.dev` | batty | 502 | none | not-exercised (origin down) |
| `kroak.fpl.dev` | batty | 523 | none | not-exercised (origin down) |
| `listmonk.fpl.dev` | batty | 200 | none | absent |
| `m.fpl.dev` | unknown | 303 | none | app-login/configured-not-exercised |
| `macro-auth.fpl.dev` | pris | 200 | none | absent |
| `macro.fpl.dev` | pris | 302 | none | app-login/configured-not-exercised |
| `marbles.fpl.dev` | agora-one | 502 | none | not-exercised (origin down) |
| `mcp-bridge.fpl.dev` | unknown | 200 | none | unknown (app-level auth not exercised) |
| `mcp.fpl.dev` | batty | 404 | none | configured-not-exercised (OAuth resource; root has no page; POST /mcp 401) |
| `meridian.fpl.dev` | pris | 200 | none | absent |
| `mm.fpl.dev` | unknown | 200 | none | configured-not-exercised |
| `n8n.fpl.dev` | pris | 502 | none | not-exercised (origin down) |
| `ntfy.fpl.dev` | batty | 523 | none | not-exercised (origin down) |
| `ohm.fpl.dev` | pris | 303 | none | app-login/configured-not-exercised |
| `p.fosscad.io` | batty | 200 | none | absent |
| `panopticon-api.fpl.dev` | pris | ERR | none | unknown |
| `panopticon.fpl.dev` | pris | 401 | basic | absent (basic) |
| `pds.fpl.dev` | pris | 200 | none | absent |
| `pedalkernel-docs.fpl.dev` | batty | 200 | none | absent |
| `pedalkernel.com` | batty | 200 | none | absent |
| `previews.fpl.dev` | studio | 302 | vouch(mcp%3Apreviews.read) | redirect-only |
| `prom.fpl.dev` | batty | 302 | vouch | redirect-only |
| `puget-audio.fpl.dev` | batty | 200 | none | absent |
| `puget.audio` | batty | 200 | none | absent |
| `quote.fpl.dev` | batty | 502 | none | not-exercised (origin down) |
| `radio.fpl.dev` | pris | 200 | none | absent |
| `registry-direct.fpl.dev` | pris | ERR | mtls | unknown |
| `registry.fpl.dev` | pris | 401 | basic | absent (basic) |
| `rfq.fpl.dev` | studio | 302 | vouch(oidc%3Afab) | redirect-only |
| `scheduler.fpl.dev` | batty | 502 | none | not-exercised (origin down) |
| `scribe.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `seattlesynths.com` | batty | 200 | none | absent |
| `seattlesynths.fpl.dev` | batty | 200 | none | absent |
| `sellbird.fpl.dev` | pris | 302 | vouch | redirect-only |
| `shopfloor.fpl.dev` | batty | 502 | none | not-exercised (origin down) |
| `skyreach.fpl.dev` | pris | 502 | none | not-exercised (origin down) |
| `sortinghat.fosscad.io` | batty | 200 | none | absent |
| `spiderweb.fpl.dev` | batty | 200 | none | absent |
| `sso.fpl.dev` | agora-one,batty | 200 | vouch(oidc%3Afab) | login page served; not exercised |
| `stage-cft.gsgmfg.com` | batty | ERR | basic | unknown |
| `static.fpl.dev` | pris | 200 | none | absent |
| `stats.fosscad.io` | batty | 404 | none | absent (no app root) |
| `storage.fpl.dev` | agora-one | 404 | none | absent (no app root) |
| `store.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `storeadmin.fpl.dev` | batty | 302 | vouch | redirect-only |
| `storeapi.fpl.dev` | batty | 404 | none | absent (no app root) |
| `studio.fpl.dev` | batty | 200 | none | absent |
| `tracker.fpl.dev` | batty | 302 | vouch(oidc%3Atracker) | redirect-only |
| `travel.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `twenty.fpl.dev` | unknown | 200 | none | configured-not-exercised |
| `understory.fpl.dev` | batty | 200 | none | absent |
| `warpgate.fpl.dev` | unknown | 404 | none | absent (no app root) |
| `wideline.fpl.dev` | pris | 404 | none | absent (no app root) |
| `wiki.fpl.dev` | batty | 302 | vouch(oidc%3Awiki) | redirect-only |
| `www.averywagar.com` | batty | 301 | none | app-login/configured-not-exercised |

## Internal frontdoor appendix

Unique `.myc` hosts from the three reachable frontdoor route files. Route-file node is not always the backend node (`travel.myc` is routed by Studio to `agora-one`). Public mapping is the Palisade/observed hostname that fronts the same app where one is configured; `—` means no public vhost found.

| Internal host | Node(s) | Internal HTTP | Public mapping |
|---|---|---|---|
| `agent.myc` | studio | 200 | — |
| `ai.myc` | agora-one, pris, studio | 404 | ai.fpl.dev (404) |
| `api.myc` | agora-one, pris, studio | 404 | ai.fpl.dev (404) |
| `arborist.myc` | studio | 200 | — |
| `brief.myc` | studio | 200 | — |
| `cal.myc` | studio | 200 | — |
| `colony.myc` | studio | 200 | colony.fpl.dev (404) |
| `confluence.myc` | studio | 404 | confluence.fpl.dev (404) |
| `contacts.myc` | studio | 200 | — |
| `deadwax.myc` | studio | 200 | — |
| `docs-legacy.myc` | studio | 403 | — |
| `docs.myc` | studio | 403 | — |
| `drawbridge.dev.myc` | studio | 200 | — |
| `elmers.myc` | agora-one | not probed | elmers.fpl.dev (302) |
| `espocrm.myc` | pris | not probed | crm.fpl.dev (200) |
| `files.myc` | studio | 200 | — |
| `fleet.myc` | studio | 200 | directors.fpl.dev (404) |
| `home.myc` | agora-one, pris, studio | 200 | home.fpl.dev (404) |
| `hue.myc` | studio | 200 | — |
| `mail.myc` | agora-one, studio | 200 | — |
| `manavault.myc` | studio | 200 | — |
| `marbles.myc` | studio | 200 | marbles.fpl.dev (502) |
| `mcp.myc` | agora-one, pris, studio | 406 | mcp.fpl.dev (404 root; POST /mcp 401) |
| `notes.myc` | studio | 200 | — |
| `ornament.myc` | studio | 200 | — |
| `phonebook.myc` | studio | 200 | — |
| `pulse.myc` | studio | 502 | — |
| `readiness.myc` | studio | 200 | — |
| `redux.myc` | studio | 502 | — |
| `rfq.myc` | studio | 403 | rfq.fpl.dev (302) |
| `rfscout.myc` | studio | 502 | — |
| `rooms.myc` | studio | 502 | — |
| `scribe.myc` | agora-one, studio | 403 | scribe.fpl.dev (404) |
| `search.myc` | studio | 502 | — |
| `sfx.myc` | studio | 502 | — |
| `sheets.myc` | studio | 403 | — |
| `store.myc` | studio | 502 | store.fpl.dev (404) |
| `studio.myc` | studio | 200 | studio.fpl.dev is a different app |
| `term.myc` | studio | 502 | — |
| `tools.myc` | pris | not probed | — |
| `transmog.myc` | studio | 403 | — |
| `travel.myc` | studio | 200 | travel.fpl.dev (404) |
| `viewer.myc` | studio | 403 | — |
| `webhook.myc` | agora-one, pris, studio | 502 | — |
| `wiki.myc` | studio | 502 | wiki.fpl.dev (302) |
| `worklog.myc` | studio | 502 | — |
| `x.myc` | studio | 200 | — |

## SSO verification detail

- **Actual completed login:** none performed in this audit. No credentials were used and no login form was submitted.
- **Redirect-only:** 16 public hosts sent an unauthenticated request to `https://sso.fpl.dev/...` with a redirect/state/PKCE query. This proves ingress+client wiring, not a usable session.
- **App-level configured:** FPL Auth client rows exist for LibreChat, Grafana, EspoCRM, Kellnr, Actual, Alfalfa, JARVIS/enroll, Marbles, Gitea, Mattermost, Twenty, Mycelium Desktop, Mycelium MCP, and TREK. Of these, Grafana, Gitea, Mycelium Desktop, and TREK also showed an app login route that redirects to the SSO authorization endpoint.
- **Public site / no SSO:** 26 public hosts returned 200 without an edge challenge; examples include `crates.fpl.dev`, `crm.fpl.dev` (app login page), `twenty.fpl.dev`, `mm.fpl.dev`, `studio.fpl.dev`, `spiderweb.fpl.dev`, `floor-plan-editor.fpl.dev`, `listmonk.fpl.dev`.
- **Basic / mTLS:** `registry.fpl.dev`, `panopticon.fpl.dev`, `cellar.fpl.dev`, `stage-cft.gsgmfg.com` use basic; `registry-direct.fpl.dev` uses mTLS and presented a self-signed chain to a normal TLS probe.
- **Protocol evidence:** `https://sso.fpl.dev/.well-known/openid-configuration` returned 200 with issuer `https://sso.fpl.dev`; `https://mcp.fpl.dev/.well-known/oauth-protected-resource/mcp` returned 200; `https://travel.myc/.well-known/oauth-protected-resource/mcp` returned 200; `https://travel.myc/api/auth/oidc/login` returned 302 to `sso.fpl.dev/authorize` with PKCE. These are configuration/redirect checks, not completed logins.
- **TLS:** all public probes that returned an HTTP status used a certificate chain accepted by the host trust store. Exceptions: `averywagar-blog.sites.fpl.dev` failed TLS handshake; `registry-direct.fpl.dev` presented a self-signed chain; `gsgmfg.com`/`*.gsgmfg.com` did not resolve from this network; `panopticon-api.fpl.dev` timed out after DNS resolution.

## Receipt

- Audit time: 2026-12-02; public probe start recorded in the local shell session; no write to Palisade, Cloudflare, DNS, frontdoor routes, FPL Auth clients, or Spore installs.
- Commands used: `loam status --json`; `mycelium managed list --catalog packaging/managed --json`; `read ~/.mycelium/managed/**/receipt.json`; `jq` over `~/.mycelium/frontdoor/routes.json` on Studio/agora-one/pris; `curl` unauthenticated HEAD/GET to public and internal hosts; `dig` A/AAAA; read-only SQLite SELECT on FPL Auth DB; `tomllib` read of Palisade config; Docker `ps` name/image/port observations.
- Negative/limitations: Neo and beachhead local state unknown; three Cloudflare 523 and ten 502 origins were not repaired; ten ERR hosts were not retried with alternate network paths; no actual SSO login was exercised; no FPL Auth client secret, token, cookie, or private endpoint was copied into this document.
- Canonical artifact: this file. No new database, registry, or ingress record was created.


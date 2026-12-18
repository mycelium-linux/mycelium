# Geode connector bridge (GitHub first)

Status: typed broker core + `geoded` socket wiring + fixture tests. The
existing encrypted store, same-UID socket, FPL Auth account vault, and identity
authority are reused; no new server or provider token copy is introduced.

## Contract

`geode-connectors` defines the typed connector context:

- authenticated `issuer` + `subject` + `principal` + `tenant`/workspace and
  optional `project`;
- explicit `personal`/`shared` grant entries (`owner_kind`, `owner_id`,
  operation allowlist, expiry);
- current consent entries bound to `CONSENT_REVISION = 1`;
- caller MCP scopes (`mcp:read`, `mcp:dispatch`).

Tool discovery filters by connection status, caller scope, explicit grant, and
current consent. Invocation re-checks the same tuple, asks FPL Auth's existing
vault for the connection token, invokes the provider inside the broker process,
and drops the token. A returned result/error never contains the token.

## GitHub operations

- `github.identity` (read, OAuth `read:user`/`user`/`user:email`)
- `github.repo.get` (read, OAuth `repo`)
- `github.issue.create` (write, OAuth `repo`, for disposable sandbox fixtures)

The adapter validates `owner/name` repository syntax and supports injected or
loopback fixture API URLs. It never shells out to `gh`.

## Existing geoded protocol

`geoded` keeps `lease` unchanged and adds backward-compatible requests:

- `connector_status`
- `connector_list`
- `connector_invoke` (optional `idempotency_key`)

Connector config is an explicit `--connector-config FILE` (or
`GEODE_CONNECTOR_CONFIG`); it contains URLs and an environment variable name for
the existing FPL Auth credential-client secret, never that secret itself. Live
provider tokens remain in FPL Auth's existing encrypted connection vault, not in
Geode or configuration.

## Evidence / tests

`cargo test -p geode-connectors` covers two distinct fixture identities and
credentials, cross-principal/grant denial, consent revision filtering, scope
denial, revocation/missing statuses, write idempotency replay, and an HTTP
fixture of the FPL Auth typed endpoints with redacted Debug output.

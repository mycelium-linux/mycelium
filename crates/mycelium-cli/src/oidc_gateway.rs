use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::{Future, IntoFuture};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use mycelium_peer_protocol::AccessStatement;
use myceliumd::client::Client;
use myceliumd::protocol::Request;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub(crate) struct GatewayState {
    issuer: Arc<str>,
    audience: Arc<str>,
    ca: Arc<PathBuf>,
    enrollment_ca: Option<Arc<PathBuf>>,
    client_id: Arc<str>,
    client_secret: Arc<str>,
    callback_url: Arc<str>,
    invite_store: Arc<PathBuf>,
    invite_lock: Arc<tokio::sync::Mutex<()>>,
    access_publisher: Option<Arc<dyn AccessPublisher>>,
    pending: Arc<Mutex<HashMap<String, Pending>>>,
}

/// Publishes the signed access grant bound to a redeemed invitation.
///
/// Error strings carry a class prefix the redeem handler maps to a status:
/// `unavailable:` (no reachable daemon, 503), `rejected:` (daemon refused
/// the publish, 403); anything else is an internal failure (500).
pub(crate) trait AccessPublisher: Send + Sync {
    fn publish<'a>(
        &'a self,
        statement: &'a AccessStatement,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

/// Production publisher: hands the statement to the already-running local
/// daemon, which signs it with `signer` and gossips the record. Never
/// autostarts a daemon: a spawned daemon would lack `MYCELIUM_ACCESS_KEYS`
/// (and any authority delegation), so its publish would strand unauthorized
/// instead of failing against the authorized daemon the operator runs.
pub(crate) struct DaemonAccessPublisher {
    signer: PathBuf,
}

impl AccessPublisher for DaemonAccessPublisher {
    fn publish<'a>(
        &'a self,
        statement: &'a AccessStatement,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let root = temporary_root();
            fs::create_dir_all(&root)
                .map_err(|error| format!("stage access grant statement: {error}"))?;
            let result = async {
                let path = root.join("grant-statement.json");
                let body = serde_json::to_vec(statement)
                    .map_err(|error| format!("encode access grant statement: {error}"))?;
                write_private(&path, &body)?;
                let mut client = Client::try_connect().await.map_err(|error| {
                    format!(
                        "unavailable: publish access grant: no running mycelium daemon: {error}"
                    )
                })?;
                client
                    .call(&Request::AccessPublish {
                        statement: path_string(&path)?,
                        signing_key: path_string(&self.signer)?,
                        write: true,
                        dry_run: false,
                    })
                    .await
                    .map_err(|error| format!("rejected: publish access grant: {error}"))?;
                Ok(())
            }
            .await;
            let _ = fs::remove_dir_all(&root);
            result
        })
    }
}

fn write_private(path: &Path, body: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|error| format!("stage access grant statement {}: {error}", path.display()))?;
    file.write_all(body)
        .map_err(|error| format!("stage access grant statement {}: {error}", path.display()))
}

const SIGNER_BOOTSTRAP: &str = "bootstrap one with `mycelium access keygen --path \
    ~/.mycelium/access.key --write`, put the signer public key in the daemon's \
    MYCELIUM_ACCESS_KEYS (or an authority AccessPublish delegation), and pass \
    --access-signing-key PATH if it lives elsewhere";

/// Resolve the access-grant signer: `--access-signing-key PATH` wins, then
/// env `MYCELIUM_ACCESS_SIGNING_KEY` (a path only, never key material in
/// env), then `$MYCELIUM_HOME/access.key` when it exists. An explicit
/// flag/env naming a missing file is a hard error; an absent default is
/// `None` (OIDC-only / peer-only serving keeps working, invite redeem that
/// issues SSH then fails loud).
///
/// Geode follow-on seam (labelled, not faked): resolution returns a path
/// today because the daemon reads the signer file itself, so custody is
/// gateway-host disk at 0600 plus the same-user daemon. A Geode variant
/// later leases key material to a 0600 tmpfile for the publish call, or a
/// signing-oracle protocol change removes the file entirely.
pub(crate) fn resolve_access_signer(args: &[String]) -> Result<Option<PathBuf>, String> {
    resolve_access_signer_from(
        value(args, "--access-signing-key"),
        std::env::var("MYCELIUM_ACCESS_SIGNING_KEY").ok(),
        myceliumd::home_dir().join("access.key"),
    )
}

fn resolve_access_signer_from(
    flag: Option<&str>,
    env: Option<String>,
    default: PathBuf,
) -> Result<Option<PathBuf>, String> {
    if let Some(path) = flag {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(format!(
                "--access-signing-key {} does not exist; {SIGNER_BOOTSTRAP}",
                path.display()
            ));
        }
        return Ok(Some(path));
    }
    if let Some(path) = env.filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(format!(
                "MYCELIUM_ACCESS_SIGNING_KEY {} does not exist; {SIGNER_BOOTSTRAP}",
                path.display()
            ));
        }
        return Ok(Some(path));
    }
    Ok(default.is_file().then_some(default))
}

pub(crate) fn access_publisher(
    args: &[String],
) -> Result<Option<Arc<dyn AccessPublisher>>, String> {
    Ok(resolve_access_signer(args)?
        .map(|signer| Arc::new(DaemonAccessPublisher { signer }) as Arc<dyn AccessPublisher>))
}

/// Pair serving modes that issue SSH access must prove a signer up front,
/// before minting, instead of stranding a claim that cannot redeem.
pub(crate) fn require_access_publisher(
    args: &[String],
) -> Result<Arc<dyn AccessPublisher>, String> {
    access_publisher(args)?.ok_or_else(|| {
        format!(
            "pairing that issues SSH access publishes a signed access grant on \
             redeem and needs an access signing key; {SIGNER_BOOTSTRAP}"
        )
    })
}

/// The grant bound to one use of an invitation. Deterministic per use:
/// `invite-{id}-{remaining_uses}` (pre-decrement), so a retry of the same
/// use republishes the same grant id (duplicate records coexist; revoke by
/// grant id covers all) and multi-use invitations get distinct ids. Serial
/// matches the issued certificate. Roles/unix_users come from the
/// invitation; scopes/resource_roles/oidc fields stay empty because the
/// invite carries none (host-set RBAC is per-host policy, not invented
/// here). The presented key is normalized to its first two fields and must
/// use an algorithm daemon grant validation accepts.
pub(crate) fn grant_statement(
    invitation: &crate::invite::Invitation,
    presented_key: &str,
    now: u64,
) -> Result<AccessStatement, String> {
    let mut fields = presented_key.split_whitespace();
    let algorithm = fields.next().unwrap_or_default();
    let material = fields.next().unwrap_or_default();
    let allowed = algorithm == "ssh-ed25519"
        || algorithm.starts_with("ecdsa-sha2-")
        || algorithm == "sk-ssh-ed25519@openssh.com";
    if !allowed || material.is_empty() {
        return Err(format!(
            "presented SSH public key algorithm `{algorithm}` cannot be bound \
             to an access grant; use ssh-ed25519, ecdsa-sha2-*, or \
             sk-ssh-ed25519@openssh.com"
        ));
    }
    Ok(AccessStatement::Grant {
        grant_id: format!("invite-{}-{}", invitation.id, invitation.remaining_uses),
        principal: invitation.name.clone(),
        serial: invitation
            .serial
            .wrapping_add(invitation.remaining_uses as u64),
        roles: invitation.roles.clone(),
        scopes: Vec::new(),
        unix_users: invitation.unix_users.clone(),
        unix_ids: BTreeMap::new(),
        ssh_public_keys: vec![format!("{algorithm} {material}")],
        oidc_audiences: Vec::new(),
        oidc_ssh_key_exchange: false,
        resource_roles: BTreeMap::new(),
        not_before: now.saturating_sub(30),
        not_after: now.saturating_add(invitation.credential_ttl),
    })
}

fn grant_id(statement: &AccessStatement) -> Option<String> {
    match statement {
        AccessStatement::Grant { grant_id, .. } => Some(grant_id.clone()),
        AccessStatement::Revoke { .. } => None,
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct IssueRequest {
    token: String,
    public_key: String,
    #[serde(default)]
    grant: Option<String>,
    #[serde(default = "default_ttl")]
    ttl: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct IssueResponse {
    certificate: String,
    principal: String,
    expires_at: u64,
}

struct Pending {
    poll_secret: String,
    request: IssueRequest,
    result: Option<Result<IssueResponse, String>>,
}

#[derive(Serialize, Deserialize)]
struct StartResponse {
    authorization_url: String,
    request_id: String,
    poll_secret: String,
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: String,
    state: String,
}

#[derive(Deserialize, Serialize)]
struct StartRequest {
    public_key: String,
    #[serde(default)]
    grant: Option<String>,
    #[serde(default = "default_ttl")]
    ttl: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Deserialize)]
struct ProviderFile {
    providers: HashMap<String, CredentialProvider>,
}

#[derive(Deserialize)]
struct CredentialProvider {
    issuer: String,
    audience: String,
    credential_process: Vec<String>,
}

pub async fn serve(args: &[String]) -> Result<Vec<String>, String> {
    require_write(args)?;
    let listen = required(args, "--listen")?
        .parse::<SocketAddr>()
        .map_err(|e| format!("invalid gateway listen address: {e}"))?;
    if !listen.ip().is_loopback() {
        return Err(
            "OIDC gateway only binds loopback; publish it through an HTTPS reverse proxy".into(),
        );
    }
    let issuer = required(args, "--issuer")?.trim_end_matches('/').to_owned();
    let audience = required(args, "--audience")?.to_owned();
    let ca = PathBuf::from(required(args, "--ca")?);
    let client_id = required(args, "--client-id")?.to_owned();
    if client_id != audience {
        return Err("OIDC audience must equal the gateway's registered client ID".into());
    }
    let client_secret_env = required(args, "--client-secret-env")?;
    let client_secret = std::env::var(client_secret_env).map_err(|_| {
        format!("OIDC client secret environment variable `{client_secret_env}` is not set")
    })?;
    let callback_url = required(args, "--callback-url")?.to_owned();
    let invite_store = crate::invite::store_path(args);
    // Optional at startup so OIDC-only deployments keep working; an invite
    // redeem that issues SSH fails loud (503) when no signer resolved.
    let access_publisher = access_publisher(args)?;
    if !ca.is_file() {
        return Err(format!(
            "SSH CA private key {} does not exist",
            ca.display()
        ));
    }
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("bind OIDC gateway {listen}: {e}"))?;
    let state = GatewayState {
        issuer: issuer.into(),
        audience: audience.into(),
        ca: Arc::new(ca),
        enrollment_ca: None,
        client_id: client_id.into(),
        client_secret: client_secret.into(),
        callback_url: callback_url.into(),
        invite_store: Arc::new(invite_store),
        invite_lock: Arc::new(tokio::sync::Mutex::new(())),
        access_publisher,
        pending: Arc::new(Mutex::new(HashMap::new())),
    };
    let app = Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/v1/ssh/issue", post(issue))
        .route("/v1/oidc/start", post(start))
        .route("/v1/oidc/callback", get(callback))
        .route("/v1/oidc/status/{id}", get(status))
        .route("/v1/invite/redeem", post(redeem_invite))
        .with_state(state);
    eprintln!("mycelium OIDC gateway listening on http://{listen}; HTTPS termination is required");
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("serve OIDC gateway: {e}"))?;
    Ok(Vec::new())
}

pub(crate) async fn serve_pairing(
    listen: SocketAddr,
    ca: PathBuf,
    enrollment_ca: PathBuf,
    invite_store: PathBuf,
    invitation_id: String,
    expires_at: u64,
    access_publisher: Option<Arc<dyn AccessPublisher>>,
) -> Result<(), String> {
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|error| format!("bind pairing listener {listen}: {error}"))?;
    let state = pairing_state(ca, enrollment_ca, invite_store.clone(), access_publisher);
    let app = Router::new()
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .route("/v1/invite/redeem", post(redeem_invite))
        .with_state(state);
    let server = axum::serve(listener, app).into_future();
    tokio::pin!(server);
    loop {
        tokio::select! {
            result = &mut server => {
                return result.map_err(|error| format!("serve pairing listener: {error}"));
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                if pairing_finished(&invite_store, &invitation_id, expires_at)? { return Ok(()); }
            }
        }
    }
}

pub(crate) fn pairing_state(
    ca: PathBuf,
    enrollment_ca: PathBuf,
    invite_store: PathBuf,
    access_publisher: Option<Arc<dyn AccessPublisher>>,
) -> GatewayState {
    GatewayState {
        issuer: "pairing".into(),
        audience: "pairing".into(),
        ca: Arc::new(ca),
        enrollment_ca: Some(Arc::new(enrollment_ca)),
        client_id: "pairing".into(),
        client_secret: "pairing".into(),
        callback_url: "pairing".into(),
        invite_store: Arc::new(invite_store.clone()),
        invite_lock: Arc::new(tokio::sync::Mutex::new(())),
        access_publisher,
        pending: Arc::new(Mutex::new(HashMap::new())),
    }
}

pub(crate) fn pairing_finished(store: &Path, id: &str, expires_at: u64) -> Result<bool, String> {
    let store = crate::invite::load(store)?;
    let consumed = store
        .invitations
        .iter()
        .find(|invitation| invitation.id == id)
        .is_none_or(|invitation| invitation.remaining_uses == 0);
    if consumed {
        return Ok(true);
    }
    if crate::invite::now()? >= expires_at {
        return Err("pairing claim expired before redemption".into());
    }
    Ok(false)
}

#[cfg(feature = "iroh-sync")]
pub(crate) async fn redeem_pair_request(
    state: GatewayState,
    request: crate::invite::RedeemRequest,
) -> Result<crate::invite::RedeemResponse, String> {
    redeem_invite(State(state), Json(request))
        .await
        .map(|Json(value)| value)
        .map_err(|(status, Json(error))| {
            format!("claim gateway returned {status}: {}", error.error)
        })
}

async fn redeem_invite(
    State(state): State<GatewayState>,
    Json(request): Json<crate::invite::RedeemRequest>,
) -> Result<Json<crate::invite::RedeemResponse>, (StatusCode, Json<ErrorResponse>)> {
    if request.claim.len() > 128
        || request.public_key.len() > 16 * 1024
        || request
            .peer_csr
            .as_ref()
            .is_some_and(|csr| csr.len() > 32 * 1024)
    {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request too large",
        ));
    }
    // Tokio mutex: the guard is held across the grant publish await so a
    // use is never double-spent between publish and decrement.
    let _guard = state.invite_lock.lock().await;
    let now = crate::invite::now()
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let mut store = crate::invite::load(&state.invite_store)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    let claim_hash = crate::invite::claim_hash(&request.claim);
    let index = store
        .invitations
        .iter()
        .position(|invite| invite.code_hash == claim_hash)
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "invalid claim"))?;
    let invitation = store.invitations[index].clone();
    if invitation.expires_at <= now || invitation.remaining_uses == 0 {
        return Err(api_error(StatusCode::GONE, "claim expired or consumed"));
    }
    // A grant is published iff an SSH certificate is issued: access kind
    // always, peer only with unix_users. Building it here rejects a
    // presented key the daemon would refuse (e.g. rsa) before any cert is
    // issued; publishing happens after issue, before the use is spent.
    let statement = if invitation.kind == crate::invite::InvitationKind::Access
        || !invitation.unix_users.is_empty()
    {
        Some(
            grant_statement(&invitation, &request.public_key, now)
                .map_err(|error| api_error(StatusCode::FORBIDDEN, error))?,
        )
    } else {
        None
    };
    let root = temporary_root();
    fs::create_dir_all(&root)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let ttl = invitation.credential_ttl;
    let result = (|| -> Result<(String, Option<crate::invite::PeerEnrollment>), String> {
        if invitation.kind == crate::invite::InvitationKind::Peer {
            let csr = request
                .peer_csr
                .as_deref()
                .ok_or("peer invitation requires a certificate signing request")?;
            let ca = state
                .enrollment_ca
                .as_deref()
                .ok_or("peer enrollment is unavailable on this gateway")?;
            let site = invitation
                .site
                .clone()
                .ok_or("peer invitation has no site")?;
            let node_certificate =
                crate::enroll::sign_csr(ca, csr, &invitation.name, &site, &root)?;
            let ca_certificate = fs::read_to_string(ca.join("ca.pem"))
                .map_err(|error| format!("read mesh CA: {error}"))?;
            let certificate = if invitation.unix_users.is_empty() {
                String::new()
            } else {
                if request.public_key.is_empty() {
                    return Err("peer invitation with SSH roles requires a public key".into());
                }
                let public_key = root.join("user.pub");
                let certificate = root.join("user-cert.pub");
                fs::write(&public_key, request.public_key.as_bytes())
                    .map_err(|error| format!("stage SSH public key: {error}"))?;
                crate::ssh_access::issue_for_invite(
                    &public_key,
                    &state.ca,
                    &certificate,
                    &invitation.id,
                    &invitation.name,
                    invitation
                        .serial
                        .wrapping_add(invitation.remaining_uses as u64),
                    &invitation.unix_users,
                    &invitation.roles,
                    ttl,
                )?;
                fs::read_to_string(certificate)
                    .map_err(|error| format!("read issued SSH certificate: {error}"))?
            };
            return Ok((
                certificate,
                Some(crate::invite::PeerEnrollment {
                    ca_certificate,
                    node_certificate,
                    site,
                    peers: invitation.peers.clone(),
                    roles: invitation.roles.clone(),
                }),
            ));
        }
        let public_key = root.join("user.pub");
        let certificate = root.join("user-cert.pub");
        fs::write(&public_key, request.public_key.as_bytes())
            .map_err(|error| format!("stage SSH public key: {error}"))?;
        crate::ssh_access::issue_for_invite(
            &public_key,
            &state.ca,
            &certificate,
            &invitation.id,
            &invitation.name,
            invitation
                .serial
                .wrapping_add(invitation.remaining_uses as u64),
            &invitation.unix_users,
            &invitation.roles,
            ttl,
        )?;
        let certificate = fs::read_to_string(&certificate)
            .map_err(|error| format!("read issued SSH certificate: {error}"))?;
        Ok((certificate, None))
    })();
    let _ = fs::remove_dir_all(&root);
    let (certificate, peer) = result.map_err(|error| api_error(StatusCode::FORBIDDEN, error))?;
    // Publish-on-redeem: the bound grant must land before the use is spent.
    // Any failure discards the certificate with the temp root and leaves
    // remaining_uses untouched, so the same claim can retry (same grant id).
    let grant = match &statement {
        Some(statement) => {
            let publisher = state.access_publisher.as_ref().ok_or_else(|| {
                api_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    format!(
                        "invite redeem issues SSH access and must publish a signed \
                         access grant, but no access signing key is configured; \
                         {SIGNER_BOOTSTRAP}"
                    ),
                )
            })?;
            publisher.publish(statement).await.map_err(|error| {
                let status = if error.starts_with("unavailable:") {
                    StatusCode::SERVICE_UNAVAILABLE
                } else if error.starts_with("rejected:") {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                api_error(status, error)
            })?;
            grant_id(statement)
        }
        None => None,
    };
    store.invitations[index].remaining_uses -= 1;
    crate::invite::save(&state.invite_store, &store)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error))?;
    Ok(Json(crate::invite::RedeemResponse {
        certificate,
        invitation: invitation.id,
        principal: invitation.name,
        expires_at: now.saturating_add(ttl),
        peer,
        grant,
    }))
}

async fn issue(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Json(mut request): Json<IssueRequest>,
) -> Result<Json<IssueResponse>, (StatusCode, Json<ErrorResponse>)> {
    if headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_none_or(|value| !value.starts_with("application/json"))
    {
        return Err(api_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "JSON required",
        ));
    }
    if request.token.len() > 64 * 1024 || request.public_key.len() > 16 * 1024 {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request too large",
        ));
    }
    let identity = crate::oidc::verify_token(&state.issuer, &state.audience, &request.token, None)
        .await
        .map_err(|error| api_error(StatusCode::UNAUTHORIZED, error))?;
    request.token.clear();

    let mut client = Client::connect()
        .await
        .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    let access = client
        .call(&Request::AccessList)
        .await
        .map_err(|error| api_error(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
    let root = temporary_root();
    fs::create_dir_all(&root)
        .map_err(|error| api_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let key_path = root.join("user.pub");
    let certificate_path = root.join("user-cert.pub");
    let result = (|| {
        fs::write(&key_path, request.public_key.as_bytes())
            .map_err(|error| format!("stage SSH public key: {error}"))?;
        let mut args = vec![
            "ssh-issue".into(),
            "--public-key".into(),
            path_string(&key_path)?,
            "--ca".into(),
            path_string(&state.ca)?,
            "--path".into(),
            path_string(&certificate_path)?,
            "--ttl".into(),
            request.ttl,
            "--write".into(),
        ];
        if let Some(grant) = request.grant {
            args.extend(["--grant".into(), grant]);
        }
        crate::ssh_access::issue_for_oidc(
            &args,
            &access,
            &identity.principal,
            &state.audience,
            identity.expires_at,
        )?;
        fs::read_to_string(&certificate_path)
            .map_err(|error| format!("read issued SSH certificate: {error}"))
    })();
    let _ = fs::remove_dir_all(&root);
    let certificate = result.map_err(|error| api_error(StatusCode::FORBIDDEN, error))?;
    Ok(Json(IssueResponse {
        certificate,
        principal: identity.principal,
        expires_at: identity.expires_at,
    }))
}

async fn start(
    State(state): State<GatewayState>,
    Json(body): Json<StartRequest>,
) -> Result<Json<StartResponse>, (StatusCode, Json<ErrorResponse>)> {
    if body.public_key.len() > 16 * 1024 {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "public key too large",
        ));
    }
    let request_id = random_secret();
    let poll_secret = random_secret();
    state
        .pending
        .lock()
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pending lock poisoned"))?
        .insert(
            request_id.clone(),
            Pending {
                poll_secret: poll_secret.clone(),
                request: IssueRequest {
                    token: String::new(),
                    public_key: body.public_key,
                    grant: body.grant,
                    ttl: body.ttl,
                },
                result: None,
            },
        );
    let mut url = reqwest::Url::parse(&format!("{}/authorize", state.issuer))
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &state.client_id)
        .append_pair("redirect_uri", &state.callback_url)
        .append_pair("scope", "openid email profile")
        .append_pair("state", &request_id);
    Ok(Json(StartResponse {
        authorization_url: url.into(),
        request_id,
        poll_secret,
    }))
}

async fn callback(
    State(state): State<GatewayState>,
    Query(query): Query<CallbackQuery>,
) -> Result<&'static str, (StatusCode, Json<ErrorResponse>)> {
    if !state
        .pending
        .lock()
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pending lock poisoned"))?
        .contains_key(&query.state)
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "unknown or expired OIDC state",
        ));
    }
    let token_response = reqwest::Client::new()
        .post(format!("{}/token", state.issuer))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", query.code.as_str()),
            ("client_id", &state.client_id),
            ("client_secret", &state.client_secret),
            ("redirect_uri", &state.callback_url),
        ])
        .send()
        .await
        .map_err(|e| api_error(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let token_json: serde_json::Value = token_response
        .json()
        .await
        .map_err(|e| api_error(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let token = token_json["id_token"]
        .as_str()
        .ok_or_else(|| {
            api_error(
                StatusCode::UNAUTHORIZED,
                "OIDC token response has no id_token",
            )
        })?
        .to_owned();
    let mut request = {
        let mut pending = state
            .pending
            .lock()
            .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pending lock poisoned"))?;
        pending
            .get_mut(&query.state)
            .ok_or_else(|| api_error(StatusCode::BAD_REQUEST, "unknown OIDC state"))?
            .request
            .clone()
    };
    request.token = token;
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    let result = issue(State(state.clone()), headers, Json(request))
        .await
        .map(|Json(value)| value)
        .map_err(|(_, Json(error))| error.error);
    state
        .pending
        .lock()
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pending lock poisoned"))?
        .get_mut(&query.state)
        .unwrap()
        .result = Some(result);
    Ok("Mycelium authentication complete. You may close this window.")
}

async fn status(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<serde_json::Value>), (StatusCode, Json<ErrorResponse>)> {
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "poll secret required"))?;
    let mut pending = state
        .pending
        .lock()
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "pending lock poisoned"))?;
    let item = pending
        .get(&id)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "join request not found"))?;
    if item.poll_secret != bearer {
        return Err(api_error(StatusCode::UNAUTHORIZED, "invalid poll secret"));
    }
    match item.result.clone() {
        None => Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status":"pending"})),
        )),
        Some(Ok(value)) => {
            pending.remove(&id);
            Ok((StatusCode::OK, Json(serde_json::to_value(value).unwrap())))
        }
        Some(Err(error)) => {
            pending.remove(&id);
            Err(api_error(StatusCode::FORBIDDEN, error))
        }
    }
}

pub async fn join(args: &[String]) -> Result<Vec<String>, String> {
    require_write(args)?;
    let gateway = required(args, "--gateway")?.trim_end_matches('/');
    validate_gateway_url(gateway)?;
    let public_key_path = required(args, "--public-key")?;
    let public_key = fs::read_to_string(public_key_path)
        .map_err(|e| format!("read SSH public key {public_key_path}: {e}"))?;
    let certificate_path = Path::new(required(args, "--certificate")?);
    if certificate_path.exists() {
        return Err(format!(
            "refusing to replace existing SSH certificate {}",
            certificate_path.display()
        ));
    }
    let client = reqwest::Client::new();
    let configured_token = value(args, "--provider")
        .map(|provider| credential_process(args, provider))
        .transpose()?;
    let response = if let Some((token, provider)) = configured_token {
        crate::oidc::verify_token(&provider.issuer, &provider.audience, &token, None).await?;
        client
            .post(format!("{gateway}/v1/ssh/issue"))
            .json(&IssueRequest {
                token,
                public_key,
                grant: value(args, "--grant").map(str::to_owned),
                ttl: value(args, "--ttl").unwrap_or("8h").to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("request SSH certificate from gateway: {e}"))?
    } else if let Some(token_env) = value(args, "--token-env") {
        let token = std::env::var(token_env)
            .map_err(|_| format!("OIDC token environment variable `{token_env}` is not set"))?;
        client
            .post(format!("{gateway}/v1/ssh/issue"))
            .json(&IssueRequest {
                token,
                public_key,
                grant: value(args, "--grant").map(str::to_owned),
                ttl: value(args, "--ttl").unwrap_or("8h").to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("request SSH certificate from gateway: {e}"))?
    } else {
        let started = client
            .post(format!("{gateway}/v1/oidc/start"))
            .json(&StartRequest {
                public_key,
                grant: value(args, "--grant").map(str::to_owned),
                ttl: value(args, "--ttl").unwrap_or("8h").to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("start OIDC join: {e}"))?;
        if !started.status().is_success() {
            return Err(format!(
                "OIDC gateway refused join start: {}",
                started.status()
            ));
        }
        let started: StartResponse = started
            .json()
            .await
            .map_err(|e| format!("decode join start: {e}"))?;
        eprintln!(
            "Open this URL to authenticate:\n{}",
            started.authorization_url
        );
        open_browser(&started.authorization_url);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let polled = client
                .get(format!("{gateway}/v1/oidc/status/{}", started.request_id))
                .bearer_auth(&started.poll_secret)
                .send()
                .await
                .map_err(|e| format!("poll OIDC join: {e}"))?;
            if polled.status() == StatusCode::ACCEPTED {
                continue;
            }
            break polled;
        }
    };
    if !response.status().is_success() {
        let status = response.status();
        let error = response
            .json::<ErrorResponse>()
            .await
            .map(|body| body.error)
            .unwrap_or_else(|_| "gateway returned an unreadable error".into());
        return Err(format!("OIDC gateway returned {status}: {error}"));
    }
    let issued = response
        .json::<IssueResponse>()
        .await
        .map_err(|e| format!("decode OIDC gateway response: {e}"))?;
    if let Some(parent) = certificate_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let staging = certificate_path.with_extension("mycelium-staging");
    fs::write(&staging, issued.certificate)
        .map_err(|e| format!("write staged SSH certificate {}: {e}", staging.display()))?;
    fs::rename(&staging, certificate_path).map_err(|e| {
        format!(
            "install SSH certificate {}: {e}",
            certificate_path.display()
        )
    })?;
    Ok(vec![format!(
        "joined as {}; wrote {} (OIDC token expires at {})",
        issued.principal,
        certificate_path.display(),
        issued.expires_at
    )])
}

pub async fn redeem(args: &[String]) -> Result<Vec<String>, String> {
    require_write(args)?;
    let packaged = crate::packaged::current()?;
    if value(args, "--peer-csr").is_some() && packaged {
        let home = value(args, "--home")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(crate::packaged::HOME));
        crate::packaged::validate(
            &home,
            args.iter().any(|argument| argument == "--system-service"),
        )?;
        if home.join("pki/node-key.pem").exists() || home.join("node.env").exists() {
            return Err("refusing a new packaged peer claim over an existing identity; use setup --packaged --repair".into());
        }
    }
    let gateway = required(args, "--gateway")?.trim_end_matches('/');
    if !gateway.starts_with("iroh-pair:") {
        validate_gateway_url(gateway)?;
    }
    let claim = required(args, "--claim")?;
    let public_key = value(args, "--public-key")
        .map(fs::read_to_string)
        .transpose()
        .map_err(|error| format!("read SSH public key: {error}"))?
        .unwrap_or_default();
    let peer_csr = value(args, "--peer-csr")
        .map(fs::read_to_string)
        .transpose()
        .map_err(|error| format!("read peer CSR: {error}"))?;
    if public_key.is_empty() && peer_csr.is_none() {
        return Err("redeem needs --public-key, --peer-csr, or both".into());
    }
    let certificate_path = value(args, "--certificate").map(Path::new);
    if certificate_path.is_some_and(Path::exists) {
        return Err(format!(
            "refusing to replace existing SSH certificate {}",
            certificate_path.expect("checked above").display()
        ));
    }
    let request = crate::invite::RedeemRequest {
        claim: claim.to_owned(),
        public_key,
        peer_csr,
    };
    if gateway.starts_with("iroh-pair:") {
        let home = value(args, "--home")
            .map(PathBuf::from)
            .unwrap_or_else(myceliumd::home_dir);
        if home.join("iroh-sync.json").exists() || home.join("pki/node-key.pem").exists() {
            return Err(
                "refusing to redeem a new-peer claim over an existing peer identity/configuration"
                    .into(),
            );
        }
    }
    #[cfg(feature = "iroh-sync")]
    let mut sync_seed = None;
    let redeemed = if gateway.starts_with("iroh-pair:") {
        #[cfg(feature = "iroh-sync")]
        {
            let (response, seed, relays) = crate::pair_iroh::redeem(gateway, request).await?;
            sync_seed = Some((seed, relays));
            response
        }
        #[cfg(not(feature = "iroh-sync"))]
        {
            return Err("Iroh enrollment requires --features iroh-sync".into());
        }
    } else {
        let response = reqwest::Client::new()
            .post(format!("{gateway}/v1/invite/redeem"))
            .json(&request)
            .send()
            .await
            .map_err(|error| format!("redeem Mycelium claim: {error}"))?;
        if !response.status().is_success() {
            let status = response.status();
            let error = response
                .json::<ErrorResponse>()
                .await
                .map(|body| body.error)
                .unwrap_or_else(|_| "gateway returned an unreadable error".into());
            return Err(format!("claim gateway returned {status}: {error}"));
        }
        response
            .json::<crate::invite::RedeemResponse>()
            .await
            .map_err(|error| format!("decode claim response: {error}"))?
    };
    if let Some(peer) = redeemed.peer {
        let home = value(args, "--home").map(PathBuf::from).unwrap_or_else(|| {
            if packaged {
                PathBuf::from(crate::packaged::HOME)
            } else {
                myceliumd::home_dir()
            }
        });
        let key = Path::new(required(args, "--peer-key")?);
        #[cfg(feature = "iroh-sync")]
        let iroh_server_name = if let Some((seed, relays)) = sync_seed {
            crate::pair_iroh::install_seed(&home, seed, relays)?;
            Some(redeemed.principal.as_str())
        } else {
            None
        };
        #[cfg(not(feature = "iroh-sync"))]
        let iroh_server_name = None;
        let mut lines = crate::enroll::install_peer_material(
            &home,
            key,
            &peer.node_certificate,
            &peer.ca_certificate,
            &peer.site,
            &peer.peers,
            args.iter().any(|argument| argument == "--system-service"),
            iroh_server_name,
        )?;
        if !redeemed.certificate.is_empty() {
            let certificate_path =
                certificate_path.ok_or("peer access claim needs --certificate")?;
            if let Some(parent) = certificate_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("create {}: {error}", parent.display()))?;
            }
            fs::write(certificate_path, redeemed.certificate)
                .map_err(|error| format!("install SSH certificate: {error}"))?;
            lines.push(format!(
                "installed role-bound SSH certificate at {}",
                certificate_path.display()
            ));
        }
        lines.push(format!(
            "claimed peer invitation {} as {} with roles [{}]",
            redeemed.invitation,
            redeemed.principal,
            peer.roles.join(",")
        ));
        if let Some(grant) = &redeemed.grant {
            lines.push(format!(
                "access grant: {grant} (reissue with `mycelium access ssh issue --grant {grant}`)"
            ));
        }
        return Ok(lines);
    }
    let certificate_path = certificate_path.ok_or("access claim needs --certificate")?;
    if let Some(parent) = certificate_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let staging = certificate_path.with_extension("mycelium-staging");
    fs::write(&staging, redeemed.certificate)
        .map_err(|error| format!("write staged certificate {}: {error}", staging.display()))?;
    fs::rename(&staging, certificate_path).map_err(|error| {
        format!(
            "install SSH certificate {}: {error}",
            certificate_path.display()
        )
    })?;
    let mut lines = vec![format!(
        "claimed invitation {} as {}; wrote {} (credential expires at {})",
        redeemed.invitation,
        redeemed.principal,
        certificate_path.display(),
        redeemed.expires_at
    )];
    if let Some(grant) = &redeemed.grant {
        lines.push(format!(
            "access grant: {grant} (reissue with `mycelium access ssh issue --grant {grant}`)"
        ));
    }
    Ok(lines)
}

fn credential_process(args: &[String], name: &str) -> Result<(String, CredentialProvider), String> {
    let path = value(args, "--providers")
        .map(PathBuf::from)
        .unwrap_or_else(|| myceliumd::home_dir().join("auth-providers.json"));
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("read auth providers {}: {e}", path.display()))?;
    let mut file: ProviderFile = serde_json::from_str(&raw)
        .map_err(|e| format!("parse auth providers {}: {e}", path.display()))?;
    let provider = file
        .providers
        .remove(name)
        .ok_or_else(|| format!("auth provider `{name}` is not configured"))?;
    let (program, process_args) = provider
        .credential_process
        .split_first()
        .ok_or_else(|| format!("auth provider `{name}` has an empty credential_process"))?;
    let output = std::process::Command::new(program)
        .args(process_args)
        .output()
        .map_err(|e| format!("run credential process for `{name}`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "credential process for `{name}` exited {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let body: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("credential process for `{name}` returned invalid JSON: {e}"))?;
    let token = body["access_token"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("credential process for `{name}` returned no access_token"))?;
    Ok((token.to_owned(), provider))
}

fn validate_gateway_url(value: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(value).map_err(|e| format!("invalid gateway URL: {e}"))?;
    let private = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(crate::pair::private_transport_ip)
    });
    if url.scheme() != "https" && !(url.scheme() == "http" && private) {
        return Err("gateway URL must use HTTPS (HTTP is allowed only on private networks)".into());
    }
    if url.username() != "" || url.password().is_some() {
        return Err("gateway URL must not contain credentials".into());
    }
    Ok(())
}

fn api_error(status: StatusCode, error: impl Into<String>) -> (StatusCode, Json<ErrorResponse>) {
    (
        status,
        Json(ErrorResponse {
            error: error.into(),
        }),
    )
}

fn temporary_root() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    std::env::temp_dir().join(format!("mycelium-oidc-{}-{nanos}", std::process::id()))
}

fn random_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn open_browser(url: &str) {
    let command = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(command).arg(url).spawn();
}

fn path_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("path is not UTF-8: {}", path.display()))
}

fn default_ttl() -> String {
    "8h".into()
}

fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .map(String::as_str)
}

fn required<'a>(args: &'a [String], flag: &str) -> Result<&'a str, String> {
    value(args, flag).ok_or_else(|| format!("OIDC access command needs {flag}"))
}

fn require_write(args: &[String]) -> Result<(), String> {
    args.iter()
        .any(|arg| arg == "--write")
        .then_some(())
        .ok_or_else(|| "OIDC gateway changes require --write".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone, Default)]
    struct FakePublisher {
        statements: Arc<Mutex<Vec<AccessStatement>>>,
        fail_next: Arc<AtomicBool>,
    }

    impl AccessPublisher for FakePublisher {
        fn publish<'a>(
            &'a self,
            statement: &'a AccessStatement,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
            let statements = self.statements.clone();
            let fail = self.fail_next.swap(false, Ordering::SeqCst);
            let statement = statement.clone();
            Box::pin(async move {
                statements.lock().unwrap().push(statement);
                if fail {
                    Err("rejected: publish access grant: fake failure".into())
                } else {
                    Ok(())
                }
            })
        }
    }

    fn ssh_keypair(root: &Path, name: &str) -> PathBuf {
        let key = root.join(name);
        let status = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status()
            .unwrap();
        assert!(status.success());
        key
    }

    fn access_invitation(claim: &str, remaining_uses: u32) -> crate::invite::Invitation {
        crate::invite::Invitation {
            kind: crate::invite::InvitationKind::Access,
            id: "invite-1".into(),
            code_hash: crate::invite::claim_hash(claim),
            name: "buddy".into(),
            unix_users: vec!["operator".into()],
            roles: vec!["fleet-ops".into()],
            site: None,
            peers: Vec::new(),
            expires_at: crate::invite::now().unwrap() + 900,
            credential_ttl: 3600,
            remaining_uses,
            serial: 42,
        }
    }

    fn test_state(
        ca: PathBuf,
        enrollment_ca: Option<PathBuf>,
        store_path: PathBuf,
        access_publisher: Option<Arc<dyn AccessPublisher>>,
    ) -> GatewayState {
        GatewayState {
            issuer: "https://issuer.example".into(),
            audience: "mycelium".into(),
            ca: Arc::new(ca),
            enrollment_ca: enrollment_ca.map(Arc::new),
            client_id: "mycelium".into(),
            client_secret: "unused".into(),
            callback_url: "https://issuer.example/callback".into(),
            invite_store: Arc::new(store_path),
            invite_lock: Arc::new(tokio::sync::Mutex::new(())),
            access_publisher,
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn save_invitation(store_path: &Path, invitation: crate::invite::Invitation) {
        crate::invite::save(
            store_path,
            &crate::invite::InviteStore {
                invitations: vec![invitation],
            },
        )
        .unwrap();
    }

    fn remaining_uses(store_path: &Path) -> u32 {
        crate::invite::load(store_path).unwrap().invitations[0].remaining_uses
    }

    #[test]
    fn grant_statement_is_deterministic_and_bound() {
        let invitation = access_invitation("claim", 2);
        let statement = grant_statement(
            &invitation,
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample buddy@laptop",
            10_000,
        )
        .unwrap();
        // Same inputs, same grant id (retry of one use republishes it).
        assert_eq!(grant_id(&statement).as_deref(), Some("invite-invite-1-2"));
        match statement {
            AccessStatement::Grant {
                principal,
                serial,
                roles,
                scopes,
                unix_users,
                unix_ids,
                ssh_public_keys,
                oidc_audiences,
                oidc_ssh_key_exchange,
                resource_roles,
                not_before,
                not_after,
                ..
            } => {
                assert_eq!(principal, "buddy");
                assert_eq!(serial, 44);
                assert_eq!(roles, ["fleet-ops"]);
                assert!(scopes.is_empty());
                assert_eq!(unix_users, ["operator"]);
                assert!(unix_ids.is_empty());
                // Comment stripped, key bound exactly as presented.
                assert_eq!(
                    ssh_public_keys,
                    ["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExample"]
                );
                assert!(oidc_audiences.is_empty());
                assert!(!oidc_ssh_key_exchange);
                assert!(resource_roles.is_empty());
                assert_eq!(not_before, 9_970);
                assert_eq!(not_after, 13_600);
            }
            AccessStatement::Revoke { .. } => panic!("grant expected"),
        }
        // Algorithms daemon grant validation would refuse are rejected here.
        for key in [
            "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCexample buddy@laptop",
            "ssh-dss AAAAB3NzaC1kc3MAAACBexample",
            "",
            "ssh-ed25519",
        ] {
            assert!(grant_statement(&invitation, key, 10_000).is_err(), "{key}");
        }
        assert!(grant_statement(&invitation, "ecdsa-sha2-nistp256 AAAAexample", 10_000).is_ok());
        assert!(grant_statement(
            &invitation,
            "sk-ssh-ed25519@openssh.com AAAAexample",
            10_000
        )
        .is_ok());
    }

    #[test]
    fn signer_resolution_flag_env_default() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let flag_key = root.join("flag.key");
        let env_key = root.join("env.key");
        let default_key = root.join("access.key");
        for key in [&flag_key, &env_key, &default_key] {
            fs::write(key, b"throwaway").unwrap();
        }
        assert_eq!(
            resolve_access_signer_from(
                Some(flag_key.to_str().unwrap()),
                Some(env_key.to_string_lossy().into_owned()),
                default_key.clone(),
            )
            .unwrap(),
            Some(flag_key)
        );
        assert_eq!(
            resolve_access_signer_from(
                None,
                Some(env_key.to_string_lossy().into_owned()),
                default_key.clone(),
            )
            .unwrap(),
            Some(env_key)
        );
        assert_eq!(
            resolve_access_signer_from(None, None, default_key.clone()).unwrap(),
            Some(default_key)
        );
        // Explicit missing file is a hard error; absent default is None.
        assert!(resolve_access_signer_from(
            Some(root.join("missing.key").to_str().unwrap()),
            None,
            root.join("access.key"),
        )
        .is_err());
        assert!(resolve_access_signer_from(
            None,
            Some(root.join("missing.key").to_string_lossy().into_owned()),
            root.join("access.key"),
        )
        .is_err());
        assert_eq!(
            resolve_access_signer_from(None, None, root.join("absent.key")).unwrap(),
            None
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gateway_transport_requires_tls_except_on_loopback() {
        assert!(validate_gateway_url("https://access.example.test").is_ok());
        assert!(validate_gateway_url("http://127.0.0.1:8787").is_ok());
        assert!(validate_gateway_url("http://192.168.1.2:8787").is_ok());
        assert!(validate_gateway_url("http://100.120.101.5:8787").is_ok());
        assert!(validate_gateway_url("http://access.example.test").is_err());
        assert!(validate_gateway_url("https://user:secret@access.example.test").is_err());
    }

    #[test]
    fn credential_process_uses_argv_without_a_shell() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let path = root.join("providers.json");
        fs::write(&path, r#"{"providers":{"test":{"issuer":"https://issuer.example","audience":"mycelium","credential_process":["/bin/echo","{\"access_token\":\"jwt\"}"]}}}"#).unwrap();
        let args = vec!["--providers".into(), path.to_string_lossy().into_owned()];
        let (token, provider) = credential_process(&args, "test").unwrap();
        assert_eq!(token, "jwt");
        assert_eq!(provider.audience, "mycelium");
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn invitation_is_consumed_only_once() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let ca = ssh_keypair(&root, "ca");
        let user = ssh_keypair(&root, "user");
        let claim = "MYC-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-0000-1111";
        let store_path = root.join("invites.json");
        save_invitation(&store_path, access_invitation(claim, 1));
        let fake = FakePublisher::default();
        let state = test_state(ca, None, store_path.clone(), Some(Arc::new(fake.clone())));
        let request = crate::invite::RedeemRequest {
            claim: claim.into(),
            public_key: fs::read_to_string(user.with_extension("pub")).unwrap(),
            peer_csr: None,
        };
        let first = redeem_invite(State(state.clone()), Json(request.clone()))
            .await
            .unwrap()
            .0;
        // Publish-on-redeem: bound grant landed, id in the response, use spent.
        assert_eq!(first.grant.as_deref(), Some("invite-invite-1-1"));
        assert!(!first.certificate.is_empty());
        let statements = fake.statements.lock().unwrap();
        assert_eq!(statements.len(), 1);
        assert_eq!(
            grant_id(&statements[0]).as_deref(),
            Some("invite-invite-1-1")
        );
        drop(statements);
        assert_eq!(remaining_uses(&store_path), 0);
        // Replay of the consumed claim is refused and publishes nothing more.
        let second = redeem_invite(State(state), Json(request)).await;
        assert_eq!(second.unwrap_err().0, StatusCode::GONE);
        assert_eq!(fake.statements.lock().unwrap().len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn publish_failure_leaves_uses_untouched_and_retry_reuses_grant_id() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let ca = ssh_keypair(&root, "ca");
        let user = ssh_keypair(&root, "user");
        let claim = "MYC-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-0000-2222";
        let store_path = root.join("invites.json");
        save_invitation(&store_path, access_invitation(claim, 1));
        let fake = FakePublisher::default();
        fake.fail_next.store(true, Ordering::SeqCst);
        let state = test_state(ca, None, store_path.clone(), Some(Arc::new(fake.clone())));
        let request = crate::invite::RedeemRequest {
            claim: claim.into(),
            public_key: fs::read_to_string(user.with_extension("pub")).unwrap(),
            peer_csr: None,
        };
        let failed = redeem_invite(State(state.clone()), Json(request.clone())).await;
        assert_eq!(failed.unwrap_err().0, StatusCode::FORBIDDEN);
        assert_eq!(remaining_uses(&store_path), 1);
        let retried = redeem_invite(State(state), Json(request)).await.unwrap().0;
        assert_eq!(retried.grant.as_deref(), Some("invite-invite-1-1"));
        assert_eq!(remaining_uses(&store_path), 0);
        let statements = fake.statements.lock().unwrap();
        assert_eq!(statements.len(), 2);
        assert_eq!(grant_id(&statements[0]), grant_id(&statements[1]));
        drop(statements);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn redeem_without_publisher_fails_closed() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let ca = ssh_keypair(&root, "ca");
        let user = ssh_keypair(&root, "user");
        let claim = "MYC-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-0000-3333";
        let store_path = root.join("invites.json");
        save_invitation(&store_path, access_invitation(claim, 1));
        let state = test_state(ca, None, store_path.clone(), None);
        let request = crate::invite::RedeemRequest {
            claim: claim.into(),
            public_key: fs::read_to_string(user.with_extension("pub")).unwrap(),
            peer_csr: None,
        };
        let failed = redeem_invite(State(state), Json(request)).await;
        let (status, Json(error)) = failed.unwrap_err();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(error.error.contains("access keygen"), "{}", error.error);
        assert_eq!(remaining_uses(&store_path), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rsa_presented_key_is_rejected_before_any_publish() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let ca = ssh_keypair(&root, "ca");
        let claim = "MYC-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-0000-4444";
        let store_path = root.join("invites.json");
        save_invitation(&store_path, access_invitation(claim, 1));
        let fake = FakePublisher::default();
        let state = test_state(ca, None, store_path.clone(), Some(Arc::new(fake.clone())));
        let request = crate::invite::RedeemRequest {
            claim: claim.into(),
            public_key: "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCexample buddy@laptop".into(),
            peer_csr: None,
        };
        let failed = redeem_invite(State(state), Json(request)).await;
        assert_eq!(failed.unwrap_err().0, StatusCode::FORBIDDEN);
        assert!(fake.statements.lock().unwrap().is_empty());
        assert_eq!(remaining_uses(&store_path), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn peer_without_unix_users_publishes_nothing() {
        let root = temporary_root();
        fs::create_dir_all(&root).unwrap();
        let ca = ssh_keypair(&root, "ca");
        let enrollment_ca = root.join("enrollment-ca");
        crate::enroll::init(&enrollment_ca).unwrap();
        let key = root.join("new.key");
        let csr = root.join("new.csr");
        for args in [
            vec![
                "genpkey",
                "-algorithm",
                "ED25519",
                "-out",
                key.to_str().unwrap(),
            ],
            vec![
                "req",
                "-new",
                "-key",
                key.to_str().unwrap(),
                "-out",
                csr.to_str().unwrap(),
                "-subj",
                "/CN=new-peer",
            ],
        ] {
            let output = std::process::Command::new("openssl")
                .args(&args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let claim = "MYC-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-0000-5555";
        let store_path = root.join("invites.json");
        let mut invitation = access_invitation(claim, 1);
        invitation.kind = crate::invite::InvitationKind::Peer;
        invitation.name = "new-peer".into();
        invitation.unix_users = Vec::new();
        invitation.roles = Vec::new();
        invitation.site = Some("test-site".into());
        save_invitation(&store_path, invitation);
        let fake = FakePublisher::default();
        let state = test_state(
            ca,
            Some(enrollment_ca),
            store_path.clone(),
            Some(Arc::new(fake.clone())),
        );
        let request = crate::invite::RedeemRequest {
            claim: claim.into(),
            public_key: String::new(),
            peer_csr: Some(fs::read_to_string(&csr).unwrap()),
        };
        let response = redeem_invite(State(state), Json(request)).await.unwrap().0;
        assert!(response.peer.is_some());
        assert!(response.certificate.is_empty());
        assert_eq!(response.grant, None);
        assert!(fake.statements.lock().unwrap().is_empty());
        assert_eq!(remaining_uses(&store_path), 0);
        fs::remove_dir_all(root).unwrap();
    }
}

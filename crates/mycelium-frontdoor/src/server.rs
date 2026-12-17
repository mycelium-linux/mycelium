use crate::config::{FrontdoorConfig, MeteringConfig, Route};
use crate::discovery::{is_loopback, ServiceIndex};
use crate::route::RouteTable;
use crate::usage::{self, Metering, StreamUsage, UsageStore};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, Request, Response, StatusCode, Uri};
use axum::routing::get;
use axum::Router;
use futures_util::{Stream, StreamExt};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::service::TowerToHyperService;
use mycelium_peer_protocol::frontdoor_usage::FrontdoorUsageSnapshot;
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Error, ErrorKind};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// A successful completion body larger than this is not buffered for metering;
/// it is relayed as a stream and counted as unmetered.
const MAX_METERED_BODY_BYTES: usize = 32 * 1024 * 1024;
const USAGE_PERSIST_SECS: u64 = 15;

#[derive(Clone)]
pub(crate) struct FrontdoorState {
    pub(crate) client: reqwest::Client,
    /// Client for routes that explicitly name a SOCKS5 service proxy. It is
    /// used only for remote upstreams; loopback routes stay on `client`.
    pub(crate) service_client: Option<reqwest::Client>,
    pub(crate) table: Arc<std::sync::RwLock<RouteTable>>,
    pub(crate) services: Arc<std::sync::RwLock<ServiceIndex>>,
    pub(crate) usage: Arc<UsageStore>,
    pub(crate) metering: MeteringConfig,
    pub(crate) auth_token: Option<Arc<str>>,
    pub(crate) forwarded_proto: &'static str,
    /// The binary the dashboard uses for `--json` reads and `--write` verbs.
    pub(crate) mycelium_bin: Option<PathBuf>,
    /// The route file the dashboard edits, when one was passed.
    pub(crate) config_path: Option<PathBuf>,
    /// Hosts answered by the built-in dashboard rather than a proxy route.
    pub(crate) dashboard_hosts: Arc<std::sync::RwLock<BTreeSet<String>>>,
}

#[derive(Clone, Debug)]
struct Target {
    base: reqwest::Url,
    /// Not loopback: the address belongs to another machine.
    remote: bool,
    /// Written down in the route table rather than discovered from the mesh.
    configured: bool,
}

/// Everything needed to attribute one response once it finishes.
struct RelayMeter {
    store: Arc<UsageStore>,
    route: String,
    model: Option<String>,
    metering: Metering,
    started: Instant,
}

fn upstream_client(
    service_proxy: Option<&str>,
) -> Result<reqwest::Client, Box<dyn std::error::Error + Send + Sync>> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .pool_max_idle_per_host(64)
        // A reverse proxy relays a redirect; it does not follow it. Following
        // here swallowed the OIDC 302 and its Set-Cookie/Location pair, which
        // broke every upstream SSO handshake (TREK travel.myc).
        .redirect(reqwest::redirect::Policy::none());
    if let Some(proxy) = service_proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy)?);
    }
    Ok(builder.build()?)
}

pub async fn run(
    listen: SocketAddr,
    config_path: Option<PathBuf>,
    token_file: Option<PathBuf>,
    reload_secs: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_with_tls(listen, config_path, token_file, reload_secs, None).await
}

pub async fn run_with_tls(
    listen: SocketAddr,
    config_path: Option<PathBuf>,
    token_file: Option<PathBuf>,
    reload_secs: u64,
    tls: Option<mycelium_ingress::ServerTls>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_with_options(
        vec![listen],
        config_path,
        token_file,
        reload_secs,
        tls,
        None,
    )
    .await
}

/// `usage_path` is where token counters are persisted for `myceliumd` to
/// gossip. Without it the frontdoor still meters and serves `/.mycelium/usage`,
/// but nothing survives a restart and nothing leaves the machine.
pub async fn run_with_options(
    listeners: Vec<SocketAddr>,
    config_path: Option<PathBuf>,
    token_file: Option<PathBuf>,
    reload_secs: u64,
    tls: Option<mycelium_ingress::ServerTls>,
    usage_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // Read every operator input before opening the listener. A frontdoor that
    // started without its token or route table would be quietly wrong.
    let auth_token = match token_file.as_deref() {
        Some(path) => Some(read_token(path)?),
        None => None,
    };
    let (config, initial_mtime) = match config_path.as_deref() {
        Some(path) => (FrontdoorConfig::load(path)?, mtime(path)),
        None => (default_config(), None),
    };
    let table = Arc::new(std::sync::RwLock::new(RouteTable::new(
        config.routes.clone(),
        config.default_route.clone(),
    )));
    let services = Arc::new(std::sync::RwLock::new(ServiceIndex::default()));
    let services_for_reload = services.clone();
    // Discovery is not gated on a configured `service_kind` route. A route
    // file may be entirely static; the catalog still owns every name no
    // configured route claims, which is what lets a newly installed Spore
    // appear without a hand-edited route.
    let discovery = config
        .mycelium_bin
        .clone()
        .map(|bin| (bin, config.service_refresh_secs));

    if let Some((bin, refresh_secs)) = discovery.clone() {
        match ServiceIndex::load(&bin).await {
            Ok(index) => {
                eprintln!(
                    "mycelium-frontdoor: discovered {} service endpoints from {}",
                    index.len(),
                    bin.display()
                );
                table.write().unwrap().set_discovered(&index);
                *services.write().unwrap() = index;
            }
            Err(error) => {
                eprintln!(
                    "mycelium-frontdoor: initial service discovery failed; static routes still work: {error}"
                );
            }
        }
        spawn_service_refresh(bin, refresh_secs, services.clone(), table.clone());
    }

    let usage = Arc::new(UsageStore::open(usage_path.clone()));
    if let Some(path) = usage_path.as_deref() {
        spawn_usage_persist(usage.clone());
        eprintln!(
            "mycelium-frontdoor: recording token usage in {}",
            path.display()
        );
    }

    let forwarded_proto = if tls.is_some() { "https" } else { "http" };
    let dashboard_hosts = Arc::new(std::sync::RwLock::new(crate::dashboard::normalized_hosts(
        &config.dashboard.hosts,
    )));
    let service_proxy = config
        .routes
        .iter()
        .find_map(|route| route.service_proxy.as_deref());
    let state = FrontdoorState {
        client: upstream_client(None)?,
        service_client: service_proxy
            .map(|proxy| upstream_client(Some(proxy)))
            .transpose()?,
        table: table.clone(),
        services,
        usage: usage.clone(),
        metering: config.metering.clone(),
        auth_token: auth_token.map(Arc::from),
        forwarded_proto,
        mycelium_bin: config.mycelium_bin.clone(),
        config_path: config_path.clone(),
        dashboard_hosts: dashboard_hosts.clone(),
    };

    if let (Some(path), true) = (config_path, reload_secs > 0) {
        spawn_reload(
            path,
            table,
            initial_mtime,
            reload_secs,
            services_for_reload,
            dashboard_hosts,
        );
    }

    // Bind every address before serving any of them. A frontdoor that came up on
    // one of several configured addresses would answer its own health check and
    // serve half the mesh, which is the failure this whole change exists to
    // remove.
    let mut bound = Vec::with_capacity(listeners.len());
    for address in &listeners {
        bound.push((*address, TcpListener::bind(address).await?));
    }
    let app = routes(state);
    let mut tasks = tokio::task::JoinSet::new();
    for (address, listener) in bound {
        let app = app.clone();
        let tls = tls.clone();
        tasks.spawn(async move {
            match tls {
                Some(tls) => {
                    let config = tls_config(&tls).map_err(|error| error.to_string())?;
                    eprintln!(
                        "mycelium-frontdoor: listening on https://{address}; routing by Host"
                    );
                    serve_tls(listener, app, config)
                        .await
                        .map_err(|error| error.to_string())
                }
                None => {
                    eprintln!("mycelium-frontdoor: listening on http://{address}; routing by Host");
                    axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown_signal())
                        .await
                        .map_err(|error| error.to_string())
                }
            }
        });
    }
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error.into()),
            Err(error) => return Err(format!("listener task failed: {error}").into()),
        }
    }
    // Final write so a restart continues from the counters it stopped at.
    if let Err(error) = usage.persist() {
        eprintln!("mycelium-frontdoor: writing token usage failed: {error}");
    }
    Ok(())
}

fn spawn_usage_persist(usage: Arc<UsageStore>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(USAGE_PERSIST_SECS)).await;
            let writer = usage.clone();
            match tokio::task::spawn_blocking(move || writer.persist()).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    eprintln!("mycelium-frontdoor: writing token usage failed: {error}")
                }
                Err(error) => eprintln!("mycelium-frontdoor: token usage task failed: {error}"),
            }
        }
    });
}

/// The whole TLS policy lives in `mycelium-ingress`, so this listener and
/// `palisade` cannot disagree about who is calling.
fn tls_config(
    tls: &mycelium_ingress::ServerTls,
) -> Result<Arc<rustls::ServerConfig>, Box<dyn std::error::Error + Send + Sync>> {
    mycelium_ingress::server_config(tls).map_err(|error| error.to_string().into())
}

/// The caller's certificate digest for this connection, if it presented one.
///
/// The TLS listener inserts a per-connection request extension carrying the
/// verified leaf digest. The task-local remains as a fallback for callers that
/// still run the service inside `serve_connection`.
#[derive(Clone)]
struct ClientIdentity(Option<String>);

tokio::task_local! {
    static CLIENT_IDENTITY: Option<String>;
}

async fn serve_tls(
    listener: TcpListener,
    app: Router,
    config: Arc<rustls::ServerConfig>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let acceptor = TlsAcceptor::from(config);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                let (stream, peer) = accepted?;
                let acceptor = acceptor.clone();
                let app = app.clone();
                tokio::spawn(async move {
                    let tls = match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await {
                        Ok(Ok(tls)) => tls,
                        Ok(Err(error)) => {
                            eprintln!("mycelium-frontdoor: TLS handshake from {peer} failed: {error}");
                            return;
                        }
                        Err(_) => {
                            eprintln!("mycelium-frontdoor: TLS handshake from {peer} timed out");
                            return;
                        }
                    };
                    let identity = tls
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|chain| chain.first())
                        .map(mycelium_ingress::client_identity);
                    let connection_identity = ClientIdentity(identity.clone());
                    let app = app.clone().layer(axum::middleware::from_fn(
                        move |mut request: axum::extract::Request, next: axum::middleware::Next| {
                            let identity = connection_identity.clone();
                            async move {
                                request.extensions_mut().insert(identity);
                                next.run(request).await
                            }
                        },
                    ));
                    let service = TowerToHyperService::new(app);
                    let io = TokioIo::new(tls);
                    let served = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
                    // The identity belongs to this connection, not to a request
                    // header a client could have sent.
                    let connection = served.serve_connection_with_upgrades(io, service);
                    if let Err(error) = CLIENT_IDENTITY.scope(identity, connection).await {
                        eprintln!("mycelium-frontdoor: HTTPS connection from {peer} failed: {error}");
                    }
                });
            }
        }
    }
    Ok(())
}

fn read_token(path: &Path) -> std::io::Result<String> {
    let token = std::fs::read_to_string(path)?.trim().to_owned();
    if token.is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(token)
}

fn spawn_service_refresh(
    bin: PathBuf,
    refresh_secs: u64,
    services: Arc<std::sync::RwLock<ServiceIndex>>,
    table: Arc<std::sync::RwLock<RouteTable>>,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(refresh_secs)).await;
            match ServiceIndex::load(&bin).await {
                Ok(index) => {
                    // Take the locks one at a time, in this order: the reload
                    // path reads the catalog before the table, and holding both
                    // in opposite orders is how this would deadlock.
                    table.write().unwrap().set_discovered(&index);
                    *services.write().unwrap() = index;
                }
                Err(error) => {
                    eprintln!(
                        "mycelium-frontdoor: service refresh failed; keeping previous catalog: {error}"
                    );
                }
            }
        }
    });
}

fn spawn_reload(
    path: PathBuf,
    table: Arc<std::sync::RwLock<RouteTable>>,
    mut last_mtime: Option<std::time::SystemTime>,
    reload_secs: u64,
    services: Arc<std::sync::RwLock<ServiceIndex>>,
    dashboard_hosts: Arc<std::sync::RwLock<BTreeSet<String>>>,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(reload_secs)).await;
            let current = mtime(&path);
            if current == last_mtime {
                continue;
            }
            // Update the cursor even on failure: a malformed edit should log
            // once, not once per second, and the next save will be retried.
            last_mtime = current;
            match FrontdoorConfig::load(&path) {
                Ok(config) => {
                    let hosts = crate::dashboard::normalized_hosts(&config.dashboard.hosts);
                    let index = services.read().unwrap().clone();
                    let mut table = table.write().unwrap();
                    *table = RouteTable::new(config.routes, config.default_route);
                    table.set_discovered(&index);
                    *dashboard_hosts.write().unwrap() = hosts;
                    eprintln!("mycelium-frontdoor: reloaded {}", path.display());
                }
                Err(error) => {
                    eprintln!(
                        "mycelium-frontdoor: keeping previous routes; reload failed: {error}"
                    );
                }
            }
        }
    });
}

fn routes(state: FrontdoorState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/.mycelium/usage", get(usage_report))
        .route("/.mycelium/metrics", get(metrics_report))
        .fallback(proxy)
        .with_state(state)
}

async fn healthz(State(state): State<FrontdoorState>) -> impl axum::response::IntoResponse {
    let table = state.table.read().unwrap();
    let services = state.services.read().unwrap();
    axum::Json(json!({
        "ok": true,
        "routes": table.total_routes(),
        "derived_routes": table.derived_routes(),
        "service_endpoints": services.len(),
        "local_node": services.local_node(),
        "auth_required": state.auth_token.is_some(),
        "metering": {"stream_usage": state.metering.stream_usage},
        "tls": state.forwarded_proto == "https"
    }))
}

/// Token counters for this machine, in the shape `mycelium frontdoor usage`
/// prints and `myceliumd` gossips.
async fn usage_report(State(state): State<FrontdoorState>) -> axum::Json<FrontdoorUsageSnapshot> {
    axum::Json(state.usage.snapshot())
}

async fn metrics_report(State(state): State<FrontdoorState>) -> Response<Body> {
    let snapshot = state.usage.snapshot();
    Response::builder()
        .header("content-type", "text/plain; version=0.0.4; charset=utf-8")
        .body(Body::from(prometheus(&snapshot)))
        .unwrap_or_else(|_| text(StatusCode::INTERNAL_SERVER_ERROR, "invalid response"))
}

fn prometheus(snapshot: &FrontdoorUsageSnapshot) -> String {
    let totals = &snapshot.totals;
    let mut body = String::new();
    for (name, kind, value) in [
        ("requests_total", "counter", totals.requests.to_string()),
        (
            "metered_requests_total",
            "counter",
            totals.metered_requests.to_string(),
        ),
        (
            "prompt_tokens_total",
            "counter",
            totals.prompt_tokens.to_string(),
        ),
        (
            "completion_tokens_total",
            "counter",
            totals.completion_tokens.to_string(),
        ),
        (
            "cached_tokens_total",
            "counter",
            totals.cached_tokens.to_string(),
        ),
        (
            "tokens_per_second",
            "gauge",
            format!(
                "{:.3}",
                snapshot.window.tokens_per_second(snapshot.window_seconds)
            ),
        ),
        (
            "generation_tokens_per_second",
            "gauge",
            format!("{:.3}", snapshot.window.generation_tokens_per_second()),
        ),
    ] {
        let full = format!("mycelium_frontdoor_ai_{name}");
        body.push_str(&format!("# TYPE {full} {kind}\n{full} {value}\n"));
    }
    for (label, counts) in [("route", &snapshot.routes), ("model", &snapshot.models)] {
        let full = format!("mycelium_frontdoor_ai_{label}_completion_tokens_total");
        body.push_str(&format!("# TYPE {full} counter\n"));
        for (value, counts) in counts {
            body.push_str(&format!(
                "{full}{{{label}=\"{}\"}} {}\n",
                escape_label(value),
                counts.completion_tokens
            ));
        }
    }
    body
}

/// Prometheus label values are double-quoted; a model name comes from the
/// client, so it must not be able to break the exposition format.
fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

async fn proxy(State(state): State<FrontdoorState>, request: Request<Body>) -> Response<Body> {
    if !authorized(&request, state.auth_token.as_deref()) {
        return text(StatusCode::UNAUTHORIZED, "unauthorized");
    }

    let host = request_host(&request);
    // `home.myc` is the built-in dashboard, not a discovered `home` service.
    // The check is before route selection so the old soil-home launcher (and a
    // stale `home` route in an installed config) cannot win.
    if state.dashboard_hosts.read().unwrap().contains(&host) {
        return crate::dashboard::handle(&state, request).await;
    }
    let route = {
        let table = state.table.read().unwrap();
        if host.ends_with(".myc") && !table.covers(&host) {
            return error_page(
                StatusCode::NOT_FOUND,
                &host,
                "No app is registered at this name.",
                state.forwarded_proto,
            );
        }
        let Some(route) = table.select(&host) else {
            return error_page(
                StatusCode::NOT_FOUND,
                &host,
                "No app is registered at this name.",
                state.forwarded_proto,
            );
        };
        route
    };
    if route.require_client_cert {
        let verified = request
            .extensions()
            .get::<ClientIdentity>()
            .and_then(|identity| identity.0.clone())
            .or_else(|| {
                CLIENT_IDENTITY
                    .try_with(|identity| identity.clone())
                    .ok()
                    .flatten()
            });
        if verified.is_none() {
            return text(StatusCode::FORBIDDEN, "client certificate required");
        }
    }

    let targets = targets_for(&route, &state.services.read().unwrap());
    if targets.is_empty() {
        return error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            &host,
            "The app exists, but no backend is answering for it.",
            state.forwarded_proto,
        );
    }

    let method = request.method().clone();
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let caller_credential = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = match axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return error_page(
                StatusCode::PAYLOAD_TOO_LARGE,
                &host,
                "That request was larger than this frontdoor accepts.",
                state.forwarded_proto,
            );
        }
    };
    let metering = usage::classify(uri.path(), &body);

    let mut last_error = None;
    for target in targets {
        let Some(url) = upstream_url(&target.base, &uri) else {
            last_error = Some("invalid upstream URL".to_owned());
            continue;
        };
        let mut payload = body.clone();
        if state.metering.stream_usage && matches!(metering, Metering::Streamed { .. }) {
            if let Some(rewritten) = usage::with_stream_usage(&body) {
                payload = Bytes::from(rewritten);
            }
        }
        let client = if target.remote && route.service_proxy.is_some() {
            state.service_client.as_ref().unwrap_or(&state.client)
        } else {
            &state.client
        };
        let mut forwarded = client.request(method.clone(), url);
        for (name, value) in &headers {
            // Authorization is decided per target: a credential minted for the
            // local frontdoor must not be replayed to an unknown peer.
            if skip_header(name.as_str()) || name == "authorization" {
                continue;
            }
            forwarded = forwarded.header(name, value);
        }
        forwarded = forwarded
            .header("x-forwarded-host", &host)
            .header("x-forwarded-proto", state.forwarded_proto);
        // Who called, when the mesh CA vouched for them. This is attached here,
        // after `skip_header` has already dropped any inbound copy: a client
        // that sends the header itself is claiming to be a node.
        if let Ok(Some(identity)) = CLIENT_IDENTITY.try_with(|identity| identity.clone()) {
            forwarded = forwarded.header(mycelium_ingress::CLIENT_CERT_HEADER, identity);
        }
        match target_authorization(&route, &target, caller_credential.as_deref()) {
            Ok(Some(credential)) => {
                forwarded = forwarded.header("authorization", credential);
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("mycelium-frontdoor: {}", error);
                last_error = Some(error);
                continue;
            }
        }

        let started = Instant::now();
        match forwarded.body(payload).send().await {
            Ok(upstream) => {
                let meter = RelayMeter {
                    store: state.usage.clone(),
                    route: route.name.clone(),
                    model: metering.model().map(str::to_owned),
                    metering: metering.clone(),
                    started,
                };
                return relay(upstream, meter).await;
            }
            // Only retry when no connection was established. Retrying an
            // ambiguous timeout or a non-idempotent POST could duplicate work.
            Err(error) if error.is_connect() => {
                eprintln!(
                    "mycelium-frontdoor: {} candidate {} connect failed: {error}",
                    route.name, target.base
                );
                last_error = Some(error.to_string());
            }
            Err(error) => {
                eprintln!(
                    "mycelium-frontdoor: {} candidate {} failed: {error}",
                    route.name, target.base
                );
                return error_page(
                    StatusCode::BAD_GATEWAY,
                    &host,
                    "The app stopped answering before the response completed.",
                    state.forwarded_proto,
                );
            }
        }
    }

    if last_error.is_some() {
        error_page(
            StatusCode::BAD_GATEWAY,
            &host,
            "The app could not be reached.",
            state.forwarded_proto,
        )
    } else {
        error_page(
            StatusCode::SERVICE_UNAVAILABLE,
            &host,
            "No backend is answering for this app.",
            state.forwarded_proto,
        )
    }
}

fn request_host(request: &Request<Body>) -> String {
    request
        .headers()
        .get("host")
        .and_then(|value| value.to_str().ok())
        .or_else(|| {
            request
                .uri()
                .authority()
                .map(|authority| authority.as_str())
        })
        .map(crate::route::normalize_host)
        .unwrap_or_default()
}

/// Candidate order is a single rule: this machine first, then its mesh, then
/// the remote fallbacks an operator configured (the public edge).
///
/// Local means "the endpoint belongs to this node", and the catalog is the
/// authority for that: a service here advertises the fleet address other nodes
/// reach it on, so an address alone cannot say whether it is on this machine.
/// Configured upstreams have no catalog entry, and loopback is all their URL can
/// tell us.
fn targets_for(route: &Route, services: &ServiceIndex) -> Vec<Target> {
    let mut local = Vec::new();
    let mut mesh = Vec::new();
    let mut fallback = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |base: reqwest::Url, configured: bool, remote: bool| {
        if !seen.insert(base.to_string()) {
            return;
        }
        let target = Target {
            remote,
            configured,
            base,
        };
        match (target.remote, configured) {
            (false, _) => local.push(target),
            (true, false) => mesh.push(target),
            (true, true) => fallback.push(target),
        }
    };
    for base in route.upstream_urls() {
        let remote = !is_loopback(&base);
        push(base, true, remote);
    }
    if let Some(kind) = &route.service_kind {
        for candidate in services.candidates(kind) {
            push(candidate.url.clone(), false, !candidate.local);
        }
    }
    local.extend(mesh);
    local.extend(fallback);
    local
}

/// The credential this target receives.
///
/// A configured upstream was chosen by the operator, so the caller's credential
/// may reach it. A discovered peer is somebody else's machine: it receives only
/// a credential the operator configured for remote use, never the caller's.
fn target_authorization(
    route: &Route,
    target: &Target,
    caller: Option<&str>,
) -> Result<Option<String>, String> {
    if target.remote {
        if let Some(credential) = remote_credential(route)? {
            return Ok(Some(credential));
        }
        if !target.configured {
            // A discovered peer may only receive a credential the operator
            // configured for remote use. A credential-free request carries
            // nothing to leak, so it can reach a public/SSO-cookie service
            // discovered from a fresh lease without a per-node static route.
            // As soon as the caller presents a credential, fail closed unless
            // this route has an explicit remote credential.
            if caller.is_some() {
                return Err(format!(
                    "{} is a discovered peer but route `{}` has no remote_token_env or remote_token_file",
                    target.base, route.name
                ));
            }
        }
    }
    Ok(caller.map(str::to_owned))
}

fn remote_credential(route: &Route) -> Result<Option<String>, String> {
    let token = match (&route.remote_token_env, &route.remote_token_file) {
        (Some(name), _) => {
            std::env::var(name).map_err(|_| format!("remote_token_env {name} is not set"))?
        }
        (None, Some(path)) => std::fs::read_to_string(path)
            .map_err(|error| format!("remote_token_file {}: {error}", path.display()))?,
        (None, None) => return Ok(None),
    };
    let token = token.trim();
    if token.is_empty() {
        return Err("the configured remote credential is empty".into());
    }
    Ok(Some(format!("Bearer {token}")))
}

async fn relay(upstream: reqwest::Response, meter: RelayMeter) -> Response<Body> {
    let status = upstream.status();
    let headers = upstream.headers().clone();
    // Failures are not usage. A 4xx/5xx completion response is relayed without
    // touching the counters, so client mistakes do not inflate the fleet.
    let counting = status.is_success() && !matches!(meter.metering, Metering::Skip);
    if counting && matches!(meter.metering, Metering::Buffered { .. }) {
        return relay_buffered(upstream, status, headers, meter).await;
    }
    relay_streamed(
        upstream.bytes_stream(),
        status,
        headers,
        counting.then_some(meter),
    )
}

/// Non-streaming completion responses are small and carry `usage` in the body,
/// so they are buffered to read it. Anything unreasonably large is relayed as a
/// stream and counted as unmetered rather than held in memory.
async fn relay_buffered(
    upstream: reqwest::Response,
    status: StatusCode,
    headers: axum::http::HeaderMap,
    meter: RelayMeter,
) -> Response<Body> {
    let mut collected: Vec<u8> = Vec::new();
    let mut stream = upstream.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(error) => {
                eprintln!(
                    "mycelium-frontdoor: {} response body failed: {error}",
                    meter.route
                );
                meter.store.record(
                    &meter.route,
                    meter.model.as_deref(),
                    None,
                    meter.started.elapsed(),
                );
                return text(StatusCode::BAD_GATEWAY, "upstream response failed");
            }
        };
        if collected.len() + chunk.len() > MAX_METERED_BODY_BYTES {
            meter.store.record(
                &meter.route,
                meter.model.as_deref(),
                None,
                meter.started.elapsed(),
            );
            let prefix = std::mem::take(&mut collected);
            let head = futures_util::stream::once(async move { Ok(Bytes::from(prefix)) });
            let tail = stream.map(|chunk| chunk.map_err(|error| Error::other(error.to_string())));
            return relay_streamed(head.chain(tail), status, headers, None);
        }
        collected.extend_from_slice(&chunk);
    }
    let usage = serde_json::from_slice::<serde_json::Value>(&collected)
        .ok()
        .as_ref()
        .and_then(usage::reported_usage);
    meter.store.record(
        &meter.route,
        meter.model.as_deref(),
        usage,
        meter.started.elapsed(),
    );
    let mut response = Response::builder().status(status);
    for (name, value) in &headers {
        if should_copy_response_header(name.as_str()) {
            response = response.header(name, value);
        }
    }
    response
        .body(Body::from(collected))
        .unwrap_or_else(|_| text(StatusCode::INTERNAL_SERVER_ERROR, "invalid response"))
}

fn relay_streamed<S, E>(
    stream: S,
    status: StatusCode,
    headers: axum::http::HeaderMap,
    meter: Option<RelayMeter>,
) -> Response<Body>
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    // Stream the response instead of buffering it. AI clients depend on SSE
    // arriving token by token, and large downloads should not sit in memory.
    let inner: Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>> =
        Box::pin(stream.map(|chunk| chunk.map_err(|error| Error::other(error.to_string()))));
    let stream = MeteredStream {
        inner,
        meter,
        sse: StreamUsage::default(),
        finished: false,
    };
    let mut response = Response::builder().status(status);
    for (name, value) in &headers {
        if should_copy_response_header(name.as_str()) {
            response = response.header(name, value);
        }
    }
    response
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| text(StatusCode::INTERNAL_SERVER_ERROR, "invalid response"))
}

/// Pass-through stream that watches SSE bytes for a usage event. It never
/// delays a chunk and never alters one.
struct MeteredStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, Error>> + Send>>,
    meter: Option<RelayMeter>,
    sse: StreamUsage,
    finished: bool,
}

impl MeteredStream {
    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let Some(meter) = self.meter.take() else {
            return;
        };
        let usage = std::mem::take(&mut self.sse).finish();
        meter.store.record(
            &meter.route,
            meter.model.as_deref(),
            usage,
            meter.started.elapsed(),
        );
    }
}

impl Stream for MeteredStream {
    type Item = Result<Bytes, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                this.sse.feed(&chunk);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                this.finish();
                Poll::Ready(Some(Err(error)))
            }
            Poll::Ready(None) => {
                this.finish();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for MeteredStream {
    fn drop(&mut self) {
        // A client that disconnects mid-stream still consumed the tokens the
        // upstream produced. Record whatever the stream reported before it went
        // away; a cancelled stream without usage stays unmetered.
        self.finish();
    }
}

/// A gentle error page for a `*.myc` name.
///
/// The frontdoor is the first thing a local browser reaches, so a missing app
/// should still look like a place with a way home, not a bare status line.
fn error_page(
    status: StatusCode,
    host: &str,
    message: &str,
    forwarded_proto: &str,
) -> Response<Body> {
    let (title, detail) = match status {
        StatusCode::NOT_FOUND => (
            "No app at this name",
            "The name resolved, but nothing on this machine claims it.",
        ),
        StatusCode::BAD_GATEWAY => (
            "The app stopped answering",
            "It was registered, but the connection failed before a response arrived.",
        ),
        StatusCode::SERVICE_UNAVAILABLE => (
            "The app is not answering",
            "It is registered, but no local or mesh backend is available right now.",
        ),
        StatusCode::PAYLOAD_TOO_LARGE => (
            "That request was too large",
            "The frontdoor has a bounded body size; try a smaller request.",
        ),
        _ => (
            "Something went sideways",
            "The frontdoor could not complete this request.",
        ),
    };
    let home = format!(
        "{}://home.myc/",
        if forwarded_proto == "https" {
            "https"
        } else {
            "http"
        }
    );
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{status} · {title}</title><style>\
:root{{color-scheme:dark;font-family:ui-sans-serif,system-ui,-apple-system,\"Segoe UI\",sans-serif;background:#10120f;color:#e8e4d8}}\
*{{box-sizing:border-box}}body{{margin:0;min-height:100vh;display:grid;place-items:center;padding:2rem}}\
main{{width:min(38rem,100%)}}p{{color:#a9b39f;line-height:1.6}}code{{color:#d6ff9e;background:#171b14;padding:.15rem .35rem;border-radius:.25rem}}\
.status{{font:600 .72rem/1 ui-monospace,monospace;letter-spacing:.14em;color:#a9b39f;text-transform:uppercase}}\
h1{{margin:.65rem 0 .8rem;font-size:clamp(2rem,7vw,3.4rem);letter-spacing:-.04em;line-height:1}}\
.home{{display:inline-block;margin-top:1rem;padding:.75rem 1rem;border:1px solid #5d6b4f;border-radius:.5rem;color:#d6ff9e;text-decoration:none}}\
.home:hover{{background:#171b14}}.hint{{margin-top:1.2rem;color:#7f8977;font-size:.92rem}}\
</style></head><body><main><p class=\"status\">{status} · mycelium frontdoor</p><h1>{title}</h1><p>{detail} {message} You asked for <code>{host}</code>.</p><p><a class=\"home\" href=\"{home}\">Go to home.myc</a></p><p class=\"hint\">home.myc lists the local apps and services this machine is serving. If this should be here, check the Spore manifest’s surface and anycast claim, then check its lease.</p></main></body></html>",
        status = status.as_u16(),
        title = escape_html(title),
        detail = escape_html(detail),
        message = escape_html(message),
        host = escape_html(host),
        home = escape_html(&home),
    );
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(body))
        .unwrap_or_else(|_| text(StatusCode::INTERNAL_SERVER_ERROR, "invalid response"))
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn text(status: StatusCode, message: &'static str) -> Response<Body> {
    let mut response = Response::new(Body::from(message));
    *response.status_mut() = status;
    response
}

fn upstream_url(upstream: &reqwest::Url, uri: &Uri) -> Option<reqwest::Url> {
    let mut url = upstream.clone();
    let base = url.path().trim_end_matches('/');
    let path = format!("{base}{}", uri.path());
    url.set_path(&path);
    url.set_query(uri.query());
    Some(url)
}

fn should_copy_response_header(name: &str) -> bool {
    !matches!(
        name.to_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn skip_header(name: &str) -> bool {
    matches!(
        name.to_lowercase().as_str(),
        "host"
            | "connection"
            | "content-length"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
            // A client claiming an identity is exactly the question this header
            // exists to answer. The forwarder adds its own below, never this.
            | "x-mycelium-cert-sha256"
    )
}

fn authorized(request: &Request<Body>, expected: Option<&str>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    let Some(header) = request.headers().get("authorization") else {
        return false;
    };
    let Ok(value) = header.to_str() else {
        return false;
    };
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))
        .map(str::trim);
    token == Some(expected)
}

fn mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn default_config() -> FrontdoorConfig {
    FrontdoorConfig {
        routes: default_routes(),
        default_route: Some("default".into()),
        ..FrontdoorConfig::default()
    }
}

fn default_routes() -> Vec<Route> {
    vec![Route {
        name: "default".into(),
        hosts: vec!["*".into()],
        upstreams: vec!["http://127.0.0.1:4000".into()],
        service_kind: None,
        service_proxy: None,
        remote_token_env: None,
        remote_token_file: None,
        priority: 0,
        require_client_cert: false,
    }]
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    {
        let mut terminate =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(error) => {
                    eprintln!("mycelium-frontdoor: cannot install a SIGTERM handler: {error}");
                    ctrl_c.await;
                    return;
                }
            };
        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery::ServiceIndex;

    fn uri(value: &str) -> Uri {
        value.parse().unwrap()
    }

    fn route(upstreams: &[&str], kind: Option<&str>) -> Route {
        Route {
            name: "ai".into(),
            hosts: vec!["ai.myc".into()],
            upstreams: upstreams.iter().map(|url| (*url).into()).collect(),
            service_kind: kind.map(str::to_owned),
            service_proxy: None,
            remote_token_env: None,
            remote_token_file: None,
            priority: 0,
            require_client_cert: false,
        }
    }

    fn catalog() -> serde_json::Value {
        json!({
            "schema_version": 1,
            "observations": [
                {
                    "schema_version": 1,
                    "service_id": "service/remote/ai",
                    "observed_at": 100,
                    "expires_at": 200,
                    "provenance": {"provider": "mdns", "observer": "remote-node"},
                    "confidence": "strong",
                    "value": {
                        "kind": "ai",
                        "endpoints": ["http://10.0.0.5:8122"],
                        "attributes": {"node_id": "remote-node"}
                    }
                },
                {
                    "schema_version": 1,
                    "service_id": "service/local/ai",
                    "observed_at": 100,
                    "expires_at": 200,
                    "provenance": {"provider": "mdns", "observer": "local-node"},
                    "confidence": "strong",
                    "value": {
                        "kind": "ai",
                        "endpoints": ["http://127.0.0.1:8122"],
                        "attributes": {"node_id": "local-node"}
                    }
                }
            ]
        })
    }

    #[test]
    fn candidates_run_local_then_mesh_then_public_edge() {
        let index = ServiceIndex::from_catalog("local-node", &catalog(), 150).unwrap();
        // Declared with the public edge first: loopback still wins.
        let targets = targets_for(
            &route(&["https://ai.fpl.dev", "http://127.0.0.1:4000"], Some("ai")),
            &index,
        );
        assert_eq!(
            targets
                .iter()
                .map(|target| target.base.to_string())
                .collect::<Vec<_>>(),
            vec![
                "http://127.0.0.1:4000/",
                "http://127.0.0.1:8122/",
                "http://10.0.0.5:8122/",
                "https://ai.fpl.dev/",
            ]
        );
        assert!(!targets[0].remote && targets[0].configured);
        assert!(!targets[1].remote && !targets[1].configured);
        assert!(targets[2].remote && !targets[2].configured);
        assert!(targets[3].remote && targets[3].configured);
    }

    /// A service on this machine advertises the address other nodes reach it
    /// on, so the catalog's ownership decides; the address cannot.
    #[test]
    fn a_local_endpoint_stays_local_when_it_advertises_its_fleet_address() {
        let lease = |id: &str, node: &str, endpoint: &str| {
            json!({
                "schema_version": 1,
                "service_id": format!("service/{id}"),
                "observed_at": 100,
                "expires_at": 200,
                "provenance": {"provider": "mdns", "observer": node},
                "confidence": "strong",
                "value": {
                    "kind": "files",
                    "endpoints": [endpoint],
                    "attributes": {"node_id": node}
                }
            })
        };
        let catalog = json!({
            "schema_version": 1,
            "observations": [
                lease("local", "local-node", "http://10.99.0.4:8803"),
                lease("remote", "remote-node", "http://10.99.0.9:8803"),
            ]
        });
        let index = ServiceIndex::from_catalog("local-node", &catalog, 150).unwrap();
        let targets = targets_for(&route(&[], Some("files")), &index);
        assert_eq!(
            targets
                .iter()
                .map(|target| (target.base.as_str(), target.remote))
                .collect::<Vec<_>>(),
            vec![
                ("http://10.99.0.4:8803/", false),
                ("http://10.99.0.9:8803/", true)
            ]
        );
    }

    #[test]
    fn catalog_routes_converge_update_and_preserve_static_overrides() {
        let lease = |endpoint: &str, expires_at: u64| {
            json!({
                "schema_version": 1,
                "service_id": "service/node-a/hysteresis/hysteresis",
                "observed_at": 100,
                "expires_at": expires_at,
                "provenance": {
                    "provider": "mycelium-application-owner-lease",
                    "observer": "node-a"
                },
                "confidence": "strong",
                "value": {
                    "kind": "hysteresis",
                    "names": ["hysteresis.myc"],
                    "endpoints": [endpoint],
                    "attributes": {"node_id": "node-a"}
                }
            })
        };
        let index = |observation: serde_json::Value| {
            let catalog = json!({"schema_version": 1, "observations": [observation]});
            ServiceIndex::from_catalog("node-b", &catalog, 150).unwrap()
        };
        let static_route = || Route {
            name: "operator-pinned".into(),
            hosts: vec!["hysteresis.myc".into()],
            upstreams: vec!["http://127.0.0.1:8898".into()],
            service_kind: None,
            service_proxy: None,
            remote_token_env: None,
            remote_token_file: None,
            priority: 10,
            require_client_cert: false,
        };

        let published = index(lease("https://agora-one.tail5ba253.ts.net:8444", 200));
        assert!(published.hosts().contains_key("hysteresis.myc"));
        let target = targets_for(
            &Route {
                name: "catalog:hysteresis".into(),
                hosts: vec!["hysteresis.myc".into()],
                upstreams: Vec::new(),
                service_kind: Some("hysteresis".into()),
                service_proxy: None,
                remote_token_env: None,
                remote_token_file: None,
                priority: 0,
                require_client_cert: false,
            },
            &published,
        );
        assert_eq!(
            target.first().map(|target| target.base.as_str()),
            Some("https://agora-one.tail5ba253.ts.net:8444/")
        );

        let mut table = RouteTable::new(Vec::new(), None);
        table.set_discovered(&published);
        let derived = table.select("hysteresis.myc").expect("derived route");
        assert_eq!(derived.name, "catalog:hysteresis");

        // Update: same name, new reachable endpoint; old endpoint withdrawn.
        let updated = index(lease("https://agora-two.tail5ba253.ts.net:8444", 200));
        table.set_discovered(&updated);
        let targets = targets_for(table.select("hysteresis.myc").as_ref().unwrap(), &updated);
        assert_eq!(
            targets.first().map(|target| target.base.as_str()),
            Some("https://agora-two.tail5ba253.ts.net:8444/")
        );

        // Expiry/withdrawal removes the derived route but never an operator override.
        let expired = index(lease("https://agora-two.tail5ba253.ts.net:8444", 120));
        assert!(expired.hosts().is_empty());
        table.set_discovered(&expired);
        assert!(table.select("hysteresis.myc").is_none());
        let mut overridden = RouteTable::new(vec![static_route()], None);
        overridden.set_discovered(&updated);
        assert_eq!(table_derived_count(&overridden), 0);
        assert_eq!(
            overridden.select("hysteresis.myc").map(|route| route.name),
            Some("operator-pinned".into())
        );

        // Reconnect full snapshot restores the catalog route.
        table.set_discovered(&published);
        assert_eq!(
            table.select("hysteresis.myc").map(|route| route.name),
            Some("catalog:hysteresis".into())
        );
    }

    #[test]
    fn placement_is_independent_of_client_and_replicas_fail_over() {
        let lease = |node: &str, endpoint: &str| {
            json!({
                "schema_version": 1,
                "service_id": format!("service/{node}/hysteresis/hysteresis"),
                "observed_at": 100,
                "expires_at": 200,
                "provenance": {
                    "provider": "mycelium-application-owner-lease",
                    "observer": node
                },
                "confidence": "strong",
                "value": {
                    "kind": "hysteresis",
                    "names": ["hysteresis.myc"],
                    "endpoints": [endpoint],
                    "attributes": {"node_id": node, "healthz": "/health"}
                }
            })
        };
        let catalog = json!({
            "schema_version": 1,
            "observations": [
                lease("agora", "https://agora-one.tail5ba253.ts.net:8444"),
                lease("pris", "https://pris.tail5ba253.ts.net:8444")
            ]
        });
        let derived = || Route {
            name: "catalog:hysteresis".into(),
            hosts: vec!["hysteresis.myc".into()],
            upstreams: Vec::new(),
            service_kind: Some("hysteresis".into()),
            service_proxy: None,
            remote_token_env: None,
            remote_token_file: None,
            priority: 0,
            require_client_cert: false,
        };

        // Neo is a thin client: no local Hysteresis placement, both remote
        // healthy replicas are discoverable under the same hostname.
        let neo = ServiceIndex::from_catalog("neo", &catalog, 150).unwrap();
        assert_eq!(
            neo.hosts().get("hysteresis.myc").map(String::as_str),
            Some("hysteresis")
        );
        let neo_targets = targets_for(&derived(), &neo);
        assert_eq!(neo_targets.len(), 2);
        assert!(neo_targets.iter().all(|target| target.remote));
        let mut table = RouteTable::new(Vec::new(), None);
        table.set_discovered(&neo);
        assert_eq!(
            table.select("hysteresis.myc").map(|route| route.name),
            Some("catalog:hysteresis".into())
        );

        // On a node hosting a replica, local placement is preferred while the
        // remote replica remains a failover candidate.
        let agora = ServiceIndex::from_catalog("agora", &catalog, 150).unwrap();
        let agora_targets = targets_for(&derived(), &agora);
        assert_eq!(agora_targets.len(), 2);
        assert!(!agora_targets[0].remote);
        assert_eq!(
            agora_targets[0].base.as_str(),
            "https://agora-one.tail5ba253.ts.net:8444/"
        );
        assert!(agora_targets[1].remote);

        // Relocate/withdraw one placement: clients keep the same route name and
        // converge on the remaining replica with no client edit.
        let relocated = json!({
            "schema_version": 1,
            "observations": [lease("pris", "https://pris.tail5ba253.ts.net:8444")]
        });
        let neo_relocated = ServiceIndex::from_catalog("neo", &relocated, 150).unwrap();
        table.set_discovered(&neo_relocated);
        let targets = targets_for(
            table.select("hysteresis.myc").as_ref().unwrap(),
            &neo_relocated,
        );
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].base.as_str(),
            "https://pris.tail5ba253.ts.net:8444/"
        );

        // Withdraw the last placement: route disappears on all clients.
        let empty = ServiceIndex::from_catalog(
            "neo",
            &json!({"schema_version": 1, "observations": []}),
            150,
        )
        .unwrap();
        table.set_discovered(&empty);
        assert!(table.select("hysteresis.myc").is_none());

        // Reconnect full snapshot restores the current placement fleet-wide.
        table.set_discovered(&neo);
        assert_eq!(
            table.select("hysteresis.myc").map(|route| route.name),
            Some("catalog:hysteresis".into())
        );
    }

    fn table_derived_count(table: &RouteTable) -> usize {
        table.total_routes() - table.routes().len()
    }

    #[test]
    fn a_discovered_peer_never_receives_the_callers_credential() {
        let route = route(&["https://ai.fpl.dev"], Some("ai"));
        let caller = Some("Bearer local-only");
        let target = |base: &str, remote: bool, configured: bool| Target {
            base: reqwest::Url::parse(base).unwrap(),
            remote,
            configured,
        };
        assert_eq!(
            target_authorization(
                &route,
                &target("http://127.0.0.1:4000", false, false),
                caller
            )
            .unwrap(),
            caller.map(str::to_owned)
        );
        // A configured public fallback was chosen by the operator, so the
        // caller's key reaches it when no separate remote credential exists.
        assert_eq!(
            target_authorization(&route, &target("https://ai.fpl.dev", true, true), caller)
                .unwrap(),
            caller.map(str::to_owned)
        );
        assert!(
            target_authorization(&route, &target("http://10.0.0.5:8122", true, false), caller)
                .is_err()
        );
        // No caller credential means nothing can leak to the discovered peer;
        // credential-free/SSO-cookie apps can use catalog-derived routes.
        assert_eq!(
            target_authorization(&route, &target("http://10.0.0.5:8122", true, false), None)
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_remote_credential_replaces_the_callers_for_remote_targets_only() {
        let dir = std::env::temp_dir().join(format!("mycelium-credential-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("token");
        std::fs::write(&path, "cloud-key\n").unwrap();
        let mut route = route(&["http://127.0.0.1:4000", "https://ai.fpl.dev"], None);
        route.remote_token_file = Some(path.clone());
        let caller = Some("Bearer local-only");
        let remote = Target {
            base: reqwest::Url::parse("https://ai.fpl.dev").unwrap(),
            remote: true,
            configured: true,
        };
        let local = Target {
            base: reqwest::Url::parse("http://127.0.0.1:4000").unwrap(),
            remote: false,
            configured: true,
        };
        assert_eq!(
            target_authorization(&route, &remote, caller).unwrap(),
            Some("Bearer cloud-key".into())
        );
        assert_eq!(
            target_authorization(&route, &local, caller).unwrap(),
            caller.map(str::to_owned)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prometheus_labels_cannot_break_the_exposition_format() {
        let mut snapshot = FrontdoorUsageSnapshot {
            schema_version: 1,
            generated_at: 10,
            window_seconds: 60,
            ..FrontdoorUsageSnapshot::default()
        };
        snapshot
            .models
            .insert("evil\"} 1\n".into(), Default::default());
        let body = prometheus(&snapshot);
        assert!(body.contains(r#"model="evil\"} 1\n""#));
        assert!(!body.contains("\n 1\n"));
    }

    #[test]
    fn joins_base_paths_without_losing_the_request_path() {
        let base = reqwest::Url::parse("http://127.0.0.1:4000").unwrap();
        assert_eq!(
            upstream_url(&base, &uri("/v1/models?scope=all"))
                .unwrap()
                .as_str(),
            "http://127.0.0.1:4000/v1/models?scope=all"
        );
        let base = reqwest::Url::parse("http://127.0.0.1:4000/api/").unwrap();
        assert_eq!(
            upstream_url(&base, &uri("/v1/models")).unwrap().as_str(),
            "http://127.0.0.1:4000/api/v1/models"
        );
    }

    #[test]
    fn host_falls_back_to_http2_authority() {
        let request = Request::builder()
            .uri("https://ai.myc/hello")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&request), "ai.myc");
        let request = Request::builder()
            .uri("/hello")
            .header("host", "mcp.myc:443")
            .body(Body::empty())
            .unwrap();
        assert_eq!(request_host(&request), "mcp.myc");
    }

    #[test]
    fn an_unknown_name_offers_a_way_home() {
        let response = error_page(
            StatusCode::NOT_FOUND,
            "<evil>.myc",
            "No app is registered at this name.",
            "https",
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = response.into_body();
        let bytes = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { axum::body::to_bytes(body, 8192).await.unwrap() });
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("https://home.myc/"), "{text}");
        assert!(text.contains("&lt;evil&gt;.myc"), "{text}");
        assert!(!text.contains("<evil>.myc"), "{text}");
    }

    #[test]
    fn strips_hop_by_hop_headers() {
        assert!(skip_header("Connection"));
        assert!(!skip_header("Authorization"));
        assert!(should_copy_response_header("Content-Type"));
        assert!(!should_copy_response_header("Transfer-Encoding"));
    }
}

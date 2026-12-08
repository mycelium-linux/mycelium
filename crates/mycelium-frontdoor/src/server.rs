use crate::config::{FrontdoorConfig, MeteringConfig, Route};
use crate::discovery::{is_loopback, ServiceIndex};
use crate::route::RouteTable;
use crate::usage::{self, Metering, StreamUsage, UsageStore};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Request, Response, StatusCode, Uri};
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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// A successful completion body larger than this is not buffered for metering;
/// it is relayed as a stream and counted as unmetered.
const MAX_METERED_BODY_BYTES: usize = 32 * 1024 * 1024;
const USAGE_PERSIST_SECS: u64 = 15;

#[derive(Clone)]
pub(crate) struct FrontdoorState {
    pub(crate) client: reqwest::Client,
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
    let discovery = config
        .routes
        .iter()
        .any(|route| route.service_kind.is_some())
        .then(|| {
            (
                config
                    .mycelium_bin
                    .clone()
                    .expect("validated: service_kind requires mycelium_bin"),
                config.service_refresh_secs,
            )
        });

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
    let state = FrontdoorState {
        client: reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .pool_max_idle_per_host(64)
            // A reverse proxy must relay redirects, not consume them: Jupyter's
            // login sets its session cookie on a 302. Following it here would
            // hide both the cookie and the redirect from the browser.
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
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
/// A task-local rather than a request extension because `serve_connection` is
/// driven inside this task: the identity is bound to the connection, and the
/// handler that reads it runs in the same task.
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
                let service = TowerToHyperService::new(app.clone());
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
    let Some(route) = state.table.read().unwrap().select(&host) else {
        return text(StatusCode::NOT_FOUND, "no route");
    };
    let targets = targets_for(&route, &state.services.read().unwrap());
    if targets.is_empty() {
        return text(StatusCode::SERVICE_UNAVAILABLE, "no backend for route");
    }
    if is_websocket_upgrade(&request) {
        return proxy_websocket(&state, request, &route, targets, &host).await;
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
        Err(_) => return text(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let metering = usage::classify(uri.path(), &body);
    let client = match route.proxy.as_deref() {
        Some(proxy) => {
            let proxy = match reqwest::Proxy::all(proxy) {
                Ok(proxy) => proxy,
                Err(_) => {
                    return text(StatusCode::BAD_GATEWAY, "The app proxy is invalid.");
                }
            };
            match reqwest::Client::builder().proxy(proxy).build() {
                Ok(client) => client,
                Err(_) => {
                    return text(
                        StatusCode::BAD_GATEWAY,
                        "The app proxy could not be created.",
                    );
                }
            }
        }
        None => state.client.clone(),
    };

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
        let mut forwarded = client.request(method.clone(), url);
        for (name, value) in &headers {
            // Authorization is decided per target: a credential minted for the
            // local frontdoor must not be replayed to an unknown peer.
            if skip_header(name.as_str()) || name == "authorization" {
                continue;
            }
            forwarded = forwarded.header(name, value);
        }
        if route.preserve_host {
            forwarded = forwarded.header("host", &host);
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
                return text(StatusCode::BAD_GATEWAY, "upstream unavailable");
            }
        }
    }

    if last_error.is_some() {
        text(StatusCode::BAD_GATEWAY, "upstream unavailable")
    } else {
        text(StatusCode::SERVICE_UNAVAILABLE, "no backend for route")
    }
}

/// A browser WebSocket handshake is a normal HTTP/1.1 request carrying
/// `Connection: Upgrade` and `Upgrade: websocket`. The generic proxy below
/// buffers the body and uses reqwest, which deliberately drops those headers;
/// that is correct for ordinary requests but turns a kernel channel into a 400.
fn is_websocket_upgrade(request: &Request<Body>) -> bool {
    fn token_present(request: &Request<Body>, name: &str, wanted: &str) -> bool {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(',')
                    .any(|part| part.trim().eq_ignore_ascii_case(wanted))
            })
    }
    token_present(request, "upgrade", "websocket")
        && token_present(request, "connection", "upgrade")
}

/// Bridge a client WebSocket upgrade to a plain-HTTP upstream. The frontdoor
/// keeps the caller's credential for local targets and the route's credential
/// for remote targets, forwards Origin and the WebSocket handshake headers, and
/// preserves the original Host so the application's origin check sees the name
/// the browser used. After the 101 both sides are raw byte streams.
async fn proxy_websocket(
    state: &FrontdoorState,
    request: Request<Body>,
    route: &Route,
    targets: Vec<Target>,
    host: &str,
) -> Response<Body> {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let caller_credential = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let path = uri
        .path_and_query()
        .map(|value| value.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    let client_upgrade = hyper::upgrade::on(request);

    let mut last_error = None;
    for target in targets {
        if target.base.scheme() != "http" {
            last_error = Some(format!(
                "{} websocket upstream is not plain http",
                target.base
            ));
            continue;
        }
        let Some(upstream_host) = target.base.host_str() else {
            last_error = Some("websocket upstream has no host".to_owned());
            continue;
        };
        let upstream_host = upstream_host.trim_start_matches('[').trim_end_matches(']');
        let upstream_port = target.base.port_or_known_default().unwrap_or(80);
        let upstream_addr = match upstream_host.parse::<std::net::IpAddr>() {
            Ok(address) => std::net::SocketAddr::new(address, upstream_port),
            Err(_) => match tokio::net::lookup_host((upstream_host, upstream_port)).await {
                Ok(mut addresses) => match addresses.next() {
                    Some(address) => address,
                    None => {
                        last_error = Some(format!("{} resolved to no address", target.base));
                        continue;
                    }
                },
                Err(error) => {
                    last_error = Some(format!("{} resolve failed: {error}", target.base));
                    continue;
                }
            },
        };
        let mut upstream = match connect_websocket_upstream(route, &target, upstream_addr).await {
            Ok(stream) => stream,
            Err(error) => {
                last_error = Some(format!("{} connect failed: {error}", target.base));
                continue;
            }
        };

        let mut handshake = format!("{} {} HTTP/1.1\r\n", method, path);
        for (name, value) in &headers {
            let name = name.as_str();
            if name.eq_ignore_ascii_case("host")
                || name.eq_ignore_ascii_case("authorization")
                || name.eq_ignore_ascii_case("content-length")
                || name.eq_ignore_ascii_case("transfer-encoding")
            {
                continue;
            }
            if let Ok(value) = value.to_str() {
                handshake.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        match target_authorization(route, &target, caller_credential.as_deref()) {
            Ok(Some(credential)) => {
                handshake.push_str(&format!("authorization: {credential}\r\n"));
            }
            Ok(None) => {}
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        }
        handshake.push_str(&format!("host: {host}\r\n"));
        handshake.push_str(&format!("x-forwarded-host: {host}\r\n"));
        handshake.push_str(&format!(
            "x-forwarded-proto: {}\r\n\r\n",
            state.forwarded_proto
        ));
        if let Err(error) = upstream.write_all(handshake.as_bytes()).await {
            last_error = Some(format!("{} handshake write failed: {error}", target.base));
            continue;
        }
        if let Err(error) = upstream.flush().await {
            last_error = Some(format!("{} handshake flush failed: {error}", target.base));
            continue;
        }

        let mut received = Vec::new();
        let header_end = loop {
            if received.len() > 64 * 1024 {
                last_error = Some("websocket upstream headers exceeded bound".to_owned());
                break None;
            }
            let mut chunk = [0u8; 4096];
            match upstream.read(&mut chunk).await {
                Ok(0) => {
                    last_error = Some(format!("{} closed during handshake", target.base));
                    break None;
                }
                Ok(read) => received.extend_from_slice(&chunk[..read]),
                Err(error) => {
                    last_error = Some(format!("{} handshake read failed: {error}", target.base));
                    break None;
                }
            }
            if let Some(position) = find_bytes(&received, b"\r\n\r\n") {
                break Some(position + 4);
            }
        };
        let Some(header_end) = header_end else {
            continue;
        };
        let header_bytes = received[..header_end].to_vec();
        let remainder = received[header_end..].to_vec();
        let header_text = String::from_utf8_lossy(&header_bytes);
        let mut lines = header_text.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(0);
        if status != 101 {
            // This is an application decision (auth/origin/path), not a
            // connect failure: relay the status and do not try another peer.
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            return text(status, "upstream websocket rejected");
        }
        let mut builder = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
        for line in lines {
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length")
                || name.eq_ignore_ascii_case("transfer-encoding")
            {
                continue;
            }
            if let (Ok(name), Ok(value)) = (
                axum::http::header::HeaderName::from_bytes(name.as_bytes()),
                axum::http::header::HeaderValue::from_str(value),
            ) {
                builder = builder.header(name, value);
            }
        }
        let response = match builder.body(Body::empty()) {
            Ok(response) => response,
            Err(error) => {
                last_error = Some(format!("websocket response invalid: {error}"));
                continue;
            }
        };
        tokio::spawn(async move {
            let Ok(client) = client_upgrade.await else {
                return;
            };
            let mut client = TokioIo::new(client);
            if !remainder.is_empty() && client.write_all(&remainder).await.is_err() {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        });
        return response;
    }

    if let Some(error) = last_error {
        eprintln!(
            "mycelium-frontdoor: websocket route {}: {error}",
            route.name
        );
    }
    text(StatusCode::BAD_GATEWAY, "upstream websocket unavailable")
}

/// Open a WebSocket upstream, optionally through the route's loopback CONNECT
/// proxy (the existing mycelium/service/1 adapter). Without a proxy this is the
/// original direct TCP connection.
async fn connect_websocket_upstream(
    route: &Route,
    target: &Target,
    direct: std::net::SocketAddr,
) -> Result<TcpStream, String> {
    let Some(proxy) = route.proxy.as_deref() else {
        return TcpStream::connect(direct)
            .await
            .map_err(|error| error.to_string());
    };
    let proxy_url = reqwest::Url::parse(proxy).map_err(|error| error.to_string())?;
    let proxy_host = proxy_url
        .host_str()
        .ok_or_else(|| "proxy has no host".to_string())?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let proxy_port = proxy_url
        .port_or_known_default()
        .ok_or_else(|| "proxy has no port".to_string())?;
    let proxy_addr = match proxy_host.parse::<std::net::IpAddr>() {
        Ok(address) => std::net::SocketAddr::new(address, proxy_port),
        Err(_) => tokio::net::lookup_host((proxy_host.as_str(), proxy_port))
            .await
            .map_err(|error| error.to_string())?
            .next()
            .ok_or_else(|| "proxy resolved to no address".to_string())?,
    };
    let mut stream = TcpStream::connect(proxy_addr)
        .await
        .map_err(|error| error.to_string())?;
    let upstream_host = target
        .base
        .host_str()
        .ok_or_else(|| "upstream has no host".to_string())?;
    let upstream_port = target.base.port_or_known_default().unwrap_or(80);
    let authority = format!("{upstream_host}:{upstream_port}");
    let request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    let mut received = Vec::new();
    let mut chunk = [0u8; 1024];
    while !received.windows(4).any(|window| window == b"\r\n\r\n") {
        if received.len() > 16 * 1024 {
            return Err("proxy CONNECT headers exceeded bound".into());
        }
        let read = stream
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            return Err("proxy closed during CONNECT".into());
        }
        received.extend_from_slice(&chunk[..read]);
    }
    let text = String::from_utf8_lossy(&received);
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(format!("proxy CONNECT returned {status}"));
    }
    Ok(stream)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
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
            return Err(format!(
                "{} is a discovered peer but route `{}` has no remote_token_env or remote_token_file",
                target.base, route.name
            ));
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
        preserve_host: false,
        service_kind: None,
        remote_token_env: None,
        remote_token_file: None,
        proxy: None,
        priority: 0,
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
            preserve_host: false,
            service_kind: kind.map(str::to_owned),
            remote_token_env: None,
            remote_token_file: None,
            proxy: None,
            priority: 0,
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
    fn strips_hop_by_hop_headers() {
        assert!(skip_header("Connection"));
        assert!(!skip_header("Authorization"));
        assert!(should_copy_response_header("Content-Type"));
        assert!(!should_copy_response_header("Transfer-Encoding"));
    }
}

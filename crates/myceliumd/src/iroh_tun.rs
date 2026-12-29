//! The daemon owns the L3 tunnel.
//!
//! Registration is a daemon responsibility, not a client one. The catalog and
//! the observation lease are both daemon state: a client that registers itself
//! leaves a stale observation until its TTL when it crashes, and the node then
//! looks alive while routing nowhere. Here the daemon keeps the key, spawns
//! `iroh-tun`, restarts it, and publishes an observation that expires on its own
//! if this process stops renewing it.
//!
//! The split is deliberate:
//! - the daemon owns what this node *claims* (identity, overlay prefixes),
//!   because claims are catalog facts;
//! - the child owns where it *sends* (its learned route table), because only the
//!   process holding the endpoint knows it.
//!
//! Nothing is published unless both agree, which is what makes a wedged child
//! disappear from the catalog instead of lingering as a route to nowhere.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fpl_resource_observation::Service;
use mycelium_core::Observation;
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};

/// The service kind peers look for. `iroh-tun` matches it byte for byte; a
/// qualified `iroh-tun/1` would also match on the consumer side.
pub const KIND: &str = "iroh-tun";
/// Long enough that a slow tick is not an outage, short enough that a dead
/// daemon stops advertising within a minute.
const LEASE_SECONDS: u64 = 60;
/// Config is re-read and the child reaped on this cadence. Small enough that
/// `mycelium iroh-tun config --write` takes effect while you watch.
const SUPERVISE_TICK: Duration = Duration::from_secs(5);
const MIN_WEDGE_SECS: u64 = 120;
const BACKOFF_CAP_SECS: u64 = 60;
/// Route MTU clamped onto every kernel route the child installs.
///
/// The tun device MTU is 1280 (the IPv6 floor), but one inner packet rides
/// one iroh QUIC datagram and `max_datagram_size()` is ~1200 on the paths
/// we have measured, so a full-size 1280-byte segment is dropped by the
/// helper and, before the helper learned IPv6 packet-too-big, TCP
/// PMTU-blackholed at its first full-size segment (qualification8 QEMU:
/// 256 KiB, 0 bytes in 20 s, both directions). 1000 is the fleet-proven
/// diagnostic value that carried the same transfer in under a second; it
/// keeps ~200 bytes of headroom under the observed datagram bound for
/// paths whose bound is a little lower, at a throughput cost this overlay
/// does not feel. It is a route metric, not a device MTU: the device stays
/// at the IPv6 floor and only routes into the tunnel are clamped.
const ROUTE_MTU: u16 = 1000;
/// TCP MSS advertised on clamped routes. 800 + 60 bytes of IPv6/TCP header
/// is 860, comfortably under [`ROUTE_MTU`], so a clamped flow never emits a
/// segment the route MTU would have to fragment or drop even if the peer
/// ignores the route MTU and honours only the MSS it was offered. Same
/// fleet-proven diagnostic pair as [`ROUTE_MTU`].
const ROUTE_ADVMSS: u16 = 800;

/// Every file the supervisor touches, injected rather than read from the global
/// home so the whole supervisor can be exercised against a temp directory.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub key: PathBuf,
    pub status: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    pub fn under(home: &Path) -> Self {
        Self {
            config: home.join("iroh-tun.json"),
            key: home.join("iroh-tun.key"),
            status: home.join("iroh-tun-status.json"),
            log: home.join("iroh-tun.log"),
        }
    }
}

/// `~/.mycelium/iroh-tun.json`. The file's existence is the enable switch; a
/// present file without `enabled` is enabled.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tun: Option<String>,
    #[serde(default = "default_mtu")]
    pub mtu: u16,
    /// Prefixes this node answers for, as seen by peers. Empty is legal: a
    /// client-only node reaches the overlay and advertises nothing, which is
    /// how the first node in a fleet bootstraps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay: Vec<String>,
    #[serde(default = "default_refresh_secs")]
    pub refresh_secs: u64,
    /// Published as an address hint so a peer can dial without a lookup. Only a
    /// specific address is useful; `0.0.0.0:0` is not a hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    /// A privileged service (root LaunchDaemon or systemd unit) runs the child.
    /// This daemon still owns the key, the endpoint identity and the published
    /// observation, but it never spawns or reaps the tunnel in this mode. The
    /// privileged child writes the same status file the daemon reads.
    #[serde(default)]
    pub external: bool,
    /// Where the tunnel writes its status. A privileged child cannot safely
    /// write into a user-writable directory (a symlink there would redirect a
    /// root write), so the installer points this at a root-owned runtime
    /// directory. The default remains the per-user file beside the config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mycelium_binary: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            tun: None,
            mtu: default_mtu(),
            overlay: Vec::new(),
            refresh_secs: default_refresh_secs(),
            listen: None,
            external: false,
            status: None,
            binary: None,
            mycelium_binary: None,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_mtu() -> u16 {
    1280
}

fn default_refresh_secs() -> u64 {
    15
}

impl Config {
    /// Reject what the child would reject, here, where the message can name the
    /// file. Overlay prefixes are normalized to masked CIDR so two spellings of
    /// the same prefix cannot become two routes.
    pub fn validate(mut self) -> Result<Self, String> {
        if !self.enabled {
            return Ok(self);
        }
        let tun = self.tun.as_deref().unwrap_or_default();
        if tun.is_empty()
            || tun.len() > 32
            || !tun
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(
                "`tun` is required and names one interface (letters, digits, - or _)".into(),
            );
        }
        if !(576..=9000).contains(&self.mtu) {
            return Err("`mtu` must be between 576 and 9000".into());
        }
        if !(1..=300).contains(&self.refresh_secs) {
            return Err("`refresh_secs` must be between 1 and 300".into());
        }
        if let Some(listen) = &self.listen {
            listen
                .parse::<std::net::SocketAddr>()
                .map_err(|_| format!("`listen` must be an IP:PORT socket address, got {listen}"))?;
        }
        if let Some(status) = &self.status {
            if !status.is_absolute() {
                return Err("`status` must be an absolute path".into());
            }
        }
        let mut overlay = Vec::new();
        for value in &self.overlay {
            let prefix = normalize_prefix(value)?;
            if !overlay.contains(&prefix) {
                overlay.push(prefix);
            }
        }
        overlay.sort();
        self.overlay = overlay;
        Ok(self)
    }
}

/// A default route cannot be a claim about one node: publishing it would make
/// every consumer send everything here.
fn normalize_prefix(value: &str) -> Result<String, String> {
    let (address, length) = mycelium_core::parse_cidr(value)
        .ok_or_else(|| format!("overlay prefix `{value}` is not CIDR notation"))?;
    if length == 0 {
        return Err(format!(
            "overlay prefix `{value}` is a default route; publish the prefixes this node owns"
        ));
    }
    let masked = match address {
        std::net::IpAddr::V4(v4) => {
            let mask = u32::MAX << (32 - u32::from(length));
            std::net::IpAddr::V4((u32::from(v4) & mask).into())
        }
        std::net::IpAddr::V6(v6) => {
            let mask = u128::MAX << (128 - u32::from(length));
            std::net::IpAddr::V6((u128::from(v6) & mask).into())
        }
    };
    Ok(format!("{masked}/{length}"))
}

/// The child's own report, written every beat. Only the process holding the
/// endpoint knows its route table, so the daemon reads it rather than guessing.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Status {
    pub schema_version: u32,
    pub endpoint_id: String,
    pub tun: String,
    pub mtu: u16,
    pub observed_at: u64,
    #[serde(default)]
    pub routes: Vec<StatusRoute>,
    #[serde(default)]
    pub refresh_failures: u32,
    /// Prefixes the child put in the host route table. A prefix can be learned
    /// and absent here when the kernel refused it; that is the difference
    /// between routing and merely knowing.
    #[serde(default)]
    pub kernel_routes: Vec<String>,
    #[serde(default)]
    pub kernel_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StatusRoute {
    pub prefix: String,
    pub peer: String,
}

/// Split the child's learned routes into peers and self.
///
/// A child that learns the overlay prefix it answers for from the catalog is
/// not evidence of a peer: it installs a route to its own endpoint, which looks
/// exactly like a healthy peer route to every count in the UI. Counting it
/// separately is the difference between "this overlay has one member" and
/// "this overlay works", and the two must not share a number.
fn route_counts(routes: &[StatusRoute], endpoint_id: Option<&str>) -> (usize, usize) {
    let Some(own) = endpoint_id else {
        return (routes.len(), 0);
    };
    let self_routes = routes.iter().filter(|route| route.peer == own).count();
    (routes.len() - self_routes, self_routes)
}

/// One supervisor per daemon. Disabled is a normal state, not an error.
pub struct Supervisor {
    paths: Paths,
    state: tokio::sync::Mutex<State>,
}

#[derive(Default)]
struct State {
    config: Option<Config>,
    config_error: Option<String>,
    child: Option<tokio::process::Child>,
    pid: Option<u32>,
    started_at: Option<u64>,
    endpoint_id: Option<String>,
    routes: Vec<StatusRoute>,
    kernel_routes: Vec<String>,
    kernel_error: Option<String>,
    status_age: Option<u64>,
    refresh_failures: u32,
    restarts: u32,
    retry_at: Option<Instant>,
    last_exit: Option<String>,
    last_error: Option<String>,
    reported: Option<String>,
    identity_address: Option<String>,
    address_error: Option<String>,
    /// Route metrics the supervisor clamped onto kernel routes on the last
    /// tick that ran the clamp pass; `None` when no pass has run (disabled,
    /// config absent, external mode, no fresh status yet), so the report
    /// never claims a clamp that is not in force.
    route_mtu: Option<u16>,
    route_advmss: Option<u16>,
    /// Prefixes successfully clamped on the last pass, normalized and sorted.
    clamped_routes: Vec<String>,
    /// Why the last pass could not clamp everything it was asked to.
    clamp_error: Option<String>,
}

impl State {
    /// Forget any clamp claim. The kernel routes themselves belong to the
    /// child (and die with its tun device); this only keeps the report
    /// truthful when the supervisor is no longer clamping.
    fn clear_clamp(&mut self) {
        self.route_mtu = None;
        self.route_advmss = None;
        self.clamped_routes.clear();
        self.clamp_error = None;
    }
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Supervisor {
    pub fn new() -> Self {
        Self::at(Paths::under(&crate::home_dir()))
    }

    pub fn at(paths: Paths) -> Self {
        Self {
            paths,
            state: tokio::sync::Mutex::new(State::default()),
        }
    }

    /// One supervision step: reload config, reap or start the child, and return
    /// the observation to publish if the tunnel is demonstrably working.
    pub async fn tick(&self, node: &str, now: u64) -> Option<Observation> {
        let mut state = self.state.lock().await;
        let note = |state: &mut State, message: String| {
            if state.reported.as_deref() != Some(message.as_str()) {
                eprintln!("myceliumd: iroh-tun: {message}");
                state.reported = Some(message.clone());
            }
            state.last_error = Some(message);
        };

        match load_config(&self.paths.config) {
            Ok(Some(config)) => {
                if state.config.as_ref() != Some(&config) {
                    // A changed config is a different tunnel: the old process
                    // was started with flags that no longer describe it.
                    stop_child(&mut state).await;
                    state.endpoint_id = None;
                    state.clear_clamp();
                    state.config = Some(config);
                    state.retry_at = None;
                    state.restarts = 0;
                }
                state.config_error = None;
            }
            Ok(None) => {
                if state.config.is_some() {
                    stop_child(&mut state).await;
                }
                state.config = None;
                state.config_error = None;
                state.endpoint_id = None;
                state.routes.clear();
                state.kernel_routes.clear();
                state.identity_address = None;
                state.address_error = None;
                state.clear_clamp();
                return None;
            }
            Err(error) => {
                // An unreadable or invalid config is the operator's intent
                // unknown: stop rather than run a tunnel the file contradicts.
                stop_child(&mut state).await;
                state.config = None;
                state.endpoint_id = None;
                state.routes.clear();
                state.kernel_routes.clear();
                state.identity_address = None;
                state.address_error = None;
                state.clear_clamp();
                state.config_error = Some(error.clone());
                note(&mut state, error);
                return None;
            }
        }
        let config = state.config.clone()?;

        if !config.enabled {
            // `enabled: false` is an operator instruction, not a label: stop
            // the child, withdraw every route claim, and publish nothing.
            // The config file stays, so re-enabling is the same one-file edit.
            stop_child(&mut state).await;
            state.endpoint_id = None;
            state.routes.clear();
            state.kernel_routes.clear();
            state.kernel_error = None;
            state.status_age = None;
            state.retry_at = None;
            state.identity_address = None;
            state.address_error = None;
            state.clear_clamp();
            state.last_error = None;
            state.reported = None;
            return None;
        }

        let key = match ensure_key(&self.paths.key) {
            Ok(key) => key,
            Err(error) => {
                stop_child(&mut state).await;
                state.clear_clamp();
                note(&mut state, error);
                return None;
            }
        };
        let binary = resolve_binary(config.binary.as_ref(), "iroh-tun");
        if state.endpoint_id.is_none() {
            match print_id(&binary, config.tun.as_deref().unwrap_or_default(), &key).await {
                Ok(id) => state.endpoint_id = Some(id),
                Err(error) => {
                    stop_child(&mut state).await;
                    state.clear_clamp();
                    note(&mut state, error);
                    return None;
                }
            }
        }
        let endpoint_id = state.endpoint_id.clone()?;

        // Reap before starting: one child, never two. An external tunnel is owned
        // by the privileged service; this daemon has no child to reap or start.
        if config.external {
            if state.child.is_some() {
                stop_child(&mut state).await;
            }
            state.pid = None;
            state.retry_at = None;
        }
        if let Some(child) = state.child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let detail = last_log_line(&self.paths.log)
                        .map(|line| format!("iroh-tun exited ({status}): {line}"))
                        .unwrap_or_else(|| format!("iroh-tun exited ({status})"));
                    state.child = None;
                    state.pid = None;
                    let lived = state.started_at.map(|at| now.saturating_sub(at));
                    state.started_at = None;
                    // A child that ran a while and then died is a new problem,
                    // not a continuation of the crash loop.
                    if lived.is_some_and(|seconds| seconds >= BACKOFF_CAP_SECS) {
                        state.restarts = 0;
                    }
                    state.restarts = state.restarts.saturating_add(1);
                    let delay = 1u64
                        .checked_shl(state.restarts.min(6))
                        .unwrap_or(BACKOFF_CAP_SECS)
                        .min(BACKOFF_CAP_SECS);
                    state.retry_at = Some(Instant::now() + Duration::from_secs(delay));
                    state.last_exit = Some(detail.clone());
                    note(&mut state, detail);
                }
                Ok(None) => {}
                Err(error) => {
                    state.child = None;
                    state.pid = None;
                    note(&mut state, format!("reap iroh-tun: {error}"));
                }
            }
        }

        if !config.external
            && state.child.is_none()
            && state.retry_at.is_none_or(|at| Instant::now() >= at)
        {
            let mycelium_binary = resolve_binary(config.mycelium_binary.as_ref(), "mycelium");
            match spawn(
                &self.paths,
                &config,
                &binary,
                &mycelium_binary,
                &key,
                &endpoint_id,
                config.status.as_deref().unwrap_or(&self.paths.status),
            ) {
                Ok(child) => {
                    state.pid = child.id();
                    state.child = Some(child);
                    state.started_at = Some(now);
                    state.retry_at = None;
                    state.reported = None;
                    state.last_error = None;
                }
                Err(error) => {
                    state.restarts = state.restarts.saturating_add(1);
                    let delay = 1u64
                        .checked_shl(state.restarts.min(6))
                        .unwrap_or(BACKOFF_CAP_SECS)
                        .min(BACKOFF_CAP_SECS);
                    state.retry_at = Some(Instant::now() + Duration::from_secs(delay));
                    note(&mut state, error);
                }
            }
        }

        // Identity address. The helper creates the tun device and installs
        // peer routes, but assigns no local address; in external mode the
        // privileged wrapper does that, so in daemon-spawned mode the
        // supervisor must. Re-asserted every tick (idempotent `replace`):
        // the device may not exist on the first ticks after spawn, and a
        // restarted child recreates it without the address (the S22 race).
        // Only the identity-derived /128, never a claimed subnet.
        if !config.external && state.child.is_some() {
            match identity_address(node) {
                Some(address) => {
                    state.identity_address = Some(address.clone());
                    match assign_identity_address(
                        config.tun.as_deref().unwrap_or_default(),
                        &address,
                    )
                    .await
                    {
                        Ok(()) => state.address_error = None,
                        Err(error) => {
                            state.address_error = Some(error.clone());
                            note(&mut state, error);
                        }
                    }
                }
                None => {
                    state.identity_address = None;
                    state.address_error = Some(
                        "node identity does not derive an overlay /128; identity address not assigned"
                            .into(),
                    );
                }
            }
        }

        // The child's evidence. Stale means wedged, and wedged means it may not
        // speak for this node in the catalog.
        let status_path = config.status.as_deref().unwrap_or(&self.paths.status);
        let status = read_status(status_path);
        let wedged_after = (config.refresh_secs * 5).max(MIN_WEDGE_SECS);
        match status {
            Ok(Some(status)) if status.endpoint_id == endpoint_id => {
                state.status_age = Some(now.saturating_sub(status.observed_at));
                state.routes = status.routes.clone();
                state.kernel_routes = status.kernel_routes.clone();
                state.kernel_error = status.kernel_error.clone();
                state.refresh_failures = status.refresh_failures;
                if !config.external
                    && now.saturating_sub(status.observed_at) > wedged_after
                    && state.child.is_some()
                {
                    stop_child(&mut state).await;
                    state.restarts = state.restarts.saturating_add(1);
                    state.retry_at = Some(Instant::now() + Duration::from_secs(1));
                    note(
                        &mut state,
                        format!(
                            "iroh-tun stopped reporting for {}s; restarting it",
                            now.saturating_sub(status.observed_at)
                        ),
                    );
                }
            }
            Ok(Some(_)) => {
                // A status document from a previous identity describes a tunnel
                // that no longer exists.
                state.status_age = None;
                state.routes.clear();
                state.kernel_routes.clear();
                state.kernel_error = None;
            }
            Ok(None) => {
                state.status_age = None;
                state.routes.clear();
                state.kernel_routes.clear();
                state.kernel_error = None;
            }
            Err(error) => {
                state.status_age = None;
                state.routes.clear();
                state.kernel_routes.clear();
                state.kernel_error = None;
                note(&mut state, error);
            }
        }

        // MSS clamp. The child installs kernel routes unclamped (its
        // reconcile is diff-only, so it will not revisit a route it already
        // installed), and a route metric is the one place the kernel learns
        // this tunnel cannot carry a full 1280-byte segment. Re-asserted
        // every tick on the fresh status, like the identity address: a
        // restarted child recreates routes unclamped, a newly learned peer
        // appears unclamped, and neither survives one tick. Packaged mode
        // only — in external mode the privileged wrapper owns the device,
        // the address and the routes, and this daemon must not fight it;
        // the report fields stay null there rather than claiming a clamp
        // somebody else may or may not have applied.
        let fresh = state
            .status_age
            .is_some_and(|age| age <= (config.refresh_secs * 3).max(LEASE_SECONDS));
        if !config.external && state.child.is_some() && fresh {
            let (route_mtu, route_advmss) = clamp_values(config.mtu);
            let (prefixes, mut errors) = clamp_prefixes(
                &state.kernel_routes,
                &state.routes,
                state.endpoint_id.as_deref(),
            );
            let tun = config.tun.as_deref().unwrap_or_default();
            let mut clamped = Vec::new();
            for prefix in &prefixes {
                match clamp_route(tun, prefix, route_mtu, route_advmss).await {
                    Ok(()) => clamped.push(prefix.clone()),
                    Err(error) => errors.push(error),
                }
            }
            let clamp_error = (!errors.is_empty()).then(|| errors.join("; "));
            if clamp_error != state.clamp_error {
                if let Some(error) = &clamp_error {
                    eprintln!("myceliumd: iroh-tun: route clamp: {error}");
                }
            }
            state.route_mtu = Some(route_mtu);
            state.route_advmss = Some(route_advmss);
            state.clamped_routes = clamped;
            state.clamp_error = clamp_error;
        } else {
            state.clear_clamp();
        }

        let running = state.child.is_some() || config.external;
        if config.external && !fresh {
            note(
                &mut state,
                "external iroh-tun has not written a fresh status; check the privileged service"
                    .into(),
            );
        }
        if !running || !fresh {
            return None;
        }
        match observation(
            node,
            &endpoint_id,
            &config,
            &state.routes,
            state.refresh_failures,
            now,
        ) {
            Ok(observation) => {
                // Healthy again: an error from an earlier tick is history, and a
                // status that keeps showing it teaches the operator to ignore it.
                state.last_error = None;
                Some(observation)
            }
            Err(error) => {
                // Publishing must never take the daemon down because one node id
                // is unspeakable; it is reported and retried next tick.
                note(&mut state, error);
                None
            }
        }
    }

    pub async fn stop(&self) {
        let mut state = self.state.lock().await;
        stop_child(&mut state).await;
        state.clear_clamp();
        state.retry_at = None;
    }

    pub async fn restart(&self) {
        let mut state = self.state.lock().await;
        stop_child(&mut state).await;
        state.retry_at = None;
        state.restarts = 0;
        state.last_error = None;
    }

    /// The daemon's own account of itself, for `mycelium iroh-tun status` and
    /// for doctor. Every field is a fact this process holds, not a re-derivation.
    pub async fn report(&self, node: &str, now: u64) -> serde_json::Value {
        let state = self.state.lock().await;
        let config = state.config.clone();
        let enabled = config.as_ref().is_some_and(|c| c.enabled);
        let running =
            enabled && (state.child.is_some() || config.as_ref().is_some_and(|c| c.external));
        let fresh = state.status_age.is_some_and(|age| {
            age <= config
                .as_ref()
                .map_or(0, |c| (c.refresh_secs * 3).max(LEASE_SECONDS))
        });
        let (peer_routes, self_routes) = route_counts(&state.routes, state.endpoint_id.as_deref());
        serde_json::json!({
            "enabled": enabled,
            "config": self.paths.config.display().to_string(),
            "config_error": state.config_error,
            "running": running,
            "external": config.as_ref().is_some_and(|c| c.external),
            "pid": state.pid,
            "endpoint_id": state.endpoint_id,
            "tun": config.as_ref().and_then(|c| c.tun.clone()),
            "mtu": config.as_ref().map(|c| c.mtu),
            "overlay": config.as_ref().map(|c| c.overlay.clone()).unwrap_or_default(),
            "listen": config.as_ref().and_then(|c| c.listen.clone()),
            "routes": state.routes,
            "peer_routes": peer_routes,
            "self_routes": self_routes,
            "kernel_routes": state.kernel_routes,
            "kernel_error": state.kernel_error,
            "refresh_failures": state.refresh_failures,
            "status_age_secs": state.status_age,
            "publishing": running && fresh,
            "restarts": state.restarts,
            "last_exit": state.last_exit,
            "last_error": state.last_error,
            "identity_address": state.identity_address,
            "address_error": state.address_error,
            "route_mtu": state.route_mtu,
            "route_advmss": state.route_advmss,
            "clamped_routes": state.clamped_routes,
            "clamp_error": state.clamp_error,
            "log": self.paths.log.display().to_string(),
            "status_file": config
                .as_ref()
                .and_then(|c| c.status.clone())
                .unwrap_or_else(|| self.paths.status.clone())
                .display()
                .to_string(),
            "node": node,
            "observed_at": now,
        })
    }
}

/// The overlay /128 this node owns, derived from its identity alone — the
/// same derivation `mycelium iroh-tun address` prints, so the address the
/// supervisor assigns is the address peers route to.
fn identity_address(node: &str) -> Option<String> {
    mycelium_dns_policy::addresses::overlay_address(node).map(|address| format!("{address}/128"))
}

/// Assign the identity /128 to the tun device. Linux-only: the packaged
/// daemon runs there with iproute2 in Depends, and the helper itself
/// installs kernel routes by exec'ing bare `ip` from PATH. A failure here
/// (device not created yet, no CAP_NET_ADMIN) is retried next tick, never
/// fatal to the child.
#[cfg(target_os = "linux")]
async fn assign_identity_address(tun: &str, address: &str) -> Result<(), String> {
    // Poll briefly for the device: a just-spawned child creates it
    // asynchronously, and assigning before it exists is the race that left
    // S22 link-local-only. The per-tick re-assert is the outer retry.
    let mut last = String::new();
    for attempt in 0..20 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let output = tokio::time::timeout(
            Duration::from_secs(5),
            tokio::process::Command::new("ip")
                .args(["-6", "addr", "replace", address, "dev", tun])
                .output(),
        )
        .await
        .map_err(|_| format!("assign {address} to {tun}: ip timed out"))?
        .map_err(|error| format!("assign {address} to {tun}: run ip: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        last = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if !last.contains("Cannot find device") {
            break;
        }
    }
    Err(format!("assign {address} to {tun}: {last}"))
}

#[cfg(not(target_os = "linux"))]
async fn assign_identity_address(_tun: &str, _address: &str) -> Result<(), String> {
    // No `ip` contract off Linux; external mode's wrapper owns assignment
    // there. Reported, not silently skipped.
    Err("identity address assignment is Linux-only in daemon-spawned mode".into())
}

/// The metrics to clamp with, given the configured device MTU. The fleet
/// pair (1000/800) is the ceiling: a device configured smaller than that
/// must not be handed a route MTU above its own MTU or an MSS whose
/// segments would not fit the device, and a device configured larger does
/// not raise the clamp, because the bound is the QUIC datagram, not the
/// device.
fn clamp_values(tun_mtu: u16) -> (u16, u16) {
    let route_mtu = ROUTE_MTU.min(tun_mtu);
    // 60 bytes is the IPv6 + TCP header; the IPv4 header is smaller, so
    // this bound is safe for both families.
    let route_advmss = ROUTE_ADVMSS.min(route_mtu.saturating_sub(60));
    (route_mtu, route_advmss)
}

/// Which of the child's kernel routes to clamp, and what was refused.
///
/// Every kernel route is clamped except a prefix known to route to this
/// node's own endpoint: no packet to ourselves traverses a QUIC datagram,
/// and local delivery semantics are not ours to metric. A kernel route
/// with no matching learned route is clamped anyway — it points into the
/// tun, so whatever uses it needs the clamp, and failing safe beats
/// trusting a status document to be internally consistent. If the same
/// prefix is claimed by both self and a peer, the peer wins.
///
/// Prefixes come from the child's status file, so they are validated and
/// normalized here and never reach `ip` unexamined: a malformed entry, or
/// a default route no tunnel may claim, is an error in the report, not an
/// argv entry. Both families are clamped; IPv4 has the same datagram
/// bound and only a fragmentation-needed notice the peer may ignore.
fn clamp_prefixes(
    kernel_routes: &[String],
    routes: &[StatusRoute],
    endpoint_id: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let normalized = |want_self: bool| -> BTreeSet<String> {
        routes
            .iter()
            .filter(|route| (Some(route.peer.as_str()) == endpoint_id) == want_self)
            .filter_map(|route| normalize_prefix(&route.prefix).ok())
            .collect()
    };
    let self_only: BTreeSet<String> = normalized(true)
        .difference(&normalized(false))
        .cloned()
        .collect();
    let mut prefixes = BTreeSet::new();
    let mut errors = Vec::new();
    for value in kernel_routes {
        match normalize_prefix(value) {
            Ok(prefix) if self_only.contains(&prefix) => {}
            Ok(prefix) => {
                prefixes.insert(prefix);
            }
            Err(error) => errors.push(format!("kernel route not clamped: {error}")),
        }
    }
    (prefixes.into_iter().collect(), errors)
}

/// `ip route show` output names this device as the route's device. Token
/// match, not substring: `mycelium0` must not match `mycelium01`.
fn route_show_names_dev(output: &str, tun: &str) -> bool {
    let tokens: Vec<&str> = output.split_whitespace().collect();
    tokens
        .windows(2)
        .any(|pair| pair[0] == "dev" && pair[1] == tun)
}

/// Arguments for the clamp itself. `change`, not `replace`: the route is
/// the child's to create and delete, and `replace` would resurrect a
/// route the child had just withdrawn if this tick read a status document
/// written before the withdrawal — a stale route the child's diff-only
/// reconcile would then never remove. `change` on an existing route is
/// idempotent and on an absent route is an honest error, retried next
/// tick once the child has actually installed it.
fn clamp_command(prefix: &str, tun: &str, route_mtu: u16, route_advmss: u16) -> Vec<String> {
    let family = if prefix.contains(':') { "-6" } else { "-4" };
    vec![
        family.into(),
        "route".into(),
        "change".into(),
        prefix.into(),
        "dev".into(),
        tun.into(),
        "mtu".into(),
        route_mtu.to_string(),
        "advmss".into(),
        route_advmss.to_string(),
    ]
}

/// Clamp one kernel route. Linux-only, like identity assignment: the
/// packaged daemon runs there with iproute2, and the helper installs
/// routes by exec'ing bare `ip` from PATH. The route is first shown to
/// exist on this device — a prefix the operator has since pointed
/// elsewhere is theirs, not ours to re-metric — then changed in place.
#[cfg(target_os = "linux")]
async fn clamp_route(
    tun: &str,
    prefix: &str,
    route_mtu: u16,
    route_advmss: u16,
) -> Result<(), String> {
    let family = if prefix.contains(':') { "-6" } else { "-4" };
    let shown = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("ip")
            .args([family, "route", "show", "exact", prefix])
            .output(),
    )
    .await
    .map_err(|_| format!("clamp {prefix} dev {tun}: ip route show timed out"))?
    .map_err(|error| format!("clamp {prefix} dev {tun}: run ip: {error}"))?;
    if !shown.status.success() {
        return Err(format!(
            "clamp {prefix} dev {tun}: ip route show: {}",
            String::from_utf8_lossy(&shown.stderr).trim()
        ));
    }
    if !route_show_names_dev(&String::from_utf8_lossy(&shown.stdout), tun) {
        return Err(format!(
            "clamp {prefix} dev {tun}: route is not installed on {tun}; not creating or moving it"
        ));
    }
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new("ip")
            .args(clamp_command(prefix, tun, route_mtu, route_advmss))
            .output(),
    )
    .await
    .map_err(|_| format!("clamp {prefix} dev {tun}: ip timed out"))?
    .map_err(|error| format!("clamp {prefix} dev {tun}: run ip: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "clamp {prefix} dev {tun}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

#[cfg(not(target_os = "linux"))]
async fn clamp_route(
    tun: &str,
    prefix: &str,
    _route_mtu: u16,
    _route_advmss: u16,
) -> Result<(), String> {
    // No `ip` contract off Linux; external mode's wrapper owns routes
    // there. Reported, not silently skipped.
    Err(format!(
        "clamp {prefix} dev {tun}: route clamp is Linux-only in daemon-spawned mode"
    ))
}

fn load_config(path: &Path) -> Result<Option<Config>, String> {
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Config>(&bytes)
            .map_err(|error| format!("{}: {error}", path.display()))?
            .validate()
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

/// A fixed key is the whole point: without it every restart is a new identity
/// and every peer's route goes stale.
fn ensure_key(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let key = text.trim().to_owned();
            if !is_hex_64(&key) {
                return Err(format!("{}: a key is 64 hex characters", path.display()));
            }
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut bytes = [0u8; 32];
            OsRng.fill_bytes(&mut bytes);
            let key = hex(&bytes);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("create {}: {error}", parent.display()))?;
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        file.set_permissions(std::fs::Permissions::from_mode(0o600))
                            .map_err(|error| format!("chmod {}: {error}", path.display()))?;
                    }
                    writeln!(file, "{key}")
                        .map_err(|error| format!("write {}: {error}", path.display()))?;
                    Ok(key)
                }
                // Another writer won the race; its key is just as good.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => ensure_key(path),
                Err(error) => Err(format!("create {}: {error}", path.display())),
            }
        }
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

fn is_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A configured path wins; otherwise the sibling of this daemon, because a fleet
/// installs the pair together; otherwise PATH.
fn resolve_binary(configured: Option<&PathBuf>, name: &str) -> PathBuf {
    if let Some(path) = configured {
        return expand_home(path);
    }
    if let Ok(executable) = std::env::current_exe() {
        if let Some(directory) = executable.parent() {
            let sibling = directory.join(name);
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from(name)
}

fn expand_home(path: &Path) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix("~/")) {
        Some(suffix) => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join(suffix),
        None => path.to_path_buf(),
    }
}

async fn print_id(binary: &Path, tun: &str, key: &str) -> Result<String, String> {
    let output = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::process::Command::new(binary)
            .arg("--tun")
            .arg(tun)
            .arg("--secret")
            .arg(key)
            .arg("--print-id")
            .output(),
    )
    .await
    .map_err(|_| format!("{} --print-id timed out", binary.display()))?
    .map_err(|error| format!("run {}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} --print-id exited {}: {}",
            binary.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !is_hex_64(&id) {
        return Err(format!(
            "{} --print-id printed no endpoint id",
            binary.display()
        ));
    }
    Ok(id)
}

fn spawn(
    paths: &Paths,
    config: &Config,
    binary: &Path,
    mycelium_binary: &Path,
    key: &str,
    endpoint_id: &str,
    status_file: &Path,
) -> Result<tokio::process::Child, String> {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .map_err(|error| format!("open {}: {error}", paths.log.display()))?;
    let errors = log
        .try_clone()
        .map_err(|error| format!("clone {}: {error}", paths.log.display()))?;
    let mut command = tokio::process::Command::new(binary);
    command
        .arg("--tun")
        .arg(config.tun.as_deref().unwrap_or_default())
        .arg("--mtu")
        .arg(config.mtu.to_string())
        .arg("--refresh-secs")
        .arg(config.refresh_secs.to_string())
        .arg("--secret")
        .arg(key)
        .arg("--status-file")
        .arg(status_file)
        .arg("--mycelium")
        .arg(mycelium_binary)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(errors));
    if let Some(listen) = &config.listen {
        command.arg("--listen").arg(listen);
    }
    command
        .spawn()
        .map_err(|error| format!("start {} for {endpoint_id}: {error}", binary.display()))
}

async fn stop_child(state: &mut State) {
    if let Some(mut child) = state.child.take() {
        // Ask, then make sure. A tunnel that ignores SIGTERM still holds the
        // tun device, and the next spawn would fail on a busy interface.
        let _ = child.start_kill();
        match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
            Ok(_) => {}
            Err(_) => {
                eprintln!("myceliumd: iroh-tun did not exit within 5s");
            }
        }
    }
    state.pid = None;
    state.started_at = None;
}

fn read_status(path: &Path) -> Result<Option<Status>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Status>(&bytes)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

fn last_log_line(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let tail = &bytes[bytes.len().saturating_sub(4096)..];
    String::from_utf8_lossy(tail)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_owned())
}

/// The published claim: identity, what this node answers for, and how much of
/// the fleet it can currently reach. Address hints are optional and only ever a
/// specific socket address, never a wildcard.
fn observation(
    node: &str,
    endpoint_id: &str,
    config: &Config,
    routes: &[StatusRoute],
    refresh_failures: u32,
    now: u64,
) -> Result<Observation, String> {
    let service_id = format!("service/{}/iroh-tun", node.to_lowercase());
    let mut attributes = BTreeMap::from([
        ("node_id".to_owned(), node.to_owned()),
        ("endpoint_id".to_owned(), endpoint_id.to_owned()),
        ("tun".to_owned(), config.tun.clone().unwrap_or_default()),
        ("mtu".to_owned(), config.mtu.to_string()),
        ("routes".to_owned(), routes.len().to_string()),
        ("refresh_failures".to_owned(), refresh_failures.to_string()),
    ]);
    if !config.overlay.is_empty() {
        attributes.insert("overlay".to_owned(), config.overlay.join(","));
    }
    if let Some(listen) = &config.listen {
        if let Ok(address) = listen.parse::<std::net::SocketAddr>() {
            if !address.ip().is_unspecified() && address.port() != 0 {
                attributes.insert("addresses".to_owned(), address.to_string());
            }
        }
    }
    crate::local_services::lease(
        node,
        &service_id,
        Service {
            kind: KIND.to_owned(),
            // The tunnel is addressed by endpoint id, not by a DNS name.
            names: Vec::new(),
            endpoints: BTreeSet::from([format!("iroh://{endpoint_id}")]),
            protocols: BTreeSet::from(["quic".to_owned()]),
            formats: BTreeSet::new(),
            attributes,
        },
        now,
        now.saturating_add(LEASE_SECONDS),
    )
}

/// How often the supervisor wakes. Kept here so `serve` does not invent a second
/// cadence that could disagree with the lease.
pub fn tick_interval() -> Duration {
    SUPERVISE_TICK
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(prefix: &str, peer: &str) -> StatusRoute {
        StatusRoute {
            prefix: prefix.into(),
            peer: peer.into(),
        }
    }

    #[test]
    fn a_route_to_this_nodes_endpoint_is_not_a_peer() {
        // The child learned the prefix it answers for from the catalog. Before
        // this split the daemon counted it as a peer route, so a one-member
        // overlay reported healthy.
        let routes = vec![
            route("fd7a:115c:a1f0:0:5aab:28ee:ebe3:a67f/128", "own"),
            route("fd7a:115c:a1f0:0:22a9:e2b0:4d9f:5e36/128", "peer"),
        ];
        assert_eq!(route_counts(&routes, Some("own")), (1, 1));
        assert_eq!(route_counts(&routes, Some("peer")), (1, 1));
    }

    #[test]
    fn no_endpoint_yet_means_no_route_can_be_classified_as_self() {
        let routes = vec![route("10.9.0.0/24", "peer")];
        assert_eq!(route_counts(&routes, None), (1, 0));
        assert_eq!(route_counts(&[], Some("own")), (0, 0));
    }

    fn config(value: serde_json::Value) -> Result<Config, String> {
        serde_json::from_value::<Config>(value)
            .map_err(|error| error.to_string())?
            .validate()
    }

    /// A stand-in for the real binary: it answers `--print-id`, and on a normal
    /// run writes the status document the daemon reads, then idles. This is the
    /// whole contract between the two processes, so testing it is testing the
    /// feature, minus the tun device.
    fn fake_tunnel(dir: &Path, id: &str) -> PathBuf {
        let path = dir.join("fake-iroh-tun");
        // Raw text plus a token replace: the script is full of braces, and
        // escaping them for `format!` would make the fixture unreadable.
        let script = r#"#!/bin/sh
for a in "$@"; do
  if [ "$a" = "--print-id" ]; then echo __ID__; exit 0; fi
done
prev=""
for a in "$@"; do
  if [ "$prev" = "--status-file" ]; then
    printf '%s' '{"schema_version":1,"endpoint_id":"__ID__","tun":"utun-test","mtu":1280,"observed_at":' > "$a"
    date +%s | tr -d '\n' >> "$a"
    printf '%s' ',"routes":[{"prefix":"10.9.0.0/24","peer":"__ID__"}],"refresh_failures":0}' >> "$a"
  fi
  prev="$a"
done
sleep 30
"#;
        std::fs::write(&path, script.replace("__ID__", id)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mycelium-iroh-tun-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const ID: &str = "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e";

    #[tokio::test]
    async fn the_daemon_starts_the_tunnel_and_publishes_what_it_reports() {
        let dir = temp_dir("publish");
        let paths = Paths::under(&dir);
        let binary = fake_tunnel(&dir, ID);
        std::fs::write(
            &paths.config,
            serde_json::json!({
                "tun": "utun-test",
                "overlay": ["10.42.0.7/24"],
                "refresh_secs": 1,
                "binary": binary,
                "mycelium_binary": "/bin/true"
            })
            .to_string(),
        )
        .unwrap();
        let supervisor = Supervisor::at(paths.clone());
        // First tick starts the child; it needs a moment to write its status.
        assert!(supervisor.tick("neo", now()).await.is_none());
        let mut observation = None;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Some(found) = supervisor.tick("neo", now()).await {
                observation = Some(found);
                break;
            }
        }
        let Observation::ServiceAdvertisement { advertisement, .. } =
            observation.expect("a running, reporting tunnel is published")
        else {
            panic!("a daemon lease is an advertisement")
        };
        let projected = crate::local_services::project(&advertisement)
            .unwrap()
            .unwrap();
        assert_eq!(projected.value.kind, KIND);
        assert_eq!(projected.value.attributes["overlay"], "10.42.0.0/24");
        assert_eq!(projected.value.attributes["endpoint_id"], ID);
        assert_eq!(projected.value.attributes["routes"], "1");
        assert!(projected.value.endpoints.contains(&format!("iroh://{ID}")));
        assert!(projected.is_fresh_at(now()));
        supervisor.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_external_tunnel_publishes_from_its_status_without_a_child() {
        let dir = temp_dir("external");
        let paths = Paths::under(&dir);
        let status_path = dir.join("root-status.json");
        let binary = fake_tunnel(&dir, ID);
        std::fs::write(
            &paths.config,
            serde_json::json!({
                "tun": "utun-test",
                "overlay": ["10.42.0.7/24"],
                "refresh_secs": 1,
                "external": true,
                "status": status_path.to_string_lossy(),
                "binary": binary,
                "mycelium_binary": "/bin/true"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &status_path,
            serde_json::json!({
                "schema_version": 1,
                "endpoint_id": ID,
                "tun": "utun-test",
                "mtu": 1280,
                "observed_at": now(),
                "routes": [{"prefix": "10.9.0.0/24", "peer": ID}],
                "refresh_failures": 0
            })
            .to_string(),
        )
        .unwrap();
        let supervisor = Supervisor::at(paths);
        let observation = supervisor
            .tick("neo", now())
            .await
            .expect("a fresh external status is enough evidence to publish");
        let Observation::ServiceAdvertisement { advertisement, .. } = observation else {
            panic!("a daemon lease is an advertisement")
        };
        let projected = crate::local_services::project(&advertisement)
            .unwrap()
            .unwrap();
        assert_eq!(projected.value.attributes["overlay"], "10.42.0.0/24");
        assert_eq!(projected.value.attributes["routes"], "1");

        let report = supervisor.report("neo", now()).await;
        assert_eq!(report["external"], serde_json::json!(true));
        assert_eq!(report["running"], serde_json::json!(true));
        assert!(report["publishing"].as_bool().unwrap());
        assert!(report["pid"].is_null(), "no child belongs to this daemon");
        assert!(
            report["route_mtu"].is_null() && report["clamped_routes"] == serde_json::json!([]),
            "external mode's wrapper owns the clamp; the daemon claims none"
        );
        supervisor.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_tunnel_that_dies_is_reported_and_not_published() {
        let dir = temp_dir("dead");
        let paths = Paths::under(&dir);
        let binary = dir.join("fake-iroh-tun");
        let script = r#"#!/bin/sh
for a in "$@"; do
  if [ "$a" = "--print-id" ]; then echo __ID__; exit 0; fi
done
echo "fake-iroh-tun: open tun device utun-test: Device or resource busy" >&2
exit 1
"#;
        std::fs::write(&binary, script.replace("__ID__", ID)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            &paths.config,
            serde_json::json!({
                "tun": "utun-test",
                "binary": binary,
                "mycelium_binary": "/bin/true"
            })
            .to_string(),
        )
        .unwrap();
        let supervisor = Supervisor::at(paths);
        assert!(supervisor.tick("neo", now()).await.is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        // A dead child never produces an observation, and the failure is named
        // rather than swallowed.
        assert!(supervisor.tick("neo", now()).await.is_none());
        let report = supervisor.report("neo", now()).await;
        assert_eq!(report["running"], serde_json::json!(false));
        assert!(!report["publishing"].as_bool().unwrap());
        let error = report["last_error"].as_str().unwrap_or_default();
        assert!(error.contains("exited"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_address_is_the_derived_overlay_128() {
        // Low 64 bits of the node id under fd7a:115c:a1f0::/48, matching
        // `mycelium iroh-tun address`.
        assert_eq!(
            identity_address("4c9523b500000000000000001329c9dc4d4fefdd").as_deref(),
            Some("fd7a:115c:a1f0:0:1329:c9dc:4d4f:efdd/128")
        );
        assert_eq!(identity_address("neo"), None);
    }

    #[tokio::test]
    async fn disabled_config_stops_the_child_and_reports_disabled() {
        let dir = temp_dir("disabled");
        let paths = Paths::under(&dir);
        let binary = fake_tunnel(&dir, ID);
        let write_config = |enabled: bool| {
            std::fs::write(
                &paths.config,
                serde_json::json!({
                    "enabled": enabled,
                    "tun": "utun-test",
                    "overlay": ["10.42.0.7/24"],
                    "refresh_secs": 1,
                    "binary": binary,
                    "mycelium_binary": "/bin/true"
                })
                .to_string(),
            )
            .unwrap();
        };
        write_config(true);
        let supervisor = Supervisor::at(paths.clone());
        assert!(supervisor.tick("neo", now()).await.is_none());
        let mut running = false;
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = supervisor.tick("neo", now()).await;
            if supervisor.report("neo", now()).await["running"] == serde_json::json!(true) {
                running = true;
                break;
            }
        }
        assert!(running, "child runs while enabled");

        write_config(false);
        assert!(
            supervisor.tick("neo", now()).await.is_none(),
            "disabled publishes nothing"
        );
        let report = supervisor.report("neo", now()).await;
        assert_eq!(report["enabled"], serde_json::json!(false));
        assert_eq!(report["running"], serde_json::json!(false));
        assert_eq!(report["publishing"], serde_json::json!(false));
        assert!(report["pid"].is_null(), "child was stopped");
        assert_eq!(report["peer_routes"], serde_json::json!(0));
        assert!(
            report["route_mtu"].is_null()
                && report["route_advmss"].is_null()
                && report["clamped_routes"] == serde_json::json!([])
                && report["clamp_error"].is_null(),
            "disable clears every clamp claim"
        );
        supervisor.stop().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_enabled_means_enabled() {
        let parsed = config(serde_json::json!({"tun": "utun220"})).unwrap();
        assert!(parsed.enabled);
        assert_eq!(parsed.mtu, 1280);
        assert_eq!(parsed.refresh_secs, 15);
        assert!(!parsed.external, "the daemon owns the child by default");
    }

    #[test]
    fn an_external_tunnel_is_explicit() {
        let parsed = config(serde_json::json!({
            "tun": "utun220",
            "external": true
        }))
        .unwrap();
        assert!(parsed.external);
    }

    #[test]
    fn disabled_needs_nothing_else() {
        let parsed = config(serde_json::json!({"enabled": false})).unwrap();
        assert!(!parsed.enabled);
        assert!(parsed.tun.is_none());
    }

    #[test]
    fn overlay_prefixes_are_masked_deduplicated_and_sorted() {
        let parsed = config(serde_json::json!({
            "tun": "utun220",
            "overlay": ["10.42.0.7/24", "192.168.10.0/24", "10.42.0.0/24"]
        }))
        .unwrap();
        assert_eq!(parsed.overlay, vec!["10.42.0.0/24", "192.168.10.0/24"]);
    }

    #[test]
    fn bad_configs_name_the_problem() {
        let error =
            config(serde_json::json!({"tun": "utun220", "overlay": ["0.0.0.0/0"]})).unwrap_err();
        assert!(error.contains("default route"), "{error}");
        let error = config(serde_json::json!({"tun": "utun220", "overlay": ["nope"]})).unwrap_err();
        assert!(error.contains("CIDR"), "{error}");
        assert!(config(serde_json::json!({})).is_err(), "tun is required");
        assert!(config(serde_json::json!({"tun": "utun220", "mtu": 99})).is_err());
        assert!(config(serde_json::json!({"tun": "utun220", "status": "relative"})).is_err());
        assert!(config(serde_json::json!({"tun": "utun220", "extra": 1})).is_err());
    }

    #[test]
    fn the_published_lease_survives_projection_as_the_kind_peers_look_for() {
        let parsed = config(serde_json::json!({
            "tun": "utun220",
            "overlay": ["10.42.0.0/24"],
            "listen": "192.0.2.10:4400"
        }))
        .unwrap();
        let id = "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e";
        let Observation::ServiceAdvertisement { advertisement, .. } =
            observation("neo", id, &parsed, &[], 0, 1_000).unwrap()
        else {
            panic!("a daemon lease is an advertisement")
        };
        let projected = crate::local_services::project(&advertisement)
            .unwrap()
            .unwrap();
        assert_eq!(projected.value.kind, KIND);
        assert_eq!(projected.expires_at, 1_000 + LEASE_SECONDS);
        assert!(projected.value.endpoints.contains(&format!("iroh://{id}")));
        assert_eq!(projected.value.attributes["overlay"], "10.42.0.0/24");
        assert_eq!(projected.value.attributes["addresses"], "192.0.2.10:4400");
        assert_eq!(projected.value.attributes["node_id"], "neo");
        assert_eq!(projected.provenance.observer, "neo");
    }

    #[test]
    fn a_wildcard_listen_address_is_not_published_as_a_hint() {
        let parsed = config(serde_json::json!({
            "tun": "utun220",
            "listen": "0.0.0.0:4400"
        }))
        .unwrap();
        let Observation::ServiceAdvertisement { advertisement, .. } = observation(
            "neo",
            "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e",
            &parsed,
            &[],
            0,
            1_000,
        )
        .unwrap() else {
            panic!()
        };
        let projected = crate::local_services::project(&advertisement)
            .unwrap()
            .unwrap();
        assert!(!projected.value.attributes.contains_key("addresses"));
    }

    #[test]
    fn the_clamp_command_names_family_prefix_device_and_metrics() {
        assert_eq!(
            clamp_command("fd7a:115c:a1f0::7/128", "mycelium0", 1000, 800),
            vec![
                "-6",
                "route",
                "change",
                "fd7a:115c:a1f0::7/128",
                "dev",
                "mycelium0",
                "mtu",
                "1000",
                "advmss",
                "800"
            ]
        );
        assert_eq!(
            clamp_command("10.42.0.0/24", "mycelium0", 1000, 800)[0],
            "-4",
            "IPv4 routes ride the same datagrams and are clamped too"
        );
    }

    #[test]
    fn clamp_values_are_the_fleet_pair_capped_by_the_device() {
        assert_eq!(clamp_values(1280), (1000, 800));
        assert_eq!(
            clamp_values(9000),
            (1000, 800),
            "a larger device does not raise the datagram bound"
        );
        assert_eq!(
            clamp_values(900),
            (900, 800),
            "a smaller device caps the route MTU; 800 + 60 still fits"
        );
        assert_eq!(
            clamp_values(576),
            (576, 516),
            "the MSS must leave room for the IPv6/TCP header"
        );
    }

    #[test]
    fn clamp_prefixes_skip_self_and_refuse_what_ip_must_not_see() {
        let routes = vec![
            route("fd7a:115c:a1f0::1/128", "own"),
            route("fd7a:115c:a1f0::2/128", "peer"),
            route("10.42.0.7/24", "peer"),
        ];
        let kernel = vec![
            "fd7a:115c:a1f0::1/128".to_owned(),
            "fd7a:115c:a1f0::2/128".to_owned(),
            "fd7a:115c:a1f0::2/128".to_owned(),
            "10.42.0.7/24".to_owned(),
            "fd7a:115c:a1f0::9/128".to_owned(),
            "not-a-prefix".to_owned(),
            "0.0.0.0/0".to_owned(),
            "fd7a:115c:a1f0::3/129".to_owned(),
        ];
        let (prefixes, errors) = clamp_prefixes(&kernel, &routes, Some("own"));
        assert_eq!(
            prefixes,
            vec![
                "10.42.0.0/24",
                "fd7a:115c:a1f0::2/128",
                "fd7a:115c:a1f0::9/128"
            ],
            "peer and unmatched kernel routes clamp, normalized and deduped; self does not"
        );
        assert_eq!(errors.len(), 3, "{errors:?}");
        assert!(errors.iter().all(|error| error.contains("not clamped")));
    }

    #[test]
    fn a_prefix_claimed_by_self_and_a_peer_is_clamped() {
        let routes = vec![
            route("fd7a:115c:a1f0::1/128", "own"),
            route("fd7a:115c:a1f0::1/128", "peer"),
        ];
        let kernel = vec!["fd7a:115c:a1f0::1/128".to_owned()];
        let (prefixes, errors) = clamp_prefixes(&kernel, &routes, Some("own"));
        assert_eq!(prefixes, kernel);
        assert!(errors.is_empty());
    }

    #[test]
    fn route_show_must_name_this_exact_device() {
        assert!(route_show_names_dev(
            "fd7a:115c:a1f0::2 dev mycelium0 proto static metric 1024 pref medium",
            "mycelium0"
        ));
        assert!(
            !route_show_names_dev("fd7a:115c:a1f0::2 dev mycelium01 proto static", "mycelium0"),
            "a prefix of another device name is not this device"
        );
        assert!(!route_show_names_dev("", "mycelium0"));
    }

    #[tokio::test]
    async fn the_report_claims_no_clamp_until_a_pass_has_run() {
        let dir = temp_dir("clamp-report");
        let supervisor = Supervisor::at(Paths::under(&dir));
        let report = supervisor.report("neo", now()).await;
        assert!(report["route_mtu"].is_null());
        assert!(report["route_advmss"].is_null());
        assert_eq!(report["clamped_routes"], serde_json::json!([]));
        assert!(report["clamp_error"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Read-only health checks with an explicit repair path.
//!
//! Doctor deliberately reports local facts rather than starting the daemon or
//! changing the host. `--fix` is the only mutating mode and delegates to the
//! frontdoor lifecycle module.
use myceliumd::{client::Client, protocol::Request};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::ToSocketAddrs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const FLEET_DEVICES: &[&str] = &["agora-one", "pris", "batty", "studio", "neo"];
const PEER_FRESH_SECS: u64 = 300;

pub async fn run(args: &[String]) -> Result<Vec<String>, String> {
    let mut home = myceliumd::home_dir();
    let mut json_output = false;
    let mut fix = false;
    let mut trust = false;
    let mut fleet = false;
    let mut profile_flag: Option<String> = None;
    let mut receipts_dir: Option<PathBuf> = None;
    let mut devices: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--json" => json_output = true,
            "--fix" => fix = true,
            "--trust-cert" => trust = true,
            "--fleet" => fleet = true,
            "--profile" => {
                index += 1;
                profile_flag = Some(
                    args.get(index)
                        .ok_or("--profile requires a runtime profile name")?
                        .clone(),
                );
            }
            "--path" => {
                index += 1;
                home = expand_home(
                    args.get(index)
                        .ok_or("--path requires a Mycelium home directory")?,
                );
            }
            "--receipts" => {
                index += 1;
                receipts_dir = Some(expand_home(
                    args.get(index)
                        .ok_or("--receipts requires a pipeline receipt directory")?,
                ));
            }
            "--device" => {
                index += 1;
                devices.push(
                    args.get(index)
                        .ok_or("--device requires a device name")?
                        .clone(),
                );
            }
            other => return Err(format!("unknown doctor argument `{other}`")),
        }
        index += 1;
    }
    if trust && !fix {
        return Err("--trust-cert requires --fix".into());
    }
    if fleet && (fix || trust) {
        return Err("--fleet is read-only; --fix and --trust-cert remain local".into());
    }
    if fleet {
        return run_fleet(
            &home,
            json_output,
            profile_flag.as_deref(),
            receipts_dir,
            &devices,
        )
        .await;
    }
    let (profile, profile_source) = local_profile(profile_flag.as_deref());
    let frontdoor_expected = frontdoor_expected(profile.as_deref());

    let mut checks = Vec::new();
    let mut fix_lines = Vec::new();
    let mut catalog: Option<Value> = None;
    if fix {
        match crate::frontdoor::install_default(&home, trust).await {
            Ok(lines) => fix_lines.extend(lines),
            Err(error) => add(&mut checks, "frontdoor fix", "fail", error),
        }
    }
    let mut client = match Client::try_connect().await {
        Ok(mut client) => match daemon_call(&mut client, &Request::Hello).await {
            Ok(hello) => {
                add(
                    &mut checks,
                    "daemon",
                    "ok",
                    format!(
                        "v{} pid {} socket {}",
                        hello["version"].as_str().unwrap_or("?"),
                        hello["pid"],
                        hello["socket"].as_str().unwrap_or("?")
                    ),
                );
                Some(client)
            }
            Err(error) => {
                add(
                    &mut checks,
                    "daemon",
                    "fail",
                    format!("hello failed: {error}"),
                );
                None
            }
        },
        Err(error) => {
            add(
                &mut checks,
                "daemon",
                "fail",
                format!("not running: {error}"),
            );
            None
        }
    };

    if let Some(client) = client.as_mut() {
        match daemon_call(client, &Request::Services).await {
            Ok(services) => {
                let (fresh, total) = service_count(&services);
                let status = if fresh == 0 { "warn" } else { "ok" };
                add(
                    &mut checks,
                    "services",
                    status,
                    format!("{fresh} fresh endpoint observation(s), {total} total"),
                );
                catalog = Some(services);
            }
            Err(error) => add(
                &mut checks,
                "services",
                "warn",
                format!("catalog unavailable: {error}"),
            ),
        }
    }

    if let Some(client) = client.as_mut() {
        match daemon_call(client, &Request::IrohTunStatus).await {
            Ok(mut status) => {
                if fix {
                    match restart_tunnel(client, &status).await {
                        Ok(Some((line, refreshed))) => {
                            fix_lines.push(line);
                            status = refreshed;
                        }
                        Ok(None) => {}
                        Err(error) => add(&mut checks, "iroh-tun fix", "fail", error),
                    }
                }
                iroh_tun_checks(&mut checks, &status, catalog.as_ref());
            }
            Err(error) => add(
                &mut checks,
                "iroh-tun",
                "warn",
                format!("status unavailable: {error}"),
            ),
        }
    }

    if let Some(client) = client.as_mut() {
        update_check(&mut checks, client).await;
    }

    for host in ["ai.myc", "mcp.myc"] {
        if !frontdoor_expected {
            add(
                &mut checks,
                host,
                "ok",
                format!(
                    "not expected for profile {}: frontdoor deliberately omitted",
                    profile.as_deref().unwrap_or("?")
                ),
            );
            continue;
        }
        match (host, 443u16).to_socket_addrs() {
            Ok(addresses) => {
                let addresses = addresses.collect::<Vec<_>>();
                if addresses.iter().any(|address| address.ip().is_loopback()) {
                    add(
                        &mut checks,
                        host,
                        "ok",
                        format!(
                            "resolves to {}",
                            addresses
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    );
                } else {
                    add(
                        &mut checks,
                        host,
                        "fail",
                        format!("does not resolve to loopback: {addresses:?}"),
                    );
                }
            }
            Err(error) => add(
                &mut checks,
                host,
                "fail",
                format!("DNS lookup failed: {error}"),
            ),
        }
    }

    let snapshot = crate::frontdoor::snapshot(&home).await;
    if frontdoor_expected {
        frontdoor_checks(&mut checks, &snapshot, &home);
    } else {
        add(
            &mut checks,
            "frontdoor profile",
            "ok",
            format!(
                "frontdoor deliberately omitted by profile {}; readiness checks not applied",
                profile.as_deref().unwrap_or("?")
            ),
        );
    }
    signature_checks(&mut checks);

    let failed = checks
        .iter()
        .filter(|check| check["status"] == "fail")
        .count();
    let warnings = checks
        .iter()
        .filter(|check| check["status"] == "warn")
        .count();
    let ok = failed == 0;
    let report = if json_output {
        vec![json!({
            "schema": "mycelium.doctor.v1",
            "ok": ok,
            "profile": profile,
            "profile_source": profile_source,
            "frontdoor_expected": frontdoor_expected,
            "checks": checks,
            "frontdoor": snapshot,
            "fix": fix_lines,
        })
        .to_string()]
    } else {
        let mut lines = fix_lines;
        for check in &checks {
            lines.push(format!(
                "  {:<4} {}: {}",
                check["status"].as_str().unwrap_or("?"),
                check["name"].as_str().unwrap_or("?"),
                check["detail"].as_str().unwrap_or("")
            ));
        }
        lines.push(format!(
            "doctor: {} ok, {} warning(s), {} failed",
            checks.len().saturating_sub(warnings + failed),
            warnings,
            failed
        ));
        if !ok {
            lines.push("remediation: mycelium frontdoor install --write --trust-cert".into());
        }
        lines
    };
    // `main` prints `Ok` lines and exits zero. Doctor owns its exit status so
    // scripts can gate on it, which is why the report is printed here.
    for line in &report {
        println!("{line}");
    }
    let _ = std::io::stdout().flush();
    if !ok {
        std::process::exit(1);
    }
    Ok(Vec::new())
}

fn frontdoor_checks(checks: &mut Vec<Value>, snapshot: &Value, home: &Path) {
    if crate::frontdoor::supported_platform().is_err() {
        add(
            checks,
            "local frontdoor",
            "warn",
            "frontdoor lifecycle supports macOS and Linux only".into(),
        );
        return;
    }
    let installed = snapshot["installed"].as_bool().unwrap_or(false);
    add(
        checks,
        "frontdoor install",
        if installed { "ok" } else { "fail" },
        if installed {
            format!("agents and configuration present under {}", home.display())
        } else {
            "run `mycelium frontdoor install --write --trust-cert`".into()
        },
    );
    for (name, key) in [
        ("frontdoor agent", "frontdoor_agent"),
        ("ingress https agent", "ingress_https_agent"),
        ("ingress http agent", "ingress_http_agent"),
    ] {
        let loaded = snapshot[key]["loaded"].as_bool().unwrap_or(false);
        add(
            checks,
            name,
            if loaded { "ok" } else { "fail" },
            snapshot[key]["state"]
                .as_str()
                .unwrap_or("not loaded")
                .to_owned(),
        );
    }
    for (name, key, address_key) in [
        ("frontdoor listener", "frontdoor_listening", "listen"),
        (
            "ingress https listener",
            "ingress_https_listening",
            "https_listen",
        ),
        (
            "ingress http listener",
            "ingress_http_listening",
            "http_listen",
        ),
    ] {
        let listening = snapshot[key].as_bool().unwrap_or(false);
        add(
            checks,
            name,
            if listening { "ok" } else { "fail" },
            format!(
                "{} {}",
                snapshot[address_key].as_str().unwrap_or("unknown"),
                if listening { "listening" } else { "down" }
            ),
        );
    }
    let cert_trusted = snapshot["certificate_trusted"].as_bool().unwrap_or(false);
    add(
        checks,
        "certificate trust",
        if cert_trusted { "ok" } else { "warn" },
        format!(
            "{} ({})",
            snapshot["certificate"].as_str().unwrap_or("missing"),
            if cert_trusted {
                "verified for route and catalog names"
            } else {
                "browser will warn; run `mycelium frontdoor install --write --trust-cert`"
            }
        ),
    );
    add(
        checks,
        "routes",
        if snapshot["routes_valid"].as_bool().unwrap_or(false) {
            "ok"
        } else {
            "fail"
        },
        snapshot["routes"].as_str().unwrap_or("missing").to_owned(),
    );
    if let Some(path) = snapshot["system_daemon"].as_str() {
        add(
            checks,
            "system daemon",
            "fail",
            format!(
                "{path} also claims 127.0.0.1:443 and must be removed before the user agent can own the socket"
            ),
        );
    }
    match snapshot["health"].as_object() {
        Some(health) => {
            let status = health.get("status").and_then(Value::as_u64).unwrap_or(0);
            add(
                checks,
                "frontdoor health",
                if status == 200 { "ok" } else { "fail" },
                format!(
                    "HTTP {status} {}",
                    health.get("body").map(Value::to_string).unwrap_or_default()
                ),
            );
            // A listener that serves without a grant is tolerable only while it
            // is loopback-only, because only this machine can reach it. It is
            // the difference between "reachable" and "safely reachable", so it
            // is reported rather than buried in the health body.
            let auth_required = health
                .get("body")
                .and_then(|body| match body {
                    Value::String(text) => serde_json::from_str::<Value>(text).ok(),
                    other => Some(other.clone()),
                })
                .and_then(|body| body.get("auth_required").and_then(Value::as_bool));
            if auth_required == Some(false) {
                add(
                    checks,
                    "frontdoor auth",
                    "warn",
                    "auth_required is false: anything that can reach the listener is served without a grant; this is only safe while the listener is loopback-only".into(),
                );
            }
        }
        None => add(
            checks,
            "frontdoor health",
            "fail",
            "no response on 127.0.0.1:8443".into(),
        ),
    }
    let tls_verified = snapshot["tls_verified"].as_bool().unwrap_or(false);
    add(
        checks,
        "tls verification",
        if tls_verified { "ok" } else { "fail" },
        if tls_verified {
            "certificate chain and route names verified against the local trust anchor".into()
        } else if let Some(error) = snapshot["tls_error"].as_str() {
            format!("TLS probe failed: {error}")
        } else {
            "frontdoor is not listening on 127.0.0.1:8443".into()
        },
    );
}

/// The two questions the design says doctor must answer without `ifconfig`:
/// is the kind published, and does the tunnel have a route?
///
/// `ifconfig` only proves a device exists. A device with no peers looks exactly
/// like a healthy one from the outside, which is how the overlay stayed
/// undiscoverable while appearing to run.
fn iroh_tun_checks(checks: &mut Vec<Value>, status: &Value, catalog: Option<&Value>) {
    if let Some(error) = status["config_error"].as_str() {
        add(checks, "iroh-tun config", "fail", error.to_owned());
        return;
    }
    if !status["enabled"].as_bool().unwrap_or(false) {
        add(
            checks,
            "iroh-tun",
            "warn",
            format!(
                "not configured ({}); enable with `mycelium iroh-tun config --tun IFACE --overlay CIDR --write`",
                status["config"].as_str().unwrap_or("iroh-tun.json")
            ),
        );
        return;
    }
    let node = status["node"].as_str().unwrap_or_default();
    let now = now_secs();
    let published = catalog
        .and_then(|catalog| catalog["observations"].as_array())
        .is_some_and(|observations| {
            observations.iter().any(|observation| {
                observation["value"]["kind"].as_str() == Some("iroh-tun")
                    && observation["value"]["attributes"]["node_id"].as_str() == Some(node)
                    && observation["expires_at"].as_u64().unwrap_or(0) > now
            })
        });
    let running = status["running"].as_bool().unwrap_or(false);
    let publishing = status["publishing"].as_bool().unwrap_or(false);
    // A route to this node's own endpoint is not a peer. Counting it as one made
    // a one-member overlay report "1 peer prefix learned".
    let self_routes = status["self_routes"].as_u64().unwrap_or(0) as usize;
    let routes = status["peer_routes"].as_u64().map_or_else(
        || status["routes"].as_array().map_or(0, Vec::len),
        |count| count as usize,
    );
    let kernel_routes = status["kernel_routes"].as_array().map_or(0, Vec::len);
    let prefixes = status["overlay"].as_array().map_or(0, Vec::len);
    let tun = status["tun"].as_str().unwrap_or("tun");
    add(
        checks,
        "iroh-tun publish",
        if published { "ok" } else { "fail" },
        if published {
            format!("{node} publishes kind iroh-tun for {prefixes} prefix(es)")
        } else if publishing {
            "the tunnel is up; the daemon publishes it on its next renewal".into()
        } else {
            "the catalog has no fresh iroh-tun observation for this node".into()
        },
    );
    let (status_word, detail) = if running && publishing {
        (
            if routes > 0 { "ok" } else { "warn" },
            format!(
                "{tun} up, {routes} peer prefix(es) learned, {kernel_routes} in the kernel, status {}s old",
                status["status_age_secs"]
            ),
        )
    } else if running {
        (
            "fail",
            format!(
                "{tun} is alive but not reporting: {} (log: {})",
                first_line(status, &["last_error", "last_exit"]),
                status["log"].as_str().unwrap_or("?")
            ),
        )
    } else {
        (
            "fail",
            format!(
                "not running: {} (log: {})",
                first_line(status, &["last_exit", "last_error"]),
                status["log"].as_str().unwrap_or("?")
            ),
        )
    };
    add(checks, "iroh-tun tunnel", status_word, detail);
    if let Some(error) = status["kernel_error"].as_str() {
        add(
            checks,
            "iroh-tun routes",
            "fail",
            format!("learned prefixes are not in the kernel route table: {error}"),
        );
    } else if routes > 0 && kernel_routes == 0 {
        add(
            checks,
            "iroh-tun routes",
            "warn",
            "peer prefixes are learned but none are installed; the tunnel cannot carry them yet"
                .into(),
        );
    } else if kernel_routes > 0 {
        add(
            checks,
            "iroh-tun routes",
            "ok",
            format!("{kernel_routes} peer prefix(es) installed"),
        );
    }
    if self_routes > 0 {
        add(
            checks,
            "iroh-tun self route",
            "warn",
            format!(
                "{self_routes} learned route(s) point at this node's own endpoint; they are not peers and do not extend the overlay"
            ),
        );
    }
    if routes == 0 && running && publishing {
        // Not a failure: the first node in a fleet has no peers to learn from
        // and has to run before a second node can exist.
        add(
            checks,
            "iroh-tun peers",
            "warn",
            "no peers yet; expected for the first node on an overlay".into(),
        );
    }
}

fn first_line(status: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| status[*key].as_str())
        .unwrap_or("no status document")
        .to_owned()
}

/// `--fix` repairs only what needs no invention: a tunnel that is configured and
/// not working gets bounced. It never writes configuration or picks an interface.
///
/// It waits for the result. A repair command that prints "fixed" next to a
/// failing check is worse than no repair at all, because it teaches the operator
/// to ignore both lines.
async fn restart_tunnel(
    client: &mut Client,
    status: &Value,
) -> Result<Option<(String, Value)>, String> {
    if !status["enabled"].as_bool().unwrap_or(false) {
        return Ok(None);
    }
    if status["running"].as_bool().unwrap_or(false)
        && status["publishing"].as_bool().unwrap_or(false)
    {
        return Ok(None);
    }
    daemon_call(client, &Request::IrohTunRestart { write: true })
        .await
        .map_err(|error| error.to_string())?;
    // The supervisor ticks on its own cadence; give it one full tick plus the
    // child's first status write before deciding the bounce worked.
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    let mut latest = daemon_call(client, &Request::IrohTunStatus)
        .await
        .map_err(|error| error.to_string())?;
    while std::time::Instant::now() < deadline {
        if latest["publishing"].as_bool().unwrap_or(false) {
            return Ok(Some((
                "iroh-tun: bounced the tunnel; it is publishing".into(),
                latest,
            )));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        latest = daemon_call(client, &Request::IrohTunStatus)
            .await
            .map_err(|error| error.to_string())?;
    }
    let reason = first_line(&latest, &["last_error", "last_exit"]);
    Ok(Some((
        format!("iroh-tun: bounced the tunnel, still not publishing: {reason}"),
        latest,
    )))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn add(checks: &mut Vec<Value>, name: &str, status: &'static str, detail: String) {
    let at = now_secs();
    checks.push(json!({
        "name": name,
        "status": status,
        "detail": detail,
        "evidence": {
            "kind": "verified_live",
            "source": "local live check",
            "observed_at": at,
            "observed_at_rfc3339": rfc3339(at),
        }
    }));
}

/// Compare the running binary and recorded update state with the newest signed
/// release the daemon knows for this channel and target.
async fn update_check(checks: &mut Vec<Value>, client: &mut Client) {
    let channel = myceliumd::updates::channel();
    let targets = mycelium_peer_protocol::local_compatible_targets();
    let value = match daemon_call(client, &Request::ReleaseList).await {
        Ok(value) => value,
        Err(error) => {
            add(
                checks,
                "mycelium version",
                "warn",
                format!("release catalog unavailable: {error}"),
            );
            return;
        }
    };
    let releases = myceliumd::updates::parse_releases(&value);
    let Some(latest) = myceliumd::updates::select_release(&releases, &channel, &targets) else {
        add(
            checks,
            "mycelium version",
            "warn",
            format!(
                "no {channel} release for compatible targets {}",
                targets.join(", ")
            ),
        );
        return;
    };
    if let Err(error) = latest.verify() {
        add(
            checks,
            "mycelium version",
            "fail",
            format!(
                "latest {channel} release {} has an invalid signature: {error}",
                latest.version
            ),
        );
        return;
    }

    let running = myceliumd::updates::running_release(&releases);
    let (installed, source, digest_matches) =
        (running.version, running.source, running.digest_matches);
    let policy = myceliumd::read_update_policy();
    let (status, detail) = if !digest_matches {
        match installed.as_deref() {
            Some(version) => (
                "warn",
                format!(
                    "update state records {version} ({source}), but the running binary is a local build; {}",
                    if policy.enabled {
                        format!(
                            "automatic updates on channel {} will install the newest signed {} release",
                            policy.channel, latest.version
                        )
                    } else {
                        "automatic updates are disabled; run `mycelium update apply --write` to adopt a signed release"
                            .to_owned()
                    }
                ),
            ),
            None => (
                "warn",
                format!(
                    "installed release is unrecorded (local build?); latest {channel} is {} for {} (run `mycelium update apply --write` to adopt it)",
                    latest.version, latest.target
                ),
            ),
        }
    } else {
        match myceliumd::updates::version_verdict(installed.as_deref(), &latest.version) {
            myceliumd::updates::VersionVerdict::Current => (
                "ok",
                format!(
                    "installed {} is the latest {channel} release for {}",
                    latest.version, latest.target
                ),
            ),
            myceliumd::updates::VersionVerdict::UpdateAvailable => (
                "warn",
                format!(
                    "update available: installed {} is older than {} on {channel}; run `mycelium update apply --write`",
                    installed.as_deref().unwrap_or("unrecorded"),
                    latest.version
                ),
            ),
            myceliumd::updates::VersionVerdict::Ahead => (
                "ok",
                format!(
                    "installed {} is ahead of the latest {channel} release {}",
                    installed.as_deref().unwrap_or("unknown"),
                    latest.version
                ),
            ),
            myceliumd::updates::VersionVerdict::Unknown => (
                "warn",
                format!(
                    "recorded release {} could not be compared with latest {channel} {}",
                    installed.as_deref().unwrap_or("unknown"),
                    latest.version
                ),
            ),
        }
    };
    add(checks, "mycelium version", status, detail);
}

fn signature_checks(checks: &mut Vec<Value>) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let signed = Command::new("codesign")
        .args(["--verify", "--strict", "--verbose=2"])
        .arg(&executable)
        .output();
    let signed = signed.as_ref().is_ok_and(|output| output.status.success());
    add(
        checks,
        "binary signature",
        if signed { "ok" } else { "warn" },
        if signed {
            "codesign verified".into()
        } else {
            "codesign verification failed; local builds are expected to be unsigned".into()
        },
    );
    let notarized = Command::new("spctl")
        .args(["--assess", "--type", "execute", "--verbose"])
        .arg(&executable)
        .output();
    let notarized = notarized
        .as_ref()
        .is_ok_and(|output| output.status.success());
    add(
        checks,
        "binary notarization",
        if notarized { "ok" } else { "warn" },
        if notarized {
            "Gatekeeper accepted the binary".into()
        } else {
            "Gatekeeper rejected the binary; release builds should be signed and notarized".into()
        },
    );
}

/// Doctor must report a wedged daemon, not hang behind it.
async fn daemon_call(
    client: &mut Client,
    request: &Request,
) -> Result<Value, myceliumd::client::ClientError> {
    tokio::time::timeout(Duration::from_secs(5), client.call(request))
        .await
        .map_err(|_| myceliumd::client::ClientError::Protocol("daemon call timed out".into()))?
}

fn service_count(value: &Value) -> (usize, usize) {
    let now = now_secs();
    let observations = value
        .get("observations")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let fresh = observations
        .iter()
        .filter(|observation| observation["expires_at"].as_u64().unwrap_or(0) > now)
        .count();
    (fresh, observations.len())
}

fn expand_home(value: &str) -> std::path::PathBuf {
    value
        .strip_prefix("~/")
        .map(|suffix| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_default()
                .join(suffix)
        })
        .unwrap_or_else(|| std::path::PathBuf::from(value))
}


fn rfc3339(secs: u64) -> String {
    time::OffsetDateTime::from_unix_timestamp(secs as i64)
        .ok()
        .and_then(|value| {
            value
                .format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_else(|| format!("unix:{secs}"))
}

fn local_profile(flag: Option<&str>) -> (Option<String>, &'static str) {
    if let Some(profile) = flag {
        return (Some(profile.to_owned()), "flag");
    }
    match myceliumd::node_profile::read() {
        Ok(Some(intent)) => (Some(intent.profile), "node-intent"),
        _ => (None, "default"),
    }
}

/// Which profiles deliberately omit the local HTTPS frontdoor. `base` and
/// `edge` carry it; headless/compute/cloud nodes do not, so absence is not a
/// permanent failure there. Unknown or absent profile keeps the strict default.
fn frontdoor_expected(profile: Option<&str>) -> bool {
    !matches!(
        profile,
        Some("headless-edge" | "compute" | "cloud")
    )
}

fn local_hostname() -> String {
    myceliumd::desired_state::local_hostname()
}

fn user_home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    Ok(mycelium_peer_protocol::sha256_hex(&bytes))
}

fn expand_receipts(explicit: Option<PathBuf>, home: &Path) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path);
    }
    if let Ok(path) = std::env::var("MYCELIUM_PIPELINE_RECEIPTS") {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let cwd = std::env::current_dir().ok();
    if let Some(cwd) = &cwd {
        if cwd.join("SUMMARY.json").is_file() && cwd.join("desired-state").is_dir() {
            return Some(cwd.clone());
        }
    }
    let latest = home.join(".mycelium").join("pipeline").join("latest");
    if latest.join("SUMMARY.json").is_file() {
        return Some(latest);
    }
    let artifacts = user_home_dir().join("artifacts");
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(dirs) = std::fs::read_dir(&artifacts) {
        for entry in dirs.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Ok(runs) = std::fs::read_dir(&path) {
                for run in runs.flatten() {
                    let run_path = run.path();
                    if !run_path.is_dir() {
                        continue;
                    }
                    let name = run_path
                        .file_name()
                        .map(|value| value.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if name.contains("acceptance")
                        && run_path.join("SUMMARY.json").is_file()
                        && run_path.join("desired-state").is_dir()
                    {
                        let final_bonus = if name.contains("final") { "1" } else { "0" };
                        candidates.push((format!("{final_bonus}:{name}"), run_path));
                    }
                }
            }
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates.pop().map(|(_, path)| path)
}

#[derive(Clone, Default)]
struct CasConfig {
    binary: Option<String>,
    root: Option<String>,
    cas: Option<String>,
}

fn cas_config(receipts: Option<&Path>, home: &Path) -> CasConfig {
    let mut cfg = CasConfig {
        binary: std::env::var("MYCELIUM_VFS_BINARY").ok(),
        root: std::env::var("MYCELIUM_VFS_ROOT").ok(),
        cas: std::env::var("MYCELIUM_VFS_CAS").ok(),
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = receipts {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.join("pipeline-config.json"));
        }
        candidates.push(dir.join("pipeline-config.json"));
    }
    candidates.push(home.join(".mycelium").join("pipeline-config.json"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("scripts/merge-deploy-pipeline-1218.json"));
    }
    for path in candidates {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let cas = &value["cas"];
        if cfg.binary.is_none() {
            cfg.binary = cas["binary"].as_str().map(str::to_owned);
        }
        if cfg.root.is_none() {
            cfg.root = cas["root"].as_str().map(str::to_owned);
        }
        if cfg.cas.is_none() {
            cfg.cas = cas["cas"].as_str().map(str::to_owned);
        }
        if cfg.binary.is_some() && cfg.root.is_some() && cfg.cas.is_some() {
            break;
        }
    }
    let user_home = user_home_dir();
    if cfg.binary.is_none() {
        for path in [
            user_home.join(".local/bin/fungos-vfs"),
            home.join("software/fungos-vfs/current/fungos-vfs"),
        ] {
            if path.is_file() {
                cfg.binary = Some(path.to_string_lossy().into_owned());
                break;
            }
        }
    }
    if cfg.root.is_none() {
        let path = user_home.join(".local/share/mycelium/pipeline/vfs");
        if path.is_dir() {
            cfg.root = Some(path.to_string_lossy().into_owned());
        }
    }
    if cfg.cas.is_none() {
        let path = user_home.join(".local/share/fungos-vfs");
        if path.is_dir() {
            cfg.cas = Some(path.to_string_lossy().into_owned());
        }
    }
    cfg
}

fn live_cas_report(cfg: &CasConfig) -> Result<Value, String> {
    let binary = cfg.binary.as_deref().ok_or("no deployed fungos-vfs CLI found")?;
    let root = cfg.root.as_deref().ok_or("no CAS VFS root configured")?;
    let cas = cfg.cas.as_deref().ok_or("no CAS directory configured")?;
    let stats_output = Command::new(binary)
        .args(["--root", root, "--cas", cas, "stats", "--json"])
        .output()
        .map_err(|error| format!("run {binary} stats: {error}"))?;
    if !stats_output.status.success() {
        return Err(format!(
            "{binary} stats failed: {}",
            String::from_utf8_lossy(&stats_output.stderr).trim()
        ));
    }
    let stats: Value = serde_json::from_slice(&stats_output.stdout)
        .map_err(|error| format!("parse CAS stats: {error}"))?;
    let gc_output = Command::new(binary)
        .args(["--root", root, "--cas", cas, "gc", "--dry-run", "--json"])
        .output()
        .map_err(|error| format!("run {binary} gc dry-run: {error}"))?;
    if !gc_output.status.success() {
        return Err(format!(
            "{binary} gc --dry-run failed: {}",
            String::from_utf8_lossy(&gc_output.stderr).trim()
        ));
    }
    let gc: Value = serde_json::from_slice(&gc_output.stdout)
        .map_err(|error| format!("parse CAS gc dry-run: {error}"))?;
    let cli_digest = sha256_file(Path::new(binary)).ok();
    Ok(json!({
        "binary": binary,
        "binary_digest": cli_digest,
        "root": root,
        "cas": cas,
        "stats_generated_at_ms": stats["generated_at_ms"],
        "physical_bytes": stats["physical_bytes"],
        "object_count": stats["object_count"],
        "chunk_count": stats["chunk_count"],
        "orphan_object_count": stats["orphan_object_count"],
        "orphan_object_bytes": stats["orphan_object_bytes"],
        "reachable_object_count": stats["reachable_object_count"],
        "gc_dry_run": true,
        "gc_candidate_object_count": gc["candidate_object_count"],
        "gc_candidate_object_bytes": gc["candidate_object_bytes"],
        "gc_candidate_chunk_count": gc["candidate_chunk_count"],
        "gc_orphan_object_count": gc["orphan_object_count"],
        "roots": stats["roots"].as_array().map_or(0, Vec::len),
    }))
}

#[derive(Clone)]
struct LoadedRecord {
    record: myceliumd::desired_state::DesiredStateRecord,
    path: PathBuf,
    observed_at: u64,
    verify_error: Option<String>,
}

fn load_desired_records(
    home: &Path,
    receipts: Option<&Path>,
    device: &str,
) -> Vec<LoadedRecord> {
    let mut by_package: BTreeMap<String, LoadedRecord> = BTreeMap::new();
    let mut directories: Vec<PathBuf> = Vec::new();
    if let Some(dir) = receipts {
        directories.push(dir.join("desired-state").join(device));
    }
    directories.push(home.join("desired-state").join(device));
    for dir in directories {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        paths.sort();
        for path in paths {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let observed_at = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs())
                .unwrap_or_else(now_secs);
            let record: myceliumd::desired_state::DesiredStateRecord = match serde_json::from_slice(&bytes) {
                Ok(record) => record,
                Err(_) => continue,
            };
            let verify_error = record.verify().err();
            let package = record.package.clone();
            // Receipts directory is authoritative over the local mirror; do not
            // overwrite an already loaded signed receipt with a stale mirror.
            by_package.entry(package).or_insert(LoadedRecord {
                record,
                path,
                observed_at,
                verify_error,
            });
        }
    }
    by_package.into_values().collect()
}

fn find_peer(peers: &[Value], device: &str) -> Option<(Value, u64)> {
    let target = device.to_ascii_lowercase();
    let mut best: Option<(Value, u64)> = None;
    for peer in peers {
        let hostname = peer["hello"]["hostname"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let matched = hostname == target
            || (target == "studio" && hostname.contains("studio"))
            || (target == "neo" && hostname.contains("neo"));
        if !matched || peer["hello"]["node_id"].as_str().unwrap_or_default().is_empty() {
            continue;
        }
        let last_seen = peer["last_seen"].as_u64().unwrap_or(0);
        if best.as_ref().is_none_or(|(_, seen)| last_seen > *seen) {
            best = Some((peer.clone(), last_seen));
        }
    }
    best
}

fn peer_profile(peer: &Value) -> Option<String> {
    peer["hello"]["capabilities"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find_map(|value| value.strip_prefix("profile.").map(str::to_owned))
}

fn file_mtime_secs(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or_else(now_secs)
}

fn fleet_check(
    checks: &mut Vec<Value>,
    name: &str,
    status: &str,
    detail: String,
    kind: &str,
    source: &str,
    at: u64,
    desired: Option<Value>,
    actual: Option<Value>,
) {
    let mut check = json!({
        "name": name,
        "status": status,
        "detail": detail,
        "evidence": {
            "kind": kind,
            "source": source,
            "observed_at": at,
            "observed_at_rfc3339": rfc3339(at),
        }
    });
    if let Some(desired) = desired {
        check["desired"] = desired;
    }
    if let Some(actual) = actual {
        check["actual"] = actual;
    }
    checks.push(check);
}

fn local_actual_digest(
    home: &Path,
    package: &str,
) -> Result<(String, Option<String>, PathBuf, u64), String> {
    let current = home.join("software").join(package).join("current");
    let mut executable = current.join(package);
    if !executable.is_file() {
        let mut found = None;
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    found = Some(path);
                    break;
                }
            }
        }
        executable = found.ok_or_else(|| {
            format!(
                "no deployed executable for {package} under {}",
                current.display()
            )
        })?;
    }
    let version = std::fs::read_link(&current)
        .ok()
        .and_then(|target| target.file_name().map(|name| name.to_string_lossy().into_owned()));
    let digest = sha256_file(&executable)?;
    let observed_at = file_mtime_secs(&executable);
    Ok((digest, version, executable, observed_at))
}

fn local_bound_health(
    record: &myceliumd::desired_state::DesiredStateRecord,
) -> Result<String, String> {
    use myceliumd::software_service::Lifecycle;
    if let Some(binding) = record.service.binding() {
        binding
            .check(&record.artifact_digest)
            .map_err(|error| error.to_string())?;
        Ok(format!(
            "{} active and health probe passed for {}",
            record.service.unit, record.artifact_digest
        ))
    } else {
        let mut command = Command::new("systemctl");
        if record.service.user_manager {
            command.arg("--user");
        }
        let output = command
            .args([
                "show",
                &record.service.unit,
                "--property=ActiveState",
                "--value",
            ])
            .output()
            .map_err(|error| format!("systemctl show {}: {error}", record.service.unit))?;
        let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.status.success() && state == "active" {
            Ok(format!(
                "{} active (CLI mode package; artifact digest verified)",
                record.service.unit
            ))
        } else {
            Err(format!(
                "{} is not active (state={})",
                record.service.unit,
                if state.is_empty() { "unknown" } else { &state }
            ))
        }
    }
}

fn summarize_desired(record: &myceliumd::desired_state::DesiredStateRecord) -> Value {
    json!({
        "package": record.package,
        "version": record.version,
        "channel": record.channel,
        "artifact_digest": record.artifact_digest,
        "source_repo": record.source_repo,
        "source_ref": record.source_ref,
        "merge_commit": record.merge_commit,
        "service_unit": record.service.unit,
        "user_manager": record.service.user_manager,
        "cohort": record.cohort,
    })
}

fn reconcile_receipt<'a>(receipts: &'a [Value], device: &str, package: &str) -> Option<&'a Value> {
    receipts
        .iter()
        .filter(|receipt| {
            receipt["step"].as_str() == Some("reconcile")
                && receipt["fields"]["device"].as_str() == Some(device)
                && receipt["fields"]["package"].as_str() == Some(package)
        })
        .max_by_key(|receipt| receipt["at"].as_str().unwrap_or_default().to_owned())
}

fn remote_receipt(
    dirs: &[PathBuf],
    device: &str,
    package: &str,
) -> Option<(Value, PathBuf)> {
    for dir in dirs {
        let path = dir.join(format!("{device}-{package}.json"));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        return Some((value, path));
    }
    None
}

fn read_peer_doctor(
    receipts: Option<&Path>,
    home: &Path,
    device: &str,
) -> Option<(Value, PathBuf)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = receipts {
        dirs.push(dir.join("peer-doctor"));
        if let Some(parent) = dir.parent() {
            dirs.push(parent.join("peer-doctor"));
        }
    }
    dirs.push(home.join("peer-doctor"));
    for dir in dirs {
        let path = dir.join(format!("{device}.json"));
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            return Some((value, path));
        }
    }
    None
}

fn dirty_watcher_check(home: &Path) -> (String, String, u64) {
    let mut command = Command::new("systemctl");
    command.args(["--user", "show", "gitmycd-overlay-watch.service", "--property=ActiveState", "--value"]);
    let active = command
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    if active != "active" {
        return (
            "fail".into(),
            format!("gitmycd-overlay-watch.service is {}", if active.is_empty() { "not configured" } else { &active }),
            now_secs(),
        );
    }
    let mut args: Option<Vec<String>> = None;
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let path = entry.path().join("cmdline");
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if !bytes.windows(13).any(|window| window == b"overlay-watch") {
                continue;
            }
            let mut parts: Vec<String> = bytes
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            if !parts.is_empty() && parts[0].ends_with("sh") {
                // /bin/sh -c '... overlay-watch ...': recover flags from the command string.
                parts = parts
                    .iter()
                    .flat_map(|part| part.split_whitespace().map(str::to_owned))
                    .collect();
            }
            args = Some(parts);
            break;
        }
    }
    let user_home = user_home_dir();
    let mut vfs = user_home.join(".local/share/fungos/desktops/projects");
    let mut repo = user_home.join("erfix");
    let mut name = "erfix".to_owned();
    if let Some(parts) = args {
        for pair in parts.windows(2) {
            match pair[0].as_str() {
                "--vfs" => vfs = PathBuf::from(&pair[1]),
                "--repo" => repo = PathBuf::from(&pair[1]),
                "--name" => name = pair[1].clone(),
                _ => {}
            }
        }
    }
    let gitmycd = home.join("software/gitmycd/current/gitmycd");
    if !gitmycd.is_file() {
        return (
            "warn".into(),
            format!("watcher active but deployed gitmycd missing at {}", gitmycd.display()),
            now_secs(),
        );
    }
    let output = Command::new(&gitmycd)
        .args([
            "overlay-status",
            "--vfs",
            &vfs.to_string_lossy(),
            "--repo",
            &repo.to_string_lossy(),
            "--name",
            &name,
        ])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
            let files = value["files"].as_u64().unwrap_or(0);
            let base_moved = value["base_moved"].as_bool().unwrap_or(false);
            (
                if files > 0 && !base_moved { "pass".into() } else { "warn".into() },
                format!(
                    "gitmycd-overlay-watch.service active; overlay-status captured {files} entr{} for {} (base_moved={base_moved})",
                    if files == 1 { "y" } else { "ies" },
                    name
                ),
                now_secs(),
            )
        }
        Ok(output) => (
            "warn".into(),
            format!(
                "watcher active but overlay-status failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            now_secs(),
        ),
        Err(error) => (
            "warn".into(),
            format!("watcher active but overlay-status unavailable: {error}"),
            now_secs(),
        ),
    }
}

fn find_wasm_spool(root: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > 7 || found.len() >= 8 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            find_wasm_spool(&path, depth + 1, found);
        } else if file_type.is_file()
            && path.extension().is_some_and(|ext| ext == "wasm")
            && std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 0)
        {
            found.push(path);
        }
    }
}

fn compiler_wasm_check(_home: &Path) -> (String, String, String, u64) {
    let mut found = Vec::new();
    let user_home = user_home_dir();
    for base in [
        user_home.join(".local/share/hysteresis"),
        user_home.join(".local/share/loam"),
    ] {
        if base.is_dir() {
            find_wasm_spool(&base, 0, &mut found);
        }
    }
    if let Some(path) = found.first() {
        let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        return (
            "pass".into(),
            format!("compiler Wasm spool present: {} ({size} bytes)", path.display()),
            path.to_string_lossy().into_owned(),
            file_mtime_secs(path),
        );
    }
    let expected = user_home.join(".local/share/hysteresis").is_dir()
        || user_home.join(".local/share/loam").is_dir();
    (
        if expected { "fail".into() } else { "warn".into() },
        if expected {
            "compiler Wasm spool missing where Soil rendering is expected (no module.wasm under hysteresis/loam state)".into()
        } else {
            "compiler Wasm spool not present; no Soil rendering state configured on this host".into()
        },
        "local filesystem scan (~/.local/share/hysteresis, ~/.local/share/loam)".into(),
        now_secs(),
    )
}

fn director_lane_check(_home: &Path) -> (String, String, String, u64) {
    let output = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "theseus-director-mycelium.service",
            "--property=ActiveState",
            "--value",
        ])
        .output();
    let state = output
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    let log = user_home_dir().join(".local/state/theseus-director/mycelium.loop.log");
    let log_note = if log.is_file() {
        format!("; lane log {}", log.display())
    } else {
        String::new()
    };
    match state.as_str() {
        "active" => (
            "pass".into(),
            format!("director lane mycelium active (theseus-director-mycelium.service){log_note}"),
            "systemctl --user show theseus-director-mycelium.service".into(),
            now_secs(),
        ),
        "inactive" | "failed" => (
            "warn".into(),
            format!("director lane mycelium {state} (theseus-director-mycelium.service){log_note}"),
            "systemctl --user show theseus-director-mycelium.service".into(),
            now_secs(),
        ),
        _ => (
            "warn".into(),
            format!("director lane mycelium state unknown ({state}){log_note}"),
            "systemctl --user show theseus-director-mycelium.service".into(),
            now_secs(),
        ),
    }
}

fn gitmycd_store_check(_home: &Path) -> (String, String, String, u64) {
    let mut candidates = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(bytes) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            let parts: Vec<String> = bytes
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            let is_gitmycd = parts.iter().any(|part| part.ends_with("/gitmycd") || part == "gitmycd");
            if !is_gitmycd {
                continue;
            }
            let mut refs = None;
            let mut refs_dir = None;
            for pair in parts.windows(2) {
                if pair[0] == "--refs" {
                    refs = Some(PathBuf::from(&pair[1]));
                }
                if pair[0] == "--refs-dir" || pair[0] == "--store" {
                    refs_dir = Some(PathBuf::from(&pair[1]));
                }
            }
            if let Some(path) = refs {
                candidates.push(path);
            }
            if let Some(dir) = refs_dir {
                candidates.push(dir.join("refs.sqlite3"));
            }
        }
    }
    if candidates.is_empty() {
        let base = user_home_dir().join(".local/share");
        if let Ok(entries) = std::fs::read_dir(&base) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("fleet-native-ota") {
                    let path = entry.path().join("gitmycd/refs.sqlite3");
                    if path.is_file() {
                        candidates.push(path);
                    }
                }
            }
        }
    }
    candidates.sort();
    for path in candidates {
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 0 {
                return (
                    "pass".into(),
                    format!("gitmycd refs store non-empty ({} bytes) at {}", meta.len(), path.display()),
                    path.to_string_lossy().into_owned(),
                    file_mtime_secs(&path),
                );
            }
        }
    }
    (
        "warn".into(),
        "gitmycd refs store not found or empty".into(),
        "local gitmycd process args / ~/.local/share/fleet-native-ota-*/gitmycd".into(),
        now_secs(),
    )
}

async fn run_fleet(
    home: &Path,
    json_output: bool,
    profile_flag: Option<&str>,
    receipts_arg: Option<PathBuf>,
    devices_arg: &[String],
) -> Result<Vec<String>, String> {
    let now = now_secs();
    let local_host = local_hostname();
    let receipts_dir = expand_receipts(receipts_arg, home);
    let mut run_id: Option<String> = None;
    let mut summary_status: Option<String> = None;
    let mut summary_receipts: Vec<Value> = Vec::new();
    let mut receipt_count = 0usize;
    if let Some(dir) = &receipts_dir {
        if let Ok(bytes) = std::fs::read(dir.join("SUMMARY.json")) {
            if let Ok(summary) = serde_json::from_slice::<Value>(&bytes) {
                run_id = summary["run_id"].as_str().map(str::to_owned);
                summary_status = summary["status"].as_str().map(str::to_owned);
                summary_receipts = summary["receipts"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                receipt_count = summary_receipts.len();
            }
        }
    }
    let mut remote_receipt_dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = &receipts_dir {
        if let Some(parent) = dir.parent() {
            remote_receipt_dirs.push(parent.join("remote-receipts"));
        }
        remote_receipt_dirs.push(dir.join("remote-receipts"));
    }
    let cas_cfg = cas_config(receipts_dir.as_deref(), home);
    let mut cas_report: Option<Result<Value, String>> = None;

    // Reachable-peer view from the live local daemon. This is a read-only RPC;
    // it never asks a peer to mutate, restart, or deploy anything.
    let mut peer_error: Option<String> = None;
    let peers: Vec<Value> = match Client::try_connect().await {
        Ok(mut client) => match daemon_call(&mut client, &Request::PeerList).await {
            Ok(value) => value.as_array().cloned().unwrap_or_default(),
            Err(error) => {
                peer_error = Some(error.to_string());
                Vec::new()
            }
        },
        Err(error) => {
            peer_error = Some(error.to_string());
            Vec::new()
        }
    };

    let device_list: Vec<String> = if devices_arg.is_empty() {
        FLEET_DEVICES.iter().map(|value| (*value).to_owned()).collect()
    } else {
        devices_arg.to_vec()
    };
    let mut rows = Vec::new();
    let mut status_counts: BTreeMap<&'static str, usize> = BTreeMap::new();

    for device in device_list {
        let is_local = device.eq_ignore_ascii_case(&local_host);
        let peer_hit = if is_local { None } else { find_peer(&peers, &device) };
        let reachable = is_local
            || peer_hit
                .as_ref()
                .is_some_and(|(_, last_seen)| *last_seen > 0 && now.saturating_sub(*last_seen) <= PEER_FRESH_SECS);
        let mut checks: Vec<Value> = Vec::new();
        let mut device_profile: Option<String> = None;
        let mut profile_source = "unknown";
        let reach_state;
        if is_local {
            let (profile, source) = local_profile(profile_flag);
            device_profile = profile;
            profile_source = source;
            reach_state = "local";
            fleet_check(
                &mut checks,
                "reachability",
                "pass",
                "local device (hostname matches this daemon host)".into(),
                "verified_live",
                "local hostname",
                now,
                None,
                None,
            );
        } else if let Some((peer, last_seen)) = &peer_hit {
            device_profile = peer_profile(peer);
            profile_source = if device_profile.is_some() { "peer-hello" } else { "unknown" };
            if reachable {
                reach_state = "reachable";
                fleet_check(
                    &mut checks,
                    "reachability",
                    "pass",
                    format!(
                        "reachable peer over mesh gossip; last_seen={} ({last_seen}) age={}s; daemon={} platform={}",
                        rfc3339(*last_seen),
                        now.saturating_sub(*last_seen),
                        peer["hello"]["daemon_version"].as_str().unwrap_or("?"),
                        peer["hello"]["platform"].as_str().unwrap_or("?")
                    ),
                    "verified_live",
                    "myceliumd PeerList (live mesh observation)",
                    *last_seen,
                    None,
                    None,
                );
            } else {
                reach_state = "unreachable";
                let age = now.saturating_sub(*last_seen);
                fleet_check(
                    &mut checks,
                    "reachability",
                    "unreachable",
                    format!(
                        "unreachable: no fresh peer observation within {PEER_FRESH_SECS}s; last_seen={} ({last_seen}), age={age}s",
                        rfc3339(*last_seen)
                    ),
                    "verified_live",
                    "myceliumd PeerList (live mesh observation)",
                    now,
                    None,
                    None,
                );
            }
        } else {
            reach_state = "unreachable";
            fleet_check(
                &mut checks,
                "reachability",
                "unreachable",
                format!(
                    "unreachable: no peer observation for device{}",
                    peer_error
                        .as_deref()
                        .map(|error| format!(" (daemon peer view error: {error})"))
                        .unwrap_or_default()
                ),
                "verified_live",
                "myceliumd PeerList (live mesh observation)",
                now,
                None,
                None,
            );
        }

        if let Some(profile) = &device_profile {
            fleet_check(
                &mut checks,
                "profile",
                "pass",
                format!("profile={profile} (source={profile_source}); frontdoor_expected={}",
                    frontdoor_expected(Some(profile.as_str()))),
                if is_local { "verified_live" } else { "verified_live" },
                if is_local { "node profile/flag" } else { "myceliumd PeerList hello.capabilities" },
                now,
                None,
                None,
            );
        }

        let records = load_desired_records(home, receipts_dir.as_deref(), &device);
        let peer_doctor = if reachable && !is_local {
            read_peer_doctor(receipts_dir.as_deref(), home, &device)
        } else {
            None
        };

        if reachable && !is_local {
            if let Some((doctor, path)) = &peer_doctor {
                let ok = doctor["ok"].as_bool().unwrap_or(false);
                fleet_check(
                    &mut checks,
                    "peer local doctor JSON",
                    if ok { "pass" } else { "warn" },
                    format!(
                        "local doctor JSON read from {} (profile={}, checks={})",
                        path.display(),
                        doctor["profile"].as_str().unwrap_or("unknown"),
                        doctor["checks"].as_array().map_or(0, Vec::len)
                    ),
                    "verified_live",
                    &path.to_string_lossy(),
                    file_mtime_secs(path),
                    None,
                    Some(json!({"ok": ok, "profile": doctor["profile"]})),
                );
            } else {
                fleet_check(
                    &mut checks,
                    "peer local doctor JSON",
                    "warn",
                    "reachable peer has no local doctor JSON cache exposed over mesh; remote app facts below are agent-reported receipts, not live reads".into(),
                    "verified_live",
                    "myceliumd PeerList (reachability only)",
                    now,
                    None,
                    None,
                );
            }
        }

        if records.is_empty() && reachable {
            fleet_check(
                &mut checks,
                "desired-state binding",
                "warn",
                format!("{device} unbound: no signed desired-state record or package/service binding found in pipeline receipts or local desired-state store"),
                "signed_desired_state_record",
                &receipts_dir
                    .as_ref()
                    .map(|dir| dir.join("desired-state").join(&device).to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("{} (not found)", home.join("desired-state").join(&device).display())),
                now,
                None,
                None,
            );
        }

        for loaded in &records {
            let record = &loaded.record;
            let desired_summary = summarize_desired(record);
            let record_source = loaded.path.to_string_lossy().into_owned();
            if let Some(error) = &loaded.verify_error {
                fleet_check(
                    &mut checks,
                    &format!("desired-state signature {}", record.package),
                    "fail",
                    format!("signed desired-state record verification failed: {error}"),
                    "signed_desired_state_record",
                    &record_source,
                    loaded.observed_at,
                    Some(desired_summary.clone()),
                    None,
                );
            } else {
                fleet_check(
                    &mut checks,
                    &format!("desired-state signature {}", record.package),
                    "pass",
                    format!(
                        "verified Ed25519 desired-state signature for {}@{} (signer {})",
                        record.package,
                        record.version,
                        &record.manifest.signer[..16.min(record.manifest.signer.len())]
                    ),
                    "signed_desired_state_record",
                    &record_source,
                    loaded.observed_at,
                    Some(desired_summary.clone()),
                    None,
                );
            }

            // Artifact digest deployed vs desired.
            if is_local {
                match local_actual_digest(home, &record.package) {
                    Ok((actual_digest, version, executable, observed_at)) => {
                        let matches = actual_digest == record.artifact_digest;
                        fleet_check(
                            &mut checks,
                            &format!("artifact digest {}", record.package),
                            if matches { "pass" } else { "fail" },
                            format!(
                                "desired {} ({}) vs deployed {} ({}) at {} [{}]",
                                record.artifact_digest,
                                record.version,
                                actual_digest,
                                version.as_deref().unwrap_or("unknown-version"),
                                executable.display(),
                                if matches { "match" } else { "MISMATCH" }
                            ),
                            "verified_live",
                            &executable.to_string_lossy(),
                            observed_at,
                            Some(desired_summary.clone()),
                            Some(json!({
                                "digest": actual_digest,
                                "version": version,
                                "path": executable.to_string_lossy(),
                                "matches_desired": matches,
                            })),
                        );
                    }
                    Err(error) => {
                        if reachable {
                            fleet_check(
                                &mut checks,
                                &format!("artifact digest {}", record.package),
                                "warn",
                                format!("desired {} ({}); no deployed actual executable: {error}", record.artifact_digest, record.version),
                                "verified_live",
                                &format!("local software store {}", home.join("software").join(&record.package).display()),
                                now,
                                Some(desired_summary.clone()),
                                Some(json!({"digest": null, "error": error})),
                            );
                        } else {
                            fleet_check(
                                &mut checks,
                                &format!("artifact digest {}", record.package),
                                "unreachable",
                                format!("desired {} ({}); actual unreadable: {error}", record.artifact_digest, record.version),
                                "verified_live",
                                &format!("local software store {}", home.join("software").join(&record.package).display()),
                                now,
                                Some(desired_summary.clone()),
                                None,
                            );
                        }
                    }
                }
            } else if reachable {
                let recon = reconcile_receipt(&summary_receipts, &device, &record.package);
                let remote = remote_receipt(&remote_receipt_dirs, &device, &record.package);
                let actual_digest = recon
                    .and_then(|receipt| receipt["fields"]["actual_digest"].as_str())
                    .or_else(|| remote.as_ref().and_then(|(value, _)| value["actual_digest"].as_str()));
                let receipt_status = recon
                    .and_then(|receipt| receipt["status"].as_str())
                    .or_else(|| remote.as_ref().and_then(|(value, _)| if value["ok"].as_bool() == Some(true) { Some("ok") } else { None }));
                let reason = recon
                    .and_then(|receipt| receipt["fields"]["reason"].as_str())
                    .or_else(|| recon.and_then(|receipt| receipt["fields"]["error"].as_str()));
                let source = remote
                    .as_ref()
                    .map(|(_, path)| path.to_string_lossy().into_owned())
                    .or_else(|| recon.map(|_| receipts_dir.as_ref().map(|dir| dir.join("SUMMARY.json").to_string_lossy().into_owned()).unwrap_or_default()))
                    .unwrap_or_else(|| "pipeline receipts".into());
                let at = remote
                    .as_ref()
                    .and_then(|(value, _)| value["recorded_at"].as_str())
                    .or_else(|| recon.and_then(|receipt| receipt["at"].as_str()))
                    .and_then(parse_rfc3339_secs)
                    .unwrap_or(loaded.observed_at);
                let desired_only = receipt_status == Some("advisory") || actual_digest.is_none();
                let matches = actual_digest == Some(record.artifact_digest.as_str());
                let detail = if matches {
                    format!(
                        "desired {} ({}) vs reported deployed {} at {} [agent-reported receipt{}]",
                        record.artifact_digest,
                        record.version,
                        actual_digest.unwrap_or("?"),
                        remote
                            .as_ref()
                            .and_then(|(value, _)| value["source"].as_str())
                            .unwrap_or("pipeline reconcile receipt"),
                        if remote.is_some() { "; coordinator receipt provenance, not live mesh read" } else { "" }
                    )
                } else if desired_only {
                    format!(
                        "desired {} ({}) present; deployed digest not reported ({})",
                        record.artifact_digest,
                        record.version,
                        reason.unwrap_or("desired-only/advisory receipt")
                    )
                } else {
                    format!(
                        "desired {} ({}) vs reported actual {} [MISMATCH]",
                        record.artifact_digest,
                        record.version,
                        actual_digest.unwrap_or("missing")
                    )
                };
                let status = if matches {
                    "pass"
                } else if desired_only {
                    "warn"
                } else {
                    "fail"
                };
                fleet_check(
                    &mut checks,
                    &format!("artifact digest {}", record.package),
                    status,
                    detail,
                    "agent_reported_receipt",
                    &source,
                    at,
                    Some(desired_summary.clone()),
                    Some(json!({
                        "digest": actual_digest,
                        "matches_desired": matches,
                        "receipt_status": receipt_status,
                        "reason": reason,
                    })),
                );
            } else if !is_local {
                fleet_check(
                    &mut checks,
                    &format!("artifact digest {}", record.package),
                    "unreachable",
                    format!(
                        "desired {} ({}); actual unreadable because {device} is unreachable",
                        record.artifact_digest, record.version
                    ),
                    "agent_reported_receipt",
                    "desired-state record only; no live peer read",
                    loaded.observed_at,
                    Some(desired_summary.clone()),
                    None,
                );
            }

            // Bound health / service readiness.
            let bound_name = format!("bound health {}", record.package);
            if is_local {
                match local_bound_health(record) {
                    Ok(detail) => fleet_check(
                        &mut checks,
                        &bound_name,
                        "pass",
                        detail,
                        "verified_live",
                        &format!("systemd/service binding for {} ({})", record.service.unit, record.package),
                        now,
                        Some(desired_summary.clone()),
                        None,
                    ),
                    Err(error) => fleet_check(
                        &mut checks,
                        &bound_name,
                        "fail",
                        format!("{}: {error}", record.service.unit),
                        "verified_live",
                        &format!("systemd/service binding for {} ({})", record.service.unit, record.package),
                        now,
                        Some(desired_summary.clone()),
                        Some(json!({"error": error})),
                    ),
                }
            } else if reachable {
                let recon = reconcile_receipt(&summary_receipts, &device, &record.package);
                let status = recon.and_then(|receipt| receipt["status"].as_str()).unwrap_or("missing");
                let reason = recon
                    .and_then(|receipt| receipt["fields"]["reason"].as_str())
                    .or_else(|| recon.and_then(|receipt| receipt["fields"]["error"].as_str()));
                let at = recon
                    .and_then(|receipt| receipt["at"].as_str())
                    .and_then(parse_rfc3339_secs)
                    .unwrap_or(loaded.observed_at);
                let (word, detail) = match status {
                    "ok" => (
                        "pass",
                        format!(
                            "agent-reported bound health ok for {} ({})",
                            record.service.unit, record.package
                        ),
                    ),
                    "advisory" | "pending" | "skipped" => (
                        "warn",
                        format!(
                            "residual: {} for {}@{} not reconciled ({})",
                            record.package,
                            device,
                            record.version,
                            reason.unwrap_or("desired-only/advisory; no live service binding")
                        ),
                    ),
                    _ => (
                        "warn",
                        format!(
                            "no reconcile receipt for {}.{} ({})",
                            record.service.unit, record.package, status
                        ),
                    ),
                };
                fleet_check(
                    &mut checks,
                    &bound_name,
                    word,
                    detail,
                    "agent_reported_receipt",
                    &receipts_dir
                        .as_ref()
                        .map(|dir| dir.join("SUMMARY.json").to_string_lossy().into_owned())
                        .unwrap_or_else(|| "pipeline receipts".into()),
                    at,
                    Some(desired_summary.clone()),
                    Some(json!({"receipt_status": status, "reason": reason})),
                );
            } else {
                fleet_check(
                    &mut checks,
                    &bound_name,
                    "unreachable",
                    format!(
                        "unreachable: cannot verify {} for {}",
                        record.service.unit, record.package
                    ),
                    "agent_reported_receipt",
                    "no live peer read",
                    loaded.observed_at,
                    Some(desired_summary.clone()),
                    None,
                );
            }

            if record.package == "loamd" && reachable && !is_local {
                let recon = reconcile_receipt(&summary_receipts, &device, "loamd");
                let advisory = recon
                    .and_then(|receipt| receipt["status"].as_str())
                    .is_some_and(|status| status == "advisory");
                if advisory {
                    fleet_check(
                        &mut checks,
                        "loamd presence",
                        "warn",
                        format!("{device} loamd residual: desired record present but loamd unit/service absent; advisory receipt does not claim activation"),
                        "signed_desired_state_record",
                        &record_source,
                        loaded.observed_at,
                        Some(json!({"package": "loamd", "digest": record.artifact_digest})),
                        Some(json!({"service_present": false, "residual": true})),
                    );
                }
            }

            if record.package == "gitmycd" {
                if is_local {
                    let (status, detail, source, at) = gitmycd_store_check(home);
                    fleet_check(
                        &mut checks,
                        "gitmycd health and store",
                        &status,
                        detail,
                        "verified_live",
                        &source,
                        at,
                        Some(desired_summary.clone()),
                        None,
                    );
                } else if reachable {
                    let recon = reconcile_receipt(&summary_receipts, &device, "gitmycd");
                    let ok = recon.and_then(|receipt| receipt["status"].as_str()) == Some("ok");
                    fleet_check(
                        &mut checks,
                        "gitmycd health and store",
                        "warn",
                        if ok {
                            "agent-reported receipt reports gitmycd healthy; non-empty refs store and live /healthz not read over mesh".into()
                        } else {
                            "gitmycd health/store not reported converged in receipts".into()
                        },
                        "agent_reported_receipt",
                        "pipeline reconcile receipt (not live peer read)",
                        recon
                            .and_then(|receipt| receipt["at"].as_str())
                            .and_then(parse_rfc3339_secs)
                            .unwrap_or(loaded.observed_at),
                        Some(desired_summary.clone()),
                        Some(json!({"receipt_ok": ok})),
                    );
                } else {
                    fleet_check(
                        &mut checks,
                        "gitmycd health and store",
                        "unreachable",
                        "unreachable: gitmycd health and store unreadable".into(),
                        "agent_reported_receipt",
                        "no live peer read",
                        loaded.observed_at,
                        Some(desired_summary.clone()),
                        None,
                    );
                }
            }

            if record.package == "fungos-vfs" && is_local {
                let report = cas_report
                    .get_or_insert_with(|| live_cas_report(&cas_cfg));
                match report {
                    Ok(value) => {
                        let cli_matches = value["binary_digest"].as_str()
                            == Some(record.artifact_digest.as_str());
                        let status = if cli_matches { "pass" } else { "warn" };
                        fleet_check(
                            &mut checks,
                            "vfs cas stats and gc candidates",
                            status,
                            format!(
                                "deployed CLI {} digest={} matches_desired={} physical_bytes={} objects={} orphans={} gc_candidates={} gc_candidate_bytes={} roots={}",
                                value["binary"].as_str().unwrap_or("?"),
                                value["binary_digest"].as_str().unwrap_or("?"),
                                cli_matches,
                                value["physical_bytes"],
                                value["object_count"],
                                value["orphan_object_count"],
                                value["gc_candidate_object_count"],
                                value["gc_candidate_object_bytes"],
                                value["roots"]
                            ),
                            "verified_live",
                            &format!(
                                "{} --root {} --cas {} stats --json; gc --dry-run --json",
                                value["binary"].as_str().unwrap_or("fungos-vfs"),
                                value["root"].as_str().unwrap_or("?"),
                                value["cas"].as_str().unwrap_or("?")
                            ),
                            now,
                            Some(desired_summary.clone()),
                            Some(value.clone()),
                        );
                    }
                    Err(error) => fleet_check(
                        &mut checks,
                        "vfs cas stats and gc candidates",
                        "fail",
                        format!("CAS stats unavailable from deployed CLI: {error}"),
                        "verified_live",
                        "fungos-vfs stats --json; gc --dry-run --json",
                        now,
                        Some(desired_summary.clone()),
                        None,
                    ),
                }
            }
        }

        if is_local {
            let (status, detail, at) = dirty_watcher_check(home);
            fleet_check(
                &mut checks,
                "dirty-overlay watcher",
                &status,
                detail,
                "verified_live",
                "systemctl --user show gitmycd-overlay-watch.service; gitmycd overlay-status",
                at,
                None,
                None,
            );
            let (status, detail, source, at) = compiler_wasm_check(home);
            fleet_check(
                &mut checks,
                "compiler wasm spool",
                &status,
                detail,
                "verified_live",
                &source,
                at,
                None,
                None,
            );
            let (status, detail, source, at) = director_lane_check(home);
            fleet_check(
                &mut checks,
                "director lane",
                &status,
                detail,
                "verified_live",
                &source,
                at,
                None,
                None,
            );
            // Even without a fungos-vfs desired record, report the live CAS
            // surface on the local host once.
            if !records.iter().any(|item| item.record.package == "fungos-vfs") {
                let report = cas_report.get_or_insert_with(|| live_cas_report(&cas_cfg));
                match report {
                    Ok(value) => fleet_check(
                        &mut checks,
                        "vfs cas stats and gc candidates",
                        "pass",
                        format!(
                            "deployed CLI {} digest={} physical_bytes={} objects={} orphans={} gc_candidates={}",
                            value["binary"].as_str().unwrap_or("?"),
                            value["binary_digest"].as_str().unwrap_or("?"),
                            value["physical_bytes"],
                            value["object_count"],
                            value["orphan_object_count"],
                            value["gc_candidate_object_count"],
                        ),
                        "verified_live",
                        &format!(
                            "{} --root {} --cas {} stats --json; gc --dry-run --json",
                            value["binary"].as_str().unwrap_or("fungos-vfs"),
                            value["root"].as_str().unwrap_or("?"),
                            value["cas"].as_str().unwrap_or("?")
                        ),
                        now,
                        None,
                        Some(value.clone()),
                    ),
                    Err(error) => fleet_check(
                        &mut checks,
                        "vfs cas stats and gc candidates",
                        "warn",
                        format!("CAS stats unavailable from deployed CLI: {error}"),
                        "verified_live",
                        "fungos-vfs stats --json; gc --dry-run --json",
                        now,
                        None,
                        None,
                    ),
                }
            }
        } else if reachable {
            for name in ["dirty-overlay watcher", "compiler wasm spool", "director lane"] {
                if let Some((doctor, path)) = &peer_doctor {
                    let doctor_checks = doctor["checks"].as_array().cloned().unwrap_or_default();
                    let (status, detail) = doctor_checks
                        .iter()
                        .find(|check| check["name"].as_str() == Some(name))
                        .map(|check| {
                            (
                                match check["status"].as_str().unwrap_or("warn") {
                                    "ok" | "pass" => "pass",
                                    "fail" => "fail",
                                    _ => "warn",
                                },
                                check["detail"].as_str().unwrap_or("").to_owned(),
                            )
                        })
                        .unwrap_or((
                            "warn",
                            "peer local doctor JSON omitted this check".to_owned(),
                        ));
                    fleet_check(
                        &mut checks,
                        name,
                        status,
                        detail,
                        "verified_live",
                        &path.to_string_lossy(),
                        file_mtime_secs(path),
                        None,
                        None,
                    );
                } else {
                    fleet_check(
                        &mut checks,
                        name,
                        "warn",
                        "not live-verified over mesh: no peer local doctor JSON available; remote deployment/health facts rely on signed desired-state receipts".into(),
                        "verified_live",
                        "myceliumd PeerList only",
                        now,
                        None,
                        None,
                    );
                }
            }
        } else if device == "neo" {
            fleet_check(
                &mut checks,
                "compiler wasm spool",
                "unreachable",
                "compiler Wasm missing/unverified: Neo unreachable; no live spool evidence".into(),
                "verified_live",
                "no live peer read",
                now,
                None,
                Some(json!({"spool": "missing"})),
            );
            fleet_check(
                &mut checks,
                "director lane",
                "unreachable",
                "unreachable: director lane state unreadable".into(),
                "verified_live",
                "no live peer read",
                now,
                None,
                None,
            );
        }

        let device_status = if !reachable {
            "unreachable"
        } else if checks.iter().any(|check| check["status"] == "fail") {
            "fail"
        } else if checks.iter().any(|check| check["status"] == "warn") {
            "warn"
        } else {
            "pass"
        };
        *status_counts.entry(device_status).or_default() += 1;
        let check_counts = {
            let count = |wanted: &str| {
                checks
                    .iter()
                    .filter(|check| check["status"].as_str() == Some(wanted))
                    .count()
            };
            json!({
                "pass": count("pass"),
                "warn": count("warn"),
                "fail": count("fail"),
                "unreachable": count("unreachable"),
            })
        };
        let mut row = json!({
            "device": device,
            "status": device_status,
            "reachability": reach_state,
            "profile": device_profile,
            "profile_source": profile_source,
            "checks": checks,
            "summary": check_counts,
        });
        if let Some((peer, last_seen)) = &peer_hit {
            row["peer"] = json!({
                "origin": peer["origin"],
                "node_id": peer["hello"]["node_id"],
                "hostname": peer["hello"]["hostname"],
                "platform": peer["hello"]["platform"],
                "daemon_version": peer["hello"]["daemon_version"],
                "last_seen": last_seen,
                "last_seen_rfc3339": rfc3339(*last_seen),
                "age_seconds": now.saturating_sub(*last_seen),
                "reachable": reachable,
            });
            if !reachable {
                row["unreachable_reason"] = json!(format!(
                    "no fresh peer observation within {PEER_FRESH_SECS}s; last_seen={} age={}s",
                    rfc3339(*last_seen),
                    now.saturating_sub(*last_seen)
                ));
            }
        } else if !is_local {
            row["reachability"] = json!("unreachable");
            row["unreachable_reason"] = json!(format!(
                "no peer observation for device{}",
                peer_error
                    .as_deref()
                    .map(|error| format!(" (daemon peer view error: {error})"))
                    .unwrap_or_default()
            ));
        }
        rows.push(row);
    }

    let overall = if status_counts.get("fail").copied().unwrap_or(0) > 0 {
        "fail"
    } else if status_counts.get("warn").copied().unwrap_or(0) > 0
        || status_counts.get("unreachable").copied().unwrap_or(0) > 0
    {
        "warn"
    } else {
        "pass"
    };
    let report = json!({
        "schema": "mycelium.doctor.fleet.v1",
        "mode": "fleet",
        "read_only": true,
        "generated_at": rfc3339(now),
        "generated_at_unix": now,
        "profile": local_profile(profile_flag).0,
        "local_host": local_host,
        "receipts": {
            "path": receipts_dir.as_ref().map(|path| path.to_string_lossy().into_owned()),
            "run_id": run_id,
            "status": summary_status,
            "signed_receipt_count": receipt_count,
        },
        "cas": cas_report.as_ref().map(|report| match report {
            Ok(value) => json!({"ok": true, "value": value}),
            Err(error) => json!({"ok": false, "error": error}),
        }),
        "status": overall,
        "summary": {
            "pass": status_counts.get("pass").copied().unwrap_or(0),
            "warn": status_counts.get("warn").copied().unwrap_or(0),
            "fail": status_counts.get("fail").copied().unwrap_or(0),
            "unreachable": status_counts.get("unreachable").copied().unwrap_or(0),
        },
        "devices": rows,
    });

    if json_output {
        println!("{}", report);
    } else {
        println!(
            "Fleet doctor (read-only) {}: devices pass={} warn={} fail={} unreachable={}; receipts={} ({})",
            overall,
            report["summary"]["pass"],
            report["summary"]["warn"],
            report["summary"]["fail"],
            report["summary"]["unreachable"],
            run_id.as_deref().unwrap_or("none"),
            receipts_dir
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "no receipts directory".into())
        );
        for row in report["devices"].as_array().into_iter().flatten() {
            println!(
                "  [{}] {} profile={} reachability={}",
                row["status"].as_str().unwrap_or("?").to_ascii_uppercase(),
                row["device"].as_str().unwrap_or("?"),
                row["profile"].as_str().unwrap_or("unknown"),
                row["reachability"].as_str().unwrap_or("?")
            );
            if let Some(reason) = row["unreachable_reason"].as_str() {
                println!("    reason: {reason}");
            }
            for check in row["checks"].as_array().into_iter().flatten() {
                println!(
                    "    {:<11} {}: {} [evidence={} source={} at={}]",
                    check["status"].as_str().unwrap_or("?"),
                    check["name"].as_str().unwrap_or("?"),
                    check["detail"].as_str().unwrap_or(""),
                    check["evidence"]["kind"].as_str().unwrap_or("?"),
                    check["evidence"]["source"].as_str().unwrap_or("?"),
                    check["evidence"]["observed_at_rfc3339"].as_str().unwrap_or("?")
                );
            }
        }
    }
    let _ = std::io::stdout().flush();
    if overall == "fail" {
        std::process::exit(1);
    }
    Ok(Vec::new())
}

fn parse_rfc3339_secs(value: &str) -> Option<u64> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|time| time.unix_timestamp().max(0) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_fresh_observations() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let value = json!({"observations": [
            {"expires_at": now + 60},
            {"expires_at": now.saturating_sub(60)},
        ]});
        assert_eq!(service_count(&value), (1, 2));
    }

    #[test]
    fn profile_awareness_omits_frontdoor_only_where_expected() {
        assert!(frontdoor_expected(None));
        assert!(frontdoor_expected(Some("base")));
        assert!(frontdoor_expected(Some("edge")));
        assert!(!frontdoor_expected(Some("compute")));
        assert!(!frontdoor_expected(Some("cloud")));
        assert!(!frontdoor_expected(Some("headless-edge")));
    }

    #[test]
    fn reconcile_receipt_picks_latest_by_timestamp() {
        let receipts = vec![
            json!({"step": "reconcile", "at": "2026-12-18T09:00:00Z",
                   "status": "advisory", "fields": {"device": "pris", "package": "loamd"}}),
            json!({"step": "reconcile", "at": "2026-12-18T09:10:00Z",
                   "status": "ok", "fields": {"device": "pris", "package": "loamd", "actual_digest": "abc"}}),
            json!({"step": "artifact", "at": "2026-12-18T09:20:00Z",
                   "status": "ok", "fields": {"device": "pris", "package": "loamd"}}),
        ];
        let latest = reconcile_receipt(&receipts, "pris", "loamd").unwrap();
        assert_eq!(latest["status"], "ok");
        assert_eq!(latest["fields"]["actual_digest"], "abc");
        assert!(reconcile_receipt(&receipts, "neo", "loamd").is_none());
    }

    #[test]
    fn peer_selection_prefers_freshest_observation() {
        let peers = vec![
            json!({"origin": "old", "last_seen": 10, "hello": {"hostname": "agora-one", "node_id": "a"}}),
            json!({"origin": "new", "last_seen": 200, "hello": {"hostname": "agora-one", "node_id": "b"}}),
            json!({"origin": "studio", "last_seen": 150, "hello": {"hostname": "Averys-Mac-Studio", "node_id": "c"}}),
        ];
        let (peer, last_seen) = find_peer(&peers, "agora-one").unwrap();
        assert_eq!(last_seen, 200);
        assert_eq!(peer["origin"], "new");
        assert!(find_peer(&peers, "studio").is_some());
        assert!(find_peer(&peers, "neo").is_none());
    }

    #[test]
    fn rfc3339_and_unix_round_trip() {
        let at = 1797615204;
        let text = rfc3339(at);
        assert_eq!(parse_rfc3339_secs(&text), Some(at));
    }
}

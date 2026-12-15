//! `mycelium iroh-tun`: what the tunnel is doing, and the one file that enables
//! it.
//!
//! Status comes from the daemon, never from this process. The daemon owns the
//! child, the key and the published observation; a second opinion computed here
//! would be a second source of truth, and the whole point of moving registration
//! into the daemon was to have exactly one.

use myceliumd::client::ClientError;
use myceliumd::iroh_tun::{self, Config, Paths};
use myceliumd::protocol::Request;
use serde_json::Value;

pub async fn run(args: &[String]) -> Result<Vec<String>, String> {
    // `mycelium iroh-tun` with no subcommand means `status`; slicing `args[1..]`
    // on an empty vector is what made the bare command panic instead of
    // answering, so the tail is taken as a slice‑or‑empty once here.
    let rest = args.get(1..).unwrap_or(&[]);
    match args.first().map(String::as_str).unwrap_or("status") {
        "status" => status(rest).await,
        "restart" => restart(rest).await,
        "connect" => set_enabled(true, rest).await,
        "disconnect" => set_enabled(false, rest).await,
        "config" => config(rest).await,
        "address" => address(rest).await,
        "install" | "repair" | "uninstall" => service(&args[0], rest),
        other => Err(format!(
            "unknown iroh-tun action `{other}`; try `status`, `config` or `address`"
        )),
    }
}

/// Install, repair or remove the privileged tunnel service.
fn service(action: &str, args: &[String]) -> Result<Vec<String>, String> {
    crate::iroh_tun_service::run(action, args)
}

/// The overlay address this node owns, derived from its identity.
///
/// The installer needs it before any interface exists (it is what the tunnel
/// assigns), so it must come from identity alone and not from the kernel.
async fn address(args: &[String]) -> Result<Vec<String>, String> {
    let json = args.iter().any(|argument| argument == "--json");
    if let Some(other) = args.iter().find(|argument| argument.as_str() != "--json") {
        return Err(format!("unknown iroh-tun address argument `{other}`"));
    }
    let mut client = crate::connect().await.map_err(access)?;
    let value = client.call(&Request::IrohTunStatus).await.map_err(access)?;
    let node = value["node"].as_str().unwrap_or_default();
    let address = mycelium_dns_policy::addresses::overlay_address(node)
        .ok_or("the daemon did not report a node identity")?;
    if json {
        return Ok(vec![
            serde_json::json!({"address": format!("{address}/128"), "node": node}).to_string(),
        ]);
    }
    Ok(vec![format!("{address}/128")])
}

/// Canonical toggle intent used by the tray: restart the daemon-owned tunnel
/// through the existing RPC, never by spawning a second manager.
async fn restart(args: &[String]) -> Result<Vec<String>, String> {
    let json = args.iter().any(|argument| argument == "--json");
    if !args.iter().any(|argument| argument == "--write") {
        return Err("iroh-tun restart needs --write".into());
    }
    if let Some(other) = args
        .iter()
        .find(|argument| argument.as_str() != "--json" && argument.as_str() != "--write")
    {
        return Err(format!("unknown iroh-tun restart argument `{other}`"));
    }
    let mut client = crate::connect().await.map_err(access)?;
    let value = client
        .call(&Request::IrohTunRestart { write: true })
        .await
        .map_err(access)?;
    if json {
        return Ok(vec![value.to_string()]);
    }
    Ok(render(&value))
}

/// Explicit user intent through the existing config + daemon RPC path. This
/// does not spawn a manager, and an update never calls it.
async fn set_enabled(enabled: bool, args: &[String]) -> Result<Vec<String>, String> {
    if !args.iter().any(|argument| argument == "--write") {
        return Err(format!(
            "iroh-tun {} needs --write",
            if enabled { "connect" } else { "disconnect" }
        ));
    }
    if let Some(other) = args.iter().find(|argument| argument.as_str() != "--write") {
        return Err(format!("unknown iroh-tun toggle argument `{other}`"));
    }
    let mut lines = config(&[
        "--enabled".into(),
        if enabled { "true" } else { "false" }.into(),
        "--write".into(),
    ])
    .await?;
    lines.extend(restart(&["--write".into()]).await?);
    Ok(lines)
}

async fn status(args: &[String]) -> Result<Vec<String>, String> {
    let json = args.iter().any(|argument| argument == "--json");
    if let Some(other) = args.iter().find(|argument| argument.as_str() != "--json") {
        return Err(format!("unknown iroh-tun status argument `{other}`"));
    }
    let mut client = crate::connect().await.map_err(access)?;
    let value = client.call(&Request::IrohTunStatus).await.map_err(access)?;
    if json {
        return Ok(vec![value.to_string()]);
    }
    Ok(render(&value))
}

fn render(value: &Value) -> Vec<String> {
    let flag = |key: &str| value[key].as_bool().unwrap_or(false);
    let text = |key: &str| value[key].as_str().unwrap_or("-").to_owned();
    let mut lines = Vec::new();
    if let Some(error) = value["config_error"].as_str() {
        lines.push(format!("iroh-tun: config error: {error}"));
    }
    if !flag("enabled") {
        lines.push(format!("iroh-tun: not configured ({})", text("config")));
        lines.push(
            "  enable it with: mycelium iroh-tun config --tun utun220 --overlay <cidr> --write"
                .into(),
        );
        return lines;
    }
    lines.push(format!(
        "iroh-tun: {} on {} mtu {}",
        if flag("running") {
            "running"
        } else {
            "not running"
        },
        text("tun"),
        value["mtu"].as_u64().unwrap_or(0)
    ));
    lines.push(format!(
        "  identity  {} ({})",
        value["endpoint_id"]
            .as_str()
            .map(short_id)
            .unwrap_or_else(|| "no key yet".into()),
        if flag("publishing") {
            "publishing iroh-tun"
        } else {
            "not publishing"
        }
    ));
    let overlay = value["overlay"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    lines.push(format!(
        "  overlay   {}",
        if overlay.is_empty() {
            "none: this node reaches the overlay but nothing can reach it".into()
        } else {
            overlay
        }
    ));
    let learned = value["peer_routes"].as_u64().map_or_else(
        || value["routes"].as_array().map(Vec::len).unwrap_or(0),
        |count| count as usize,
    );
    let self_routes = value["self_routes"].as_u64().unwrap_or(0);
    let installed = value["kernel_routes"].as_array().map(Vec::len).unwrap_or(0);
    lines.push(format!(
        "  routes    {learned} peer prefix(es) learned, {installed} in the kernel, {} refresh failure(s), status {}s old",
        value["refresh_failures"].as_u64().unwrap_or(0),
        value["status_age_secs"]
            .as_u64()
            .map(|age| age.to_string())
            .unwrap_or_else(|| "never".into())
    ));
    if self_routes > 0 {
        // The child learned the prefix this node answers for. It is a route to
        // itself, so it is not a peer; saying "learned" here was how a
        // single-member overlay looked healthy.
        lines.push(format!(
            "  self      {self_routes} route(s) point at this node's own endpoint; not peers"
        ));
    }
    if let Some(error) = value["kernel_error"].as_str() {
        lines.push(format!("  route error {error}"));
    }
    if flag("external") {
        lines.push("  owner     external privileged service (root)".into());
    }
    if let Some(pid) = value["pid"].as_u64() {
        lines.push(format!(
            "  process   pid {pid}, {} restart(s)",
            value["restarts"]
        ));
    }
    if let Some(error) = value["last_error"].as_str() {
        lines.push(format!("  error     {error}"));
    }
    lines.push(format!("  log       {}", text("log")));
    lines
}

/// The first eight characters identify an endpoint in conversation; the full id
/// is one `--json` away.
fn short_id(id: &str) -> String {
    id.chars().take(8).collect::<String>() + "…"
}

async fn config(args: &[String]) -> Result<Vec<String>, String> {
    let mut config = read_config()?;
    let mut write = false;
    let mut overlay: Option<Vec<String>> = None;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        match argument {
            "--write" => write = true,
            "--enabled" => {
                let value = value_of(args, &mut index, argument)?;
                config.enabled = value
                    .parse::<bool>()
                    .map_err(|_| "--enabled takes true or false".to_owned())?;
            }
            "--tun" => config.tun = Some(value_of(args, &mut index, argument)?),
            "--mtu" => {
                config.mtu = value_of(args, &mut index, argument)?
                    .parse()
                    .map_err(|_| "--mtu takes a number".to_owned())?;
            }
            "--refresh-secs" => {
                config.refresh_secs = value_of(args, &mut index, argument)?
                    .parse()
                    .map_err(|_| "--refresh-secs takes a number".to_owned())?;
            }
            "--listen" => config.listen = Some(value_of(args, &mut index, argument)?),
            "--status" => config.status = Some(value_of(args, &mut index, argument)?.into()),
            "--external" => {
                config.external = value_of(args, &mut index, argument)?
                    .parse::<bool>()
                    .map_err(|_| "--external takes true or false".to_owned())?;
            }
            "--binary" => config.binary = Some(value_of(args, &mut index, argument)?.into()),
            "--mycelium-binary" => {
                config.mycelium_binary = Some(value_of(args, &mut index, argument)?.into())
            }
            "--overlay" => {
                overlay
                    .get_or_insert_with(Vec::new)
                    .push(value_of(args, &mut index, argument)?);
            }
            other => return Err(format!("unknown iroh-tun config argument `{other}`")),
        }
        index += 1;
    }
    if let Some(overlay) = overlay {
        config.overlay = overlay;
    }
    let config = config.validate()?;
    let path = Paths::under(&myceliumd::home_dir()).config;
    let rendered = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    if !write {
        return Ok(vec![
            format!("{}", path.display()),
            rendered,
            "(plan only; add --write to install it)".into(),
        ]);
    }
    write_config(&path, &rendered)?;
    Ok(vec![
        format!("wrote {}", path.display()),
        rendered,
        format!(
            "myceliumd picks this up within {}s; `mycelium iroh-tun status` follows the tunnel",
            iroh_tun::tick_interval().as_secs()
        ),
    ])
}

fn value_of(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn read_config() -> Result<Config, String> {
    read_config_at(&Paths::under(&myceliumd::home_dir()).config)
}

fn read_config_at(path: &std::path::Path) -> Result<Config, String> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => {
            // An empty/corrupt known config used to make `config --write`
            // impossible: read failed before the repair could be written. An
            // empty file is treated as "no config" so the operator can repair
            // it with an explicit --write.
            Ok(Config::default())
        }
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(format!("read {}: {error}", path.display())),
    }
}

/// Atomic, because a half-written config is an operator intent the daemon would
/// have to guess at.
fn write_config(path: &std::path::Path, rendered: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)
        .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    file.write_all(format!("{rendered}\n").as_bytes())
        .map_err(|error| format!("write {}: {error}", temporary.display()))?;
    file.sync_all()
        .map_err(|error| format!("sync {}: {error}", temporary.display()))?;
    drop(file);
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("install {}: {error}", path.display()))?;
    if let Some(parent) = path.parent() {
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

fn access(error: ClientError) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_tunnel_says_how_to_enable_it() {
        let value = serde_json::json!({
            "enabled": false,
            "config": "/home/x/.mycelium/iroh-tun.json"
        });
        let lines = render(&value);
        assert!(lines[0].contains("not configured"));
        assert!(lines[1].contains("--write"));
    }

    #[test]
    fn a_running_tunnel_shows_identity_and_what_it_claims() {
        let value = serde_json::json!({
            "enabled": true,
            "running": true,
            "publishing": true,
            "tun": "utun220",
            "mtu": 1280,
            "endpoint_id": "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e",
            "overlay": ["10.42.0.0/24"],
            "routes": [{"prefix": "10.9.0.0/24", "peer": "aa"}],
            "refresh_failures": 0,
            "status_age_secs": 3,
            "pid": 42,
            "restarts": 1,
            "log": "/home/x/.mycelium/iroh-tun.log"
        });
        let lines = render(&value).join("\n");
        assert!(lines.contains("running on utun220 mtu 1280"), "{lines}");
        assert!(lines.contains("295ca41d…"), "{lines}");
        assert!(lines.contains("publishing iroh-tun"), "{lines}");
        assert!(lines.contains("10.42.0.0/24"), "{lines}");
        assert!(lines.contains("1 peer prefix(es) learned"), "{lines}");
    }

    #[test]
    fn a_route_to_this_node_is_not_reported_as_a_peer() {
        let endpoint = "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e";
        let value = serde_json::json!({
            "enabled": true,
            "running": true,
            "publishing": true,
            "tun": "mycelium0",
            "mtu": 1280,
            "endpoint_id": endpoint,
            "overlay": ["fd7a:115c:a1f0:0:5aab:28ee:ebe3:a67f/128"],
            "routes": [{"prefix": "fd7a:115c:a1f0:0:5aab:28ee:ebe3:a67f/128", "peer": endpoint}],
            "peer_routes": 0,
            "self_routes": 1,
            "refresh_failures": 0,
            "status_age_secs": 7,
        });
        let lines = render(&value).join("\n");
        assert!(lines.contains("0 peer prefix(es) learned"), "{lines}");
        assert!(
            lines.contains("point at this node's own endpoint"),
            "{lines}"
        );
    }

    #[test]
    fn an_empty_known_config_can_be_repaired_with_write() {
        let dir = std::env::temp_dir().join(format!("iroh-config-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("iroh-tun.json");
        std::fs::write(&path, b"").unwrap();
        let config = read_config_at(&path).expect("empty config is treated as unset");
        assert!(config.tun.is_none());
        let mut repaired = config;
        repaired.tun = Some("mycelium0".into());
        repaired.overlay = vec!["fd7a::1/128".into()];
        let repaired = repaired.validate().unwrap();
        let rendered = serde_json::to_string_pretty(&repaired).unwrap();
        write_config(&path, &rendered).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!bytes.is_empty());
        assert!(serde_json::from_slice::<Config>(&bytes).is_ok());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_empty_overlay_is_reported_as_a_one_way_overlay() {
        let value = serde_json::json!({
            "enabled": true,
            "running": true,
            "publishing": true,
            "tun": "utun220",
            "mtu": 1280,
            "endpoint_id": "295ca41d4e6e4b0f8d5b1c2f9a7e3d6c8b4a2f1e0d9c7b6a5f4e3d2c1b0a9f8e",
            "overlay": [],
            "routes": [],
            "status_age_secs": 1,
            "log": "/tmp/log"
        });
        assert!(render(&value).join("\n").contains("nothing can reach it"));
    }
}

use serde::{Deserialize, Serialize};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Route {
    pub name: String,
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Upstream candidates in the order the operator wrote them. Accepts one
    /// URL or a list; loopback entries are always tried before discovered peers
    /// and before public fallbacks. Omit for a discovery-only route.
    #[serde(default, rename = "upstream", deserialize_with = "one_or_many")]
    pub upstreams: Vec<String>,
    /// Mycelium service kind used for remote candidates, e.g. `ai`.
    #[serde(default)]
    pub service_kind: Option<String>,
    /// Preserve the caller's Host header when forwarding. Needed by a Spore
    /// whose own HTTP surface enforces its declared `*.myc` host and cannot
    /// accept the upstream authority. Opt-in per configured route.
    #[serde(default)]
    pub preserve_host: bool,
    /// Environment variable holding the bearer token for remote candidates.
    /// The caller's local token is never forwarded to a discovered peer.
    #[serde(default)]
    pub remote_token_env: Option<String>,
    /// File holding the bearer token for remote candidates. Use this when the
    /// service manager cannot pass an environment file (launchd).
    #[serde(default)]
    pub remote_token_file: Option<PathBuf>,
    /// Optional loopback HTTP CONNECT proxy used for this route only. This is
    /// how a normal frontdoor route can use the existing myceliumd
    /// `mycelium/service/1` stream without exposing SOCKS to the browser.
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub priority: i32,
}

impl Route {
    pub fn upstream_urls(&self) -> impl Iterator<Item = reqwest::Url> + '_ {
        self.upstreams
            .iter()
            .filter_map(|value| reqwest::Url::parse(value).ok())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct MeteringConfig {
    /// Ask streaming OpenAI-compatible upstreams to close with a usage event.
    /// Without it a stream reports generated text but no token counts.
    pub stream_usage: bool,
}

impl Default for MeteringConfig {
    fn default() -> Self {
        Self { stream_usage: true }
    }
}

/// The built-in dashboard. It is served by the frontdoor itself, so `home.myc`
/// no longer needs a discovered `home` service (or the old soil-home launcher).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct DashboardConfig {
    pub hosts: Vec<String>,
}

fn default_dashboard_hosts() -> Vec<String> {
    vec!["home.myc".into()]
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            hosts: default_dashboard_hosts(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FrontdoorConfig {
    #[serde(default)]
    pub routes: Vec<Route>,
    #[serde(default)]
    pub default_route: Option<String>,
    #[serde(default)]
    pub dashboard: DashboardConfig,
    /// Binary used to read `node status` and `services` from myceliumd.
    /// Required when any route uses `service_kind`.
    #[serde(default)]
    pub mycelium_bin: Option<PathBuf>,
    #[serde(default = "default_service_refresh_secs")]
    pub service_refresh_secs: u64,
    #[serde(default)]
    pub metering: MeteringConfig,
}

fn one_or_many<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::One(url) => vec![url],
        OneOrMany::Many(urls) => urls,
    })
}

fn default_service_refresh_secs() -> u64 {
    15
}

impl Default for FrontdoorConfig {
    fn default() -> Self {
        Self {
            routes: Vec::new(),
            default_route: None,
            dashboard: DashboardConfig::default(),
            mycelium_bin: None,
            service_refresh_secs: default_service_refresh_secs(),
            metering: MeteringConfig::default(),
        }
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Io(std::io::Error),
    Parse(serde_json::Error),
    Validation(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "read config: {error}"),
            Self::Parse(error) => write!(f, "parse config: {error}"),
            Self::Validation(message) => write!(f, "invalid config: {message}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl FrontdoorConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let bytes = fs::read(path).map_err(ConfigError::Io)?;
        let config = serde_json::from_slice::<Self>(&bytes).map_err(ConfigError::Parse)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        // Discovery can be the only source of routes. A static route still
        // validates below; an empty table is valid only when a catalog exists
        // to derive names from.
        if self.routes.is_empty() && self.mycelium_bin.is_none() {
            return Err(ConfigError::Validation("no routes configured".into()));
        }
        if !(5..=3600).contains(&self.service_refresh_secs) {
            return Err(ConfigError::Validation(
                "service_refresh_secs must be between 5 and 3600".into(),
            ));
        }
        let mut names = std::collections::HashSet::new();
        let mut needs_discovery = false;
        for route in &self.routes {
            if route.name.trim().is_empty() {
                return Err(ConfigError::Validation("route name is empty".into()));
            }
            if !names.insert(route.name.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "duplicate route name `{}`",
                    route.name
                )));
            }
            if route.hosts.is_empty() {
                return Err(ConfigError::Validation(format!(
                    "route `{}` has no hosts",
                    route.name
                )));
            }
            if route.hosts.iter().any(|host| host.trim().is_empty()) {
                return Err(ConfigError::Validation(format!(
                    "route `{}` has an empty host pattern",
                    route.name
                )));
            }
            if route.upstreams.len() > 8 {
                return Err(ConfigError::Validation(format!(
                    "route `{}` has more than 8 upstreams",
                    route.name
                )));
            }
            if route.upstreams.is_empty() && route.service_kind.is_none() {
                return Err(ConfigError::Validation(format!(
                    "route `{}` needs upstream or service_kind",
                    route.name
                )));
            }
            for upstream in &route.upstreams {
                if !upstream.starts_with("http://") && !upstream.starts_with("https://") {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` upstream must be an http(s) URL",
                        route.name
                    )));
                }
                if reqwest::Url::parse(upstream).is_err() {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` has an invalid upstream URL",
                        route.name
                    )));
                }
            }
            if let Some(proxy) = &route.proxy {
                let url = reqwest::Url::parse(proxy).map_err(|_| {
                    ConfigError::Validation(format!(
                        "route `{}` has an invalid proxy URL",
                        route.name
                    ))
                })?;
                if url.scheme() != "http" {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` proxy must be an http:// loopback URL",
                        route.name
                    )));
                }
                if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` proxy must not have a path, query or fragment",
                        route.name
                    )));
                }
                let host = url.host_str().ok_or_else(|| {
                    ConfigError::Validation(format!("route `{}` proxy has no host", route.name))
                })?;
                let loopback = host.eq_ignore_ascii_case("localhost")
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|address| address.is_loopback());
                if !loopback {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` proxy must be loopback",
                        route.name
                    )));
                }
                if url.port().is_none() {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` proxy must name a port",
                        route.name
                    )));
                }
            }
            if let Some(kind) = &route.service_kind {
                if kind.is_empty()
                    || kind.len() > 128
                    || !kind.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || byte == b'-'
                            || byte == b'_'
                    })
                {
                    return Err(ConfigError::Validation(format!(
                        "route `{}` has an invalid service_kind",
                        route.name
                    )));
                }
                needs_discovery = true;
            }
            if route
                .remote_token_env
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
            {
                return Err(ConfigError::Validation(format!(
                    "route `{}` has an empty remote_token_env",
                    route.name
                )));
            }
            if route.remote_token_env.is_some() && route.remote_token_file.is_some() {
                return Err(ConfigError::Validation(format!(
                    "route `{}` sets both remote_token_env and remote_token_file",
                    route.name
                )));
            }
        }
        if needs_discovery && self.mycelium_bin.is_none() {
            return Err(ConfigError::Validation(
                "mycelium_bin is required when a route uses service_kind".into(),
            ));
        }
        if let Some(default) = &self.default_route {
            if !names.contains(default.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "default_route `{default}` does not name a configured route"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn route_proxy_must_be_loopback_http_with_port() {
        let mut route = Route {
            name: "notebooks".into(),
            hosts: vec!["notebooks.myc".into()],
            upstreams: vec!["https://notebooks.myc".into()],
            service_kind: None,
            preserve_host: true,
            remote_token_env: None,
            remote_token_file: None,
            proxy: Some("http://127.0.0.1:1080".into()),
            priority: 0,
        };
        assert!(FrontdoorConfig {
            routes: vec![route.clone()],
            ..FrontdoorConfig::default()
        }
        .validate()
        .is_ok());
        route.proxy = Some("http://192.168.2.1:1080".into());
        assert!(FrontdoorConfig {
            routes: vec![route.clone()],
            ..FrontdoorConfig::default()
        }
        .validate()
        .is_err());
        route.proxy = Some("socks5://127.0.0.1:1080".into());
        assert!(FrontdoorConfig {
            routes: vec![route],
            ..FrontdoorConfig::default()
        }
        .validate()
        .is_err());
    }

    use super::*;

    fn config(json: &str) -> FrontdoorConfig {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn config_ignores_unknown_fields() {
        let config = config(
            r#"{
                "routes": [{
                    "name": "default",
                    "hosts": ["*"],
                    "upstream": "http://127.0.0.1:4000"
                }],
                "extra": 1
            }"#,
        );
        assert_eq!(config.routes.len(), 1);
    }

    #[test]
    fn rejects_unknown_default_route() {
        let config = config(
            r#"{
                "routes": [{
                    "name": "default",
                    "hosts": ["*"],
                    "upstream": "http://127.0.0.1:4000"
                }],
                "default_route": "missing"
            }"#,
        );
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_non_http_upstream() {
        let config = config(
            r#"{
                "routes": [{
                    "name": "default",
                    "hosts": ["*"],
                    "upstream": "file:///tmp/socket"
                }]
            }"#,
        );
        assert!(config.validate().is_err());
    }

    #[test]
    fn discovery_route_requires_mycelium_bin() {
        let invalid = config(
            r#"{
                "routes": [{
                    "name": "ai",
                    "hosts": ["ai.myc"],
                    "service_kind": "ai"
                }]
            }"#,
        );
        assert!(invalid.validate().is_err());

        let valid = config(
            r#"{
                "mycelium_bin": "/Users/example/.local/bin/mycelium",
                "routes": [{
                    "name": "ai",
                    "hosts": ["ai.myc"],
                    "service_kind": "ai"
                }]
            }"#,
        );
        assert!(valid.validate().is_ok());
    }

    #[test]
    fn discovery_can_be_the_only_route_source() {
        let discovery_only = config(
            r#"{
                "mycelium_bin": "/Users/example/.local/bin/mycelium",
                "routes": []
            }"#,
        );
        assert!(discovery_only.validate().is_ok());
        let static_only = config(r#"{"routes": []}"#);
        assert!(static_only.validate().is_err());
    }

    #[test]
    fn route_needs_a_source() {
        let config = config(
            r#"{
                "routes": [{
                    "name": "empty",
                    "hosts": ["empty.myc"]
                }]
            }"#,
        );
        assert!(config.validate().is_err());
    }

    #[test]
    fn upstream_accepts_one_url_or_a_fallback_list() {
        let single = config(
            r#"{
                "routes": [{
                    "name": "ai",
                    "hosts": ["ai.myc"],
                    "upstream": "http://127.0.0.1:4000"
                }]
            }"#,
        );
        assert!(single.validate().is_ok());
        assert_eq!(single.routes[0].upstreams, vec!["http://127.0.0.1:4000"]);

        let many = config(
            r#"{
                "routes": [{
                    "name": "ai",
                    "hosts": ["ai.myc"],
                    "upstream": ["http://127.0.0.1:4000", "https://ai.fpl.dev"]
                }]
            }"#,
        );
        assert!(many.validate().is_ok());
        assert_eq!(many.routes[0].upstreams.len(), 2);
        assert_eq!(
            many.routes[0]
                .upstream_urls()
                .map(|url| url.to_string())
                .collect::<Vec<_>>(),
            vec!["http://127.0.0.1:4000/", "https://ai.fpl.dev/"]
        );
    }

    #[test]
    fn a_route_cannot_carry_two_remote_credentials() {
        let config = config(
            r#"{
                "routes": [{
                    "name": "ai",
                    "hosts": ["ai.myc"],
                    "upstream": ["http://127.0.0.1:4000", "https://ai.fpl.dev"],
                    "remote_token_env": "MYCELIUM_AI_TOKEN",
                    "remote_token_file": "/run/secrets/ai-token"
                }]
            }"#,
        );
        assert!(config.validate().is_err());
    }

    #[test]
    fn metering_is_on_unless_turned_off() {
        let enabled = config(r#"{"routes": []}"#);
        assert!(enabled.metering.stream_usage);
        let disabled = config(r#"{"routes": [], "metering": {"stream_usage": false}}"#);
        assert!(!disabled.metering.stream_usage);
    }
}

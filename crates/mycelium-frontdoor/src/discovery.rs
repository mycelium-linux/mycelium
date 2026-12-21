use fpl_resource_observation::ServiceCatalog;
use mycelium_dns_policy::service_names::claimed_services;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::process::Command;

const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
/// A cold catalog takes about ten seconds while the daemon merges peer
/// topology, so the bound has to clear that without trusting a hung call.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub url: reqwest::Url,
    pub local: bool,
    pub node: Option<String>,
    pub expires_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ServiceIndex {
    local_node: Option<String>,
    by_kind: BTreeMap<String, Vec<Candidate>>,
    /// Names claimed by a fresh lease, mapped to the service kind that answers
    /// them. This is the host table the frontdoor derives instead of asking every
    /// node to keep a hand-edited route file.
    hosts: BTreeMap<String, String>,
    /// Durable-storage observations, projected from the same lease catalog. The
    /// frontdoor serves these on its existing metrics endpoint; this is a view,
    /// not a second capability or capacity registry.
    storage: Vec<StorageMetric>,
}

/// One storage lease, in the shape the existing metrics endpoint renders.
///
/// The field names mirror the durable-storage policy's capability record, but
/// the values arrive as ordinary lease attributes. Nothing here selects a
/// placement or changes a storage policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageMetric {
    pub service_id: String,
    pub node: String,
    pub site: String,
    pub kind: String,
    pub failure_domain: String,
    pub health: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub reserved_bytes: u64,
    pub mounted_identity: Option<String>,
    pub last_scrub_ms: Option<i64>,
    pub pin_eligible: bool,
}

impl StorageMetric {
    pub fn headroom_bytes(&self) -> u64 {
        self.free_bytes.saturating_sub(self.reserved_bytes)
    }
}

impl ServiceIndex {
    pub fn local_node(&self) -> Option<&str> {
        self.local_node.as_deref()
    }

    pub fn candidates(&self, kind: &str) -> &[Candidate] {
        self.by_kind.get(kind).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn hosts(&self) -> &BTreeMap<String, String> {
        &self.hosts
    }

    pub fn storage(&self) -> &[StorageMetric] {
        &self.storage
    }

    pub fn len(&self) -> usize {
        self.by_kind.values().map(Vec::len).sum()
    }

    /// Read the local node identity and the authenticated service catalog from
    /// the running myceliumd. This is intentionally the same CLI surface the
    /// DNS resolver uses, so the frontdoor and resolver see one catalog.
    pub async fn load(bin: &Path) -> Result<Self, String> {
        let status = run_json(bin, &["node", "status", "--json"]).await?;
        let local_node = status
            .pointer("/node/hello/node_id")
            .and_then(serde_json::Value::as_str)
            .filter(|node| !node.is_empty())
            .ok_or("mycelium node status has no node_id")?
            .to_owned();
        let catalog = run_json(bin, &["services", "--json"]).await?;
        Self::from_catalog(&local_node, &catalog, now())
    }

    /// Build the index from one catalog. Names come from the shared rule in
    /// `mycelium-dns-policy`, so a route can never answer to a name the resolver
    /// would not publish.
    pub(crate) fn from_catalog(
        local_node: &str,
        catalog: &serde_json::Value,
        now: u64,
    ) -> Result<Self, String> {
        let catalog = serde_json::from_value::<ServiceCatalog>(catalog.clone())
            .map_err(|error| format!("bad service catalog: {error}"))?;
        let mut hosts = BTreeMap::new();
        // Names arrive already composed by the zone that published them, so a
        // route and a DNS record cannot disagree about what a service answers to.
        for claim in claimed_services(&catalog, now)? {
            for name in claim.names {
                hosts.insert(name, claim.kind.clone());
            }
        }
        let mut by_kind: BTreeMap<String, Vec<Candidate>> = BTreeMap::new();
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        let mut storage = Vec::new();
        let mut storage_seen = BTreeSet::new();
        for observation in &catalog.observations {
            let kind = observation.value.kind.as_str();
            if kind.is_empty() || observation.expires_at <= now {
                continue;
            }
            if let Some(metric) = storage_metric(observation) {
                if storage_seen.insert(metric.service_id.clone()) {
                    storage.push(metric);
                }
            }
            let observer = Some(observation.provenance.observer.as_str());
            let node = observation
                .value
                .attributes
                .get("node_id")
                .map(String::as_str)
                .or(observer);
            let local = node == Some(local_node) || observer == Some(local_node);
            for endpoint in &observation.value.endpoints {
                let Ok(url) = reqwest::Url::parse(endpoint) else {
                    continue;
                };
                if !matches!(url.scheme(), "http" | "https")
                    || url.username() != ""
                    || url.password().is_some()
                    || url.host_str().is_none()
                {
                    continue;
                }
                // A remote lease may expose its loopback hint, but that address
                // belongs to the remote node. Only the local owner may use it.
                if !local && is_loopback(&url) {
                    continue;
                }
                let key = (kind.to_owned(), url.to_string());
                if !seen.insert(key) {
                    continue;
                }
                by_kind.entry(kind.to_owned()).or_default().push(Candidate {
                    url,
                    local,
                    node: node.map(str::to_owned),
                    expires_at: observation.expires_at,
                });
            }
        }
        for candidates in by_kind.values_mut() {
            // Local endpoints first, then a stable URL order. The resolver does
            // not choose ports; the frontdoor only reorders explicit hints.
            candidates.sort_by(|left, right| {
                right
                    .local
                    .cmp(&left.local)
                    .then_with(|| left.url.as_str().cmp(right.url.as_str()))
            });
        }
        storage.sort_by(|left, right| left.service_id.cmp(&right.service_id));
        Ok(Self {
            local_node: Some(local_node.to_owned()),
            by_kind,
            hosts,
            storage,
        })
    }
}

/// A storage lease must opt into the existing metrics capability and carry the
/// capacity fields it claims. A malformed or partial record is omitted rather
/// than rendered with a made-up zero.
fn storage_metric(
    observation: &fpl_resource_observation::ServiceObservation,
) -> Option<StorageMetric> {
    let attributes = &observation.value.attributes;
    let capabilities = attributes.get("capabilities")?;
    if !capabilities
        .split_whitespace()
        .any(|capability| capability == "soil:metrics")
    {
        return None;
    }
    let kind = attributes.get("storage_kind")?.to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "nas" | "raid" | "local_disk" | "object_store"
    ) {
        return None;
    }
    let health = attributes.get("storage_health")?.to_ascii_lowercase();
    if !matches!(health.as_str(), "healthy" | "degraded" | "full" | "offline") {
        return None;
    }
    let site = attributes.get("storage_site")?.clone();
    let failure_domain = attributes.get("storage_failure_domain")?.clone();
    let total_bytes = attributes.get("storage_total_bytes")?.parse::<u64>().ok()?;
    let free_bytes = attributes.get("storage_free_bytes")?.parse::<u64>().ok()?;
    let reserved_bytes = attributes
        .get("storage_reserved_bytes")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    if total_bytes == 0 || free_bytes > total_bytes || reserved_bytes > total_bytes {
        return None;
    }
    let pin_eligible = attributes
        .get("storage_pin_eligible")
        .is_some_and(|value| value == "true" || value == "1");
    let last_scrub_ms = attributes
        .get("storage_last_scrub_ms")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0);
    Some(StorageMetric {
        service_id: observation.service_id.0.clone(),
        node: attributes
            .get("node_id")
            .cloned()
            .unwrap_or_else(|| observation.provenance.observer.clone()),
        site,
        kind,
        failure_domain,
        health,
        total_bytes,
        free_bytes,
        reserved_bytes,
        mounted_identity: attributes.get("storage_mounted_identity").cloned(),
        last_scrub_ms,
        pin_eligible,
    })
}

pub(crate) fn is_loopback(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    })
}

async fn run_json(bin: &Path, args: &[&str]) -> Result<serde_json::Value, String> {
    let mut command = Command::new(bin);
    command.args(args).kill_on_drop(true);
    let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("{} timed out", bin.display()))?
        .map_err(|error| format!("run {}: {error}", bin.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} {} exited {}",
            bin.display(),
            args.join(" "),
            output.status
        ));
    }
    if output.stdout.len() > MAX_OUTPUT_BYTES {
        return Err(format!("{} output exceeded bound", bin.display()));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("parse {} output: {error}", bin.display()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::ServiceIndex;
    use serde_json::json;

    fn observation(
        id: &str,
        provider: &str,
        observer: &str,
        node: &str,
        expires_at: u64,
        names: serde_json::Value,
        endpoints: serde_json::Value,
    ) -> serde_json::Value {
        json!({
            "schema_version": 1,
            "service_id": format!("service/{id}"),
            "observed_at": 100,
            "expires_at": expires_at,
            "provenance": {"provider": provider, "observer": observer},
            "confidence": "strong",
            "value": {
                "kind": "ai",
                "names": names,
                "endpoints": endpoints,
                "attributes": {"node_id": node}
            }
        })
    }

    fn catalog() -> serde_json::Value {
        json!({
            "schema_version": 1,
            "observations": [
                observation(
                    "local",
                    "mdns",
                    "local-node",
                    "local-node",
                    200,
                    json!([]),
                    json!(["http://127.0.0.1:4001"]),
                ),
                observation(
                    "remote",
                    "mdns",
                    "remote-node",
                    "remote-node",
                    200,
                    json!([]),
                    json!(["http://10.253.0.9:4001", "http://127.0.0.1:4001"]),
                ),
                observation(
                    "stale",
                    "mdns",
                    "local-node",
                    "local-node",
                    100,
                    json!([]),
                    json!(["http://127.0.0.1:4999"]),
                ),
            ]
        })
    }

    #[test]
    fn keeps_local_loopback_and_drops_remote_loopback() {
        let index = ServiceIndex::from_catalog("local-node", &catalog(), 150).unwrap();
        let candidates = index.candidates("ai");
        assert_eq!(candidates.len(), 2);
        assert!(candidates[0].local);
        assert_eq!(candidates[0].url.as_str(), "http://127.0.0.1:4001/");
        assert!(!candidates[1].local);
        assert_eq!(candidates[1].url.as_str(), "http://10.253.0.9:4001/");
    }

    #[test]
    fn expires_stale_leases() {
        let index = ServiceIndex::from_catalog("local-node", &catalog(), 201).unwrap();
        assert!(index.candidates("ai").is_empty());
    }

    #[test]
    fn a_name_needs_a_fresh_application_lease() {
        let application = json!({
            "schema_version": 1,
            "observations": [observation(
                "local",
                "mycelium-application-owner-lease",
                "local-node",
                "local-node",
                200,
                json!(["ai.myc"]),
                json!(["http://127.0.0.1:4001"]),
            )]
        });
        let index = ServiceIndex::from_catalog("local-node", &application, 150).unwrap();
        assert_eq!(index.hosts().get("ai.myc").map(String::as_str), Some("ai"));

        // A scanned listener that publishes the same name is not an owner claim.
        let scanned = json!({
            "schema_version": 1,
            "observations": [observation(
                "local",
                "mdns",
                "local-node",
                "local-node",
                200,
                json!(["ai.myc"]),
                json!(["http://127.0.0.1:4001"]),
            )]
        });
        let index = ServiceIndex::from_catalog("local-node", &scanned, 150).unwrap();
        assert!(index.hosts().is_empty());

        // Neither is an expired one.
        let index = ServiceIndex::from_catalog("local-node", &application, 200).unwrap();
        assert!(index.hosts().is_empty());
    }

    #[test]
    fn an_http_endpoint_over_iroh_tun_is_an_ordinary_mesh_candidate() {
        let catalog = json!({
            "schema_version": 1,
            "observations": [observation(
                "overlay",
                "mycelium-application-owner-lease",
                "local-node",
                "local-node",
                200,
                json!(["health-smoke.myc"]),
                json!(["http://[fd7a:115c:a1e0::1234]:9100"]),
            )]
        });
        let index = ServiceIndex::from_catalog("local-node", &catalog, 150).unwrap();
        let candidates = index.candidates("ai");
        assert_eq!(candidates.len(), 1);
        assert_eq!(
            candidates[0].url.as_str(),
            "http://[fd7a:115c:a1e0::1234]:9100/"
        );
        assert_eq!(
            index.hosts().get("health-smoke.myc").map(String::as_str),
            Some("ai")
        );
    }

    #[test]
    fn storage_capability_is_projected_only_from_an_opted_in_lease() {
        let catalog = json!({
            "schema_version": 1,
            "observations": [
                {
                    "schema_version": 1,
                    "service_id": "service/local/application/storage-nas",
                    "observed_at": 100,
                    "expires_at": 200,
                    "provenance": {"provider": "mycelium-application-owner-lease", "observer": "local-node"},
                    "confidence": "strong",
                    "value": {
                        "kind": "storage",
                        "names": ["storage"],
                        "endpoints": ["http://127.0.0.1:7200"],
                        "attributes": {
                            "node_id": "local-node",
                            "capabilities": "soil:metrics",
                            "metrics": "prometheus",
                            "storage_kind": "nas",
                            "storage_site": "studio",
                            "storage_failure_domain": "rack-a",
                            "storage_total_bytes": "1000",
                            "storage_free_bytes": "600",
                            "storage_reserved_bytes": "100",
                            "storage_health": "healthy",
                            "storage_mounted_identity": "fs:nas-a",
                            "storage_last_scrub_ms": "1700000000000",
                            "storage_pin_eligible": "true"
                        }
                    }
                },
                {
                    "schema_version": 1,
                    "service_id": "service/local/application/no-metrics",
                    "observed_at": 100,
                    "expires_at": 200,
                    "provenance": {"provider": "mdns", "observer": "local-node"},
                    "confidence": "strong",
                    "value": {
                        "kind": "storage",
                        "endpoints": ["http://127.0.0.1:7201"],
                        "attributes": {
                            "node_id": "local-node",
                            "storage_kind": "nas",
                            "storage_site": "studio",
                            "storage_failure_domain": "rack-b",
                            "storage_total_bytes": "1000",
                            "storage_free_bytes": "600",
                            "storage_health": "healthy"
                        }
                    }
                }
            ]
        });
        let index = ServiceIndex::from_catalog("local-node", &catalog, 150).unwrap();
        assert_eq!(index.storage().len(), 1);
        let storage = &index.storage()[0];
        assert_eq!(storage.node, "local-node");
        assert_eq!(storage.site, "studio");
        assert_eq!(storage.kind, "nas");
        assert_eq!(storage.health, "healthy");
        assert_eq!(storage.headroom_bytes(), 500);
        assert!(storage.pin_eligible);
        assert_eq!(storage.last_scrub_ms, Some(1_700_000_000_000));
    }

    #[test]
    fn a_catalog_that_is_not_the_service_contract_is_rejected() {
        assert!(ServiceIndex::from_catalog(
            "local-node",
            &json!({"observations": [{"expires_at": 200}]}),
            100,
        )
        .is_err());
    }
}

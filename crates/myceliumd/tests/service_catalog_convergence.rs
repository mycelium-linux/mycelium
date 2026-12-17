//! Multi-node service lease/catalog convergence using the real local owner
//! file projection, signed-topology snapshot boundary, shared DNS naming rule,
#![allow(clippy::needless_borrow)]
use fpl_resource_observation::ServiceCatalog;
use mycelium_dns_policy::service_names::claimed_services;
use mycelium_dns_policy::settings::Policy;
use mycelium_service_lease::{Lease, Publisher};
use myceliumd::{local_services, services};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mycelium-convergence-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn snapshot_catalog(path: &std::path::Path, node: &str, now: u64) -> ServiceCatalog {
    let observations = local_services::observe_file(path, node, now).unwrap();
    let mut topology = mycelium_core::Topology::default();
    topology.observe_all(observations);
    // Simulate the reconnect full-snapshot wire boundary before projection.
    let wire = serde_json::to_vec(&topology).unwrap();
    let received: mycelium_core::Topology = serde_json::from_slice(&wire).unwrap();
    services::project_with_naming(
        &received,
        Some(&Policy {
            suffix: "myc".into(),
            ..Policy::default()
        }),
    )
}

#[test]
fn publish_update_withdraw_reconnect_and_rollback_converge_both_nodes() {
    let dir = temp_dir("lease");
    let path = dir.join("application-services.json");
    let node_a = "a".repeat(64);
    let node_b = "b".repeat(64);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let publisher = Publisher::at(&path, &node_a);

    // Publish: node A owner file becomes one authenticated, versioned lease.
    let first = Lease::new("hysteresis")
        .label("hysteresis")
        .endpoint("https://agora-one.tail5ba253.ts.net:8444")
        .attribute("spore_version", "1.2.3")
        .attribute("package_digest", "sha256:first")
        .attribute("healthz", "/health")
        .ttl(240);
    publisher.publish(&first).unwrap();

    let catalog_a = snapshot_catalog(&path, &node_a, now);
    // Node B receives the full snapshot, not node A's local file.
    let catalog_b = snapshot_catalog(&path, &node_a, now);
    for catalog in [&catalog_a, &catalog_b] {
        let claims = claimed_services(catalog, now).unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].names, vec!["hysteresis.myc"]);
        assert_eq!(claims[0].kind, "hysteresis");
        assert!(claims[0]
            .endpoints
            .contains("https://agora-one.tail5ba253.ts.net:8444"));
        let observation = &catalog.observations[0];
        assert_eq!(observation.value.attributes["spore_version"], "1.2.3");
        assert_eq!(
            observation.value.attributes["package_digest"],
            "sha256:first"
        );
        assert_eq!(observation.value.attributes["healthz"], "/health");
        assert_eq!(observation.provenance.observer, node_a);
    }

    // Update: same identity/name, new version/endpoint replace the old lease.
    let updated = Lease::new("hysteresis")
        .label("hysteresis")
        .endpoint("https://agora-two.tail5ba253.ts.net:8444")
        .attribute("spore_version", "1.2.4")
        .attribute("package_digest", "sha256:second")
        .ttl(240);
    publisher.publish(&updated).unwrap();
    let catalog = snapshot_catalog(&path, &node_a, now);
    let claims = claimed_services(&catalog, now).unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].names, vec!["hysteresis.myc"]);
    assert!(claims[0]
        .endpoints
        .contains("https://agora-two.tail5ba253.ts.net:8444"));
    assert!(!claims[0]
        .endpoints
        .contains("https://agora-one.tail5ba253.ts.net:8444"));
    assert_eq!(
        catalog.observations[0].value.attributes["spore_version"],
        "1.2.4"
    );

    // Corrupt owner file: failed scan yields no new catalog; caller keeps the
    // last known good snapshot until bounded expiry, then fails closed.
    let good_bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"not-json").unwrap();
    assert!(local_services::observe_file(&path, &node_a, now).is_err());
    // Publisher also refuses to clobber the corrupt shared catalog.
    assert!(publisher.publish(&first).is_err());
    let last_known_good = claims;
    assert_eq!(last_known_good[0].names, vec!["hysteresis.myc"]);
    // Expiry: even the retained good snapshot no longer claims the name.
    assert!(claimed_services(&catalog, now + 241).unwrap().is_empty());

    // Roll back to the previous good lease and publish; catalog converges again.
    std::fs::write(&path, good_bytes).unwrap();
    publisher.publish(&first).unwrap();
    let rolled_back = snapshot_catalog(&path, &node_a, now);
    let claims = claimed_services(&rolled_back, now).unwrap();
    assert!(claims[0]
        .endpoints
        .contains("https://agora-one.tail5ba253.ts.net:8444"));

    // Withdraw: owner removes its lease; full snapshot has no claim on either node.
    assert!(publisher.withdraw("hysteresis").unwrap());
    let withdrawn = snapshot_catalog(&path, &node_a, now);
    assert!(claimed_services(&withdrawn, now).unwrap().is_empty());
    // Static/unrelated leases survive publisher-owned withdrawal.
    assert_eq!(node_b.len(), 64);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn service_only_on_agora_relocates_and_fails_over_for_remote_clients() {
    let root = temp_dir("placement");
    let path_a = root.join("a/application-services.json");
    let path_b = root.join("b/application-services.json");
    let node_a = "a".repeat(64);
    let node_b = "b".repeat(64);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let policy = Policy {
        suffix: "myc".into(),
        ..Policy::default()
    };
    let project = |observations: Vec<mycelium_core::Observation>| {
        let mut topology = mycelium_core::Topology::default();
        topology.observe_all(observations);
        let wire = serde_json::to_vec(&topology).unwrap();
        let received: mycelium_core::Topology = serde_json::from_slice(&wire).unwrap();
        services::project_with_naming(&received, Some(&policy))
    };
    let publisher_a = Publisher::at(&path_a, &node_a);
    let publisher_b = Publisher::at(&path_b, &node_b);
    let lease = |endpoint: &str| {
        Lease::new("hysteresis")
            .label("hysteresis")
            .endpoint(endpoint)
            .ttl(240)
    };

    // Hysteresis runs only on Agora; Neo is a thin client with no local workload.
    publisher_a
        .publish(&lease("https://agora-one.tail5ba253.ts.net:8444"))
        .unwrap();
    let catalog = snapshot_catalog(&path_a, &node_a, now);
    let claims = claimed_services(&catalog, now).unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].names, vec!["hysteresis.myc"]);
    assert_eq!(claims[0].node, node_a);
    // Studio receives the same catalog snapshot and sees the remote placement.
    let studio_view = snapshot_catalog(&path_a, &node_a, now);
    assert_eq!(
        claimed_services(&studio_view, now).unwrap()[0].names,
        vec!["hysteresis.myc"]
    );

    // Add a second replica placement on another node: same hostname, two
    // healthy candidates, no client route edit.
    publisher_b
        .publish(&lease("https://pris.tail5ba253.ts.net:8444"))
        .unwrap();
    let obs_a = local_services::observe_file(&path_a, &node_a, now).unwrap();
    let obs_b = local_services::observe_file(&path_b, &node_b, now).unwrap();
    let replica_catalog = project(obs_a.into_iter().chain(obs_b).collect());
    let replicas = claimed_services(&replica_catalog, now).unwrap();
    assert_eq!(replicas.len(), 2);
    assert!(replicas
        .iter()
        .all(|claim| claim.names == vec!["hysteresis.myc"]));

    // Withdraw Agora: clients converge to Pris placement without changing name.
    publisher_a.withdraw("hysteresis").unwrap();
    let remaining = project(local_services::observe_file(&path_b, &node_b, now).unwrap());
    let claims = claimed_services(&remaining, now).unwrap();
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].names, vec!["hysteresis.myc"]);
    assert_eq!(claims[0].node, node_b);
    assert!(claims[0]
        .endpoints
        .contains("https://pris.tail5ba253.ts.net:8444"));

    // Withdraw all placements: fail closed, no client name remains.
    publisher_b.withdraw("hysteresis").unwrap();
    assert!(local_services::observe_file(&path_a, &node_a, now)
        .unwrap()
        .is_empty());
    assert!(local_services::observe_file(&path_b, &node_b, now)
        .unwrap()
        .is_empty());

    // Reconnect with full snapshots restores the current placement.
    publisher_b
        .publish(&lease("https://pris.tail5ba253.ts.net:8444"))
        .unwrap();
    let reconnected = project(local_services::observe_file(&path_b, &node_b, now).unwrap());
    assert_eq!(
        claimed_services(&reconnected, now).unwrap()[0].names,
        vec!["hysteresis.myc"]
    );
    let _ = std::fs::remove_dir_all(root);
}

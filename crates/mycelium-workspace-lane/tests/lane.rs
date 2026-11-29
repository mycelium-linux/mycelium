use ed25519_dalek::SigningKey;
use mycelium_peer_protocol::{sha256_hex, ReleaseManifest};
use mycelium_workspace_lane::{
    LaneChannel, LaneManager, LaneSource, MANIFESTS_ASSET, METADATA_ASSET, SUMS_ASSET,
};
use rand_core::OsRng;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

struct Fixture {
    root: tempfile::TempDir,
    key: SigningKey,
    signer: String,
    target: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let key = SigningKey::generate(&mut OsRng);
        let signer = mycelium_peer_protocol::encode_hex(key.verifying_key().as_bytes());
        let target = mycelium_peer_protocol::local_compatible_targets()
            .into_iter()
            .next()
            .expect("a host target");
        Self {
            root,
            key,
            signer,
            target,
        }
    }

    fn base(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn source(&self, name: &str, channel: &str, signer: &str) -> LaneSource {
        LaneSource {
            base: self.base(name).to_string_lossy().into_owned(),
            channel: channel.into(),
            trusted_keys: vec![signer.into()],
            targets: vec![self.target.clone()],
        }
    }

    fn publish(&self, base: &Path, channel: &str, version: &str, script: &str) -> ReleaseManifest {
        fs::create_dir_all(base).expect("base");
        let binary = script.as_bytes().to_vec();
        let stage = self.root.path().join(format!(".stage-{version}-{channel}"));
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).expect("stage");
        let binary_path = stage.join("mycelium");
        fs::write(&binary_path, &binary).expect("binary");
        fs::set_permissions(&binary_path, fs::Permissions::from_mode(0o755)).expect("mode");
        let archive_name = format!("mycelium-v{version}-{}.tar.gz", self.target);
        let archive = base.join(&archive_name);
        let status = Command::new("tar")
            .args(["-czf"])
            .arg(&archive)
            .arg("-C")
            .arg(&stage)
            .arg("mycelium")
            .status()
            .expect("tar");
        assert!(status.success());
        let archive_digest = sha256_hex(&fs::read(&archive).expect("archive"));
        fs::write(
            base.join(METADATA_ASSET),
            serde_json::to_vec_pretty(&serde_json::json!({
                "version": version,
                "channel": channel,
                "targets": [{
                    "target": self.target,
                    "archive": archive_name,
                    "sha256": archive_digest,
                }],
            }))
            .expect("metadata"),
        )
        .expect("write metadata");
        fs::write(
            base.join(SUMS_ASSET),
            format!("{archive_digest}  {archive_name}\n"),
        )
        .expect("sums");
        let manifest = ReleaseManifest::sign(
            &self.key,
            version.into(),
            channel.into(),
            self.target.clone(),
            &binary,
        )
        .expect("sign");
        self.append_manifest(base, manifest.clone());
        let _ = fs::remove_dir_all(&stage);
        manifest
    }

    fn append_manifest(&self, base: &Path, manifest: ReleaseManifest) {
        let path = base.join(MANIFESTS_ASSET);
        let mut manifests: Vec<ReleaseManifest> = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        manifests.retain(|existing| {
            !(existing.version == manifest.version
                && existing.channel == manifest.channel
                && existing.target == manifest.target)
        });
        manifests.push(manifest);
        fs::write(path, serde_json::to_vec_pretty(&manifests).expect("json"))
            .expect("write manifests");
    }

    fn tamper_archive(&self, base: &Path, version: &str) {
        let archive_name = format!("mycelium-v{version}-{}.tar.gz", self.target);
        let archive = base.join(&archive_name);
        // Replace the binary inside the archive while keeping the signed
        // manifest. The tar container is valid; only the signed digest can
        // reject it.
        let stage = self.root.path().join(".tamper-stage");
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).expect("stage");
        let binary = stage.join("mycelium");
        fs::write(&binary, b"#!/bin/sh\necho tampered\nexit 0\n").expect("tampered binary");
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("mode");
        let status = Command::new("tar")
            .args(["-czf"])
            .arg(&archive)
            .arg("-C")
            .arg(&stage)
            .arg("mycelium")
            .status()
            .expect("tar");
        assert!(status.success());
        let bytes = fs::read(&archive).expect("archive");
        // Update the transport checksums too. The signed binary digest is the
        // trust anchor and must still reject this archive.
        let digest = sha256_hex(&bytes);
        let metadata_path = base.join(METADATA_ASSET);
        let mut metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(&metadata_path).expect("metadata")).expect("json");
        metadata["targets"][0]["sha256"] = digest.clone().into();
        fs::write(
            &metadata_path,
            serde_json::to_vec_pretty(&metadata).expect("json"),
        )
        .expect("metadata");
        fs::write(base.join(SUMS_ASSET), format!("{digest}  {archive_name}\n")).expect("sums");
        let _ = fs::remove_dir_all(&stage);
    }
}

fn health_script(extra: &str) -> String {
    format!(
        "#!/bin/sh\nif [ \"$1\" = \"_self-check\" ]; then echo lane-health; exit 0; fi\n{extra}\nexit 0\n"
    )
}

#[test]
fn verified_selection_rejects_tampering_and_untrusted_signers() {
    let fixture = Fixture::new();
    let canary = fixture.base("canary");
    fixture.publish(&canary, "canary", "0.2.0", &health_script("exit 0"));

    let manager = LaneManager::new(fixture.root.path().join("lanes-root"));
    let source = fixture.source("canary", "canary", &fixture.signer);
    manager
        .init(LaneChannel::Canary, &source, true)
        .expect("init");
    let checked = manager.check(LaneChannel::Canary).expect("check");
    assert_eq!(checked.manifest.version, "0.2.0");

    // A manifest changed after signing is not a candidate, even when its
    // version is higher.
    let path = canary.join(MANIFESTS_ASSET);
    let mut manifests: Vec<ReleaseManifest> =
        serde_json::from_slice(&fs::read(&path).expect("manifest")).expect("json");
    manifests[0].version = "9.9.9".into();
    fs::write(&path, serde_json::to_vec(&manifests).expect("json")).expect("write");
    let error = manager.check(LaneChannel::Canary).unwrap_err();
    assert!(error.contains("signature or trust"), "{error}");

    // An untrusted signer is refused just as firmly.
    fixture.publish(&canary, "canary", "0.2.0", &health_script("exit 0"));
    let untrusted = "00".repeat(32);
    let source = fixture.source("canary", "canary", &untrusted);
    let error = manager
        .check_with_source(LaneChannel::Canary, &source)
        .unwrap_err();
    assert!(error.contains("signature or trust"), "{error}");
}

#[test]
fn tampered_archive_is_rejected_before_a_generation_is_visible() {
    let fixture = Fixture::new();
    let canary = fixture.base("canary");
    let manifest = fixture.publish(&canary, "canary", "0.2.0", &health_script("exit 0"));
    fixture.tamper_archive(&canary, "0.2.0");

    let manager = LaneManager::new(fixture.root.path().join("lanes-root"));
    let source = fixture.source("canary", "canary", &fixture.signer);
    manager
        .init(LaneChannel::Canary, &source, true)
        .expect("init");
    let checked = manager
        .check(LaneChannel::Canary)
        .expect("manifest verifies");
    let error = manager.stage(LaneChannel::Canary, &checked).unwrap_err();
    assert!(
        error.contains("not the signed digest")
            || error.contains("signed manifest says")
            || error.contains("digest"),
        "{error}"
    );
    let status = manager.status(LaneChannel::Canary).expect("status");
    assert!(status.installed_digest.is_none());
    assert!(status.state.staged_digest.is_none());
    assert!(status.state.last_error.is_none());
    assert!(!manager
        .paths(LaneChannel::Canary)
        .releases
        .join(format!("0.2.0-{}", &manifest.artifact_digest[..12]))
        .exists());
}

#[test]
fn canary_update_failure_rolls_back_and_stable_is_untouched() {
    let fixture = Fixture::new();
    let stable_base = fixture.base("stable");
    let canary_base = fixture.base("canary");
    let stable_manifest = fixture.publish(
        &stable_base,
        "stable",
        "0.1.0",
        &health_script("printf 'stable-one\\n'"),
    );
    fixture.publish(
        &canary_base,
        "canary",
        "0.1.0",
        &health_script("printf 'canary-one\\n'"),
    );

    let manager = LaneManager::new(fixture.root.path().join("lanes-root"));
    let stable_source = fixture.source("stable", "stable", &fixture.signer);
    manager
        .init(LaneChannel::Stable, &stable_source, true)
        .expect("stable init");
    let stable_checked = manager.check(LaneChannel::Stable).expect("stable check");
    manager
        .stage(LaneChannel::Stable, &stable_checked)
        .expect("stable stage");
    manager
        .apply(LaneChannel::Stable, true, true)
        .expect("stable apply");
    let stable_before = manager
        .status(LaneChannel::Stable)
        .expect("stable status")
        .installed_digest
        .expect("stable digest");
    assert_eq!(stable_before, stable_manifest.artifact_digest);

    let canary_source = fixture.source("canary", "canary", &fixture.signer);
    manager
        .init(LaneChannel::Canary, &canary_source, true)
        .expect("canary init");
    let canary_one = manager.check(LaneChannel::Canary).expect("canary one");
    manager
        .stage(LaneChannel::Canary, &canary_one)
        .expect("stage one");
    manager
        .apply(LaneChannel::Canary, false, true)
        .expect("apply one");

    fixture.publish(
        &canary_base,
        "canary",
        "0.2.0",
        &health_script("printf 'canary-two\\n'"),
    );
    let canary_two = manager.check(LaneChannel::Canary).expect("canary two");
    manager
        .stage(LaneChannel::Canary, &canary_two)
        .expect("stage two");
    let applied = manager
        .apply(LaneChannel::Canary, false, true)
        .expect("apply two");
    assert_eq!(applied.version, "0.2.0");
    assert_eq!(applied.previous_version.as_deref(), Some("0.1.0"));
    let stable_after = manager
        .status(LaneChannel::Stable)
        .expect("stable status")
        .installed_digest
        .expect("stable digest");
    assert_eq!(
        stable_before, stable_after,
        "canary changed the stable lane"
    );

    // A candidate that passes the pre-activation check but fails after the
    // switch must restore the previous generation.
    let counting = "#!/bin/sh\nif [ \"$1\" = \"_self-check\" ]; then\n  n=$(cat \"$0.count\" 2>/dev/null || echo 0)\n  n=$((n+1))\n  echo \"$n\" > \"$0.count\"\n  [ \"$n\" -lt 2 ]\n  exit $?\nfi\nexit 0\n";
    fixture.publish(&canary_base, "canary", "0.3.0", counting);
    let canary_three = manager.check(LaneChannel::Canary).expect("canary three");
    manager
        .stage(LaneChannel::Canary, &canary_three)
        .expect("stage three");
    let error = manager
        .apply(LaneChannel::Canary, false, true)
        .expect_err("post-activation health must fail");
    assert!(error.contains("previous generation restored"), "{error}");
    let status = manager.status(LaneChannel::Canary).expect("status");
    assert_eq!(status.state.current_version.as_deref(), Some("0.2.0"));
    assert_eq!(
        status.installed_digest.as_deref(),
        Some(applied.digest.as_str())
    );
    assert!(status.rollback_available);

    let rolled = manager
        .rollback(LaneChannel::Canary, true)
        .expect("deliberate rollback");
    assert_eq!(rolled.version, "0.1.0");
    let stable_still = manager
        .status(LaneChannel::Stable)
        .expect("stable status")
        .installed_digest
        .expect("stable digest");
    assert_eq!(
        stable_before, stable_still,
        "canary rollback changed stable"
    );
}

#[test]
fn launch_uses_a_distinct_home_cache_and_profile() {
    let fixture = Fixture::new();
    let canary = fixture.base("canary");
    let script = health_script(
        "printf '%s|%s|%s|%s\\n' \"$MYCELIUM_HOME\" \"$MYCELIUM_CHANNEL\" \"$MYCELIUM_PROFILE\" \"$XDG_CACHE_HOME\" > \"$LANE_TEST_OUT\"",
    );
    fixture.publish(&canary, "canary", "0.2.0", &script);
    let manager = LaneManager::new(fixture.root.path().join("lanes-root"));
    let source = fixture.source("canary", "canary", &fixture.signer);
    manager
        .init(LaneChannel::Canary, &source, true)
        .expect("init");
    let checked = manager.check(LaneChannel::Canary).expect("check");
    manager.stage(LaneChannel::Canary, &checked).expect("stage");
    manager
        .apply(LaneChannel::Canary, false, true)
        .expect("apply");
    let out = fixture.root.path().join("launch-env");
    std::env::set_var("LANE_TEST_OUT", &out);
    assert_eq!(manager.launch(LaneChannel::Canary, &[]).expect("launch"), 0);
    let seen = fs::read_to_string(out).expect("launch env");
    let fields: Vec<_> = seen.trim().split('|').collect();
    assert_eq!(fields.len(), 4);
    assert!(fields[0].ends_with("/lanes/canary/home"), "{seen}");
    assert_eq!(fields[1], "canary");
    assert_eq!(fields[2], "dev.fpl.mycelium.workspace.canary");
    assert!(fields[3].ends_with("/lanes/canary/cache"), "{seen}");
}

#[test]
fn promotion_needs_a_canary_test_receipt_and_a_matching_stable_manifest() {
    let fixture = Fixture::new();
    let stable_base = fixture.base("stable");
    let canary_base = fixture.base("canary");
    let script = health_script("printf 'promotable\\n'");
    fixture.publish(
        &stable_base,
        "stable",
        "0.1.0",
        &health_script("printf 'old\\n'"),
    );
    fixture.publish(&canary_base, "canary", "0.2.0", &script);

    let manager = LaneManager::new(fixture.root.path().join("lanes-root"));
    let canary_source = fixture.source("canary", "canary", &fixture.signer);
    manager
        .init(LaneChannel::Canary, &canary_source, true)
        .expect("init");
    let checked = manager.check(LaneChannel::Canary).expect("check");
    manager.stage(LaneChannel::Canary, &checked).expect("stage");
    manager
        .apply(LaneChannel::Canary, false, true)
        .expect("apply");
    let stable_source = fixture.source("stable", "stable", &fixture.signer);
    let error = manager.promotion_eligibility(&stable_source).unwrap_err();
    assert!(error.contains("no passing test receipt"), "{error}");

    manager.test(LaneChannel::Canary).expect("test");
    let error = manager.promotion_eligibility(&stable_source).unwrap_err();
    assert!(error.contains("stable manifest names"), "{error}");

    fixture.publish(&stable_base, "stable", "0.2.0", &script);
    let stable = manager
        .promotion_eligibility(&stable_source)
        .expect("matching stable publication is eligible");
    assert_eq!(stable.channel, "stable");
    assert_eq!(stable.artifact_digest, checked.manifest.artifact_digest);

    let gate = fixture.root.path().join("gate.json");
    fs::write(
        &gate,
        serde_json::to_vec(&serde_json::json!({
            "artifact_digest": checked.manifest.artifact_digest,
            "approved_by": "founder@fpl.dev",
        }))
        .expect("gate"),
    )
    .expect("gate");
    let gate = mycelium_workspace_lane::read_gate(&gate).expect("read gate");
    assert_eq!(
        gate.get("artifact_digest").map(String::as_str),
        Some(checked.manifest.artifact_digest.as_str())
    );
}

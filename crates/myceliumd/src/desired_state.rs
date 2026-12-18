//! Per-device desired software state, signed and reconciled through the
//! existing signed OTA activation transaction.
//!
//! A desired-state record is the operator's durable answer to: which immutable
//! artifact digest should run on this device, with which local service binding,
//! ownership, and provenance. The record does not invent a new activation path:
//! reconciliation verifies the signed package manifest and delegates to
//! `software::activate_in`, which already performs health-gated activation and
//! automatic rollback to the previous release.

use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use mycelium_peer_protocol::{sha256_hex, PackageManifest};
use serde::{Deserialize, Serialize};

use crate::software_service::{Lifecycle, Readiness, ServiceBinding, ServiceManager};

type AnyError = Box<dyn std::error::Error + Send + Sync>;

pub const SCHEMA: &str = "mycelium.desired-state.v1";
pub const RECEIPT_SCHEMA: &str = "mycelium.desired-state.receipt.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ownership {
    /// Unix user that owns the desired artifact and service process.
    pub user: String,
    /// Unix group for the service process.
    pub group: String,
    /// Owner of the unit/plist or systemd unit file (root for system units).
    pub unit_owner: String,
    /// Owner of the immutable release directory/link.
    pub artifact_owner: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredService {
    pub manager: ServiceManager,
    pub unit: String,
    #[serde(default)]
    pub user_manager: bool,
    /// "service" (default) runs the health-gated native lifecycle; "cli" records
    /// a non-daemon package whose artifact is still atomically activated and
    /// digest-verified, with its scheduled unit/timer named for ownership.
    #[serde(default = "default_service_mode")]
    pub mode: String,
    pub readiness: Readiness,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_timeout() -> u64 {
    15
}

fn default_service_mode() -> String {
    "service".to_owned()
}

impl DesiredService {
    pub fn binding(&self) -> Option<ServiceBinding> {
        if self.mode == "cli" {
            return None;
        }
        Some(ServiceBinding {
            unit: self.unit.clone(),
            user_manager: self.user_manager,
            manager: self.manager,
            readiness: self.readiness.clone(),
            timeout_secs: self.timeout_secs,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredStateRecord {
    pub schema: String,
    pub device: String,
    pub package: String,
    pub channel: String,
    pub version: String,
    pub target: String,
    pub artifact_digest: String,
    pub artifact_size: u64,
    pub manifest: PackageManifest,
    pub source_repo: String,
    pub source_ref: String,
    pub source_commit: String,
    pub merge_commit: String,
    pub builder: String,
    pub test_receipt_digest: String,
    pub service: DesiredService,
    pub ownership: Ownership,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_digest: Option<String>,
    #[serde(default)]
    pub canary: bool,
    #[serde(default)]
    pub cohort: String,
    #[serde(default)]
    pub provenance: serde_json::Value,
    pub signer: String,
    pub signature: String,
}

#[derive(Serialize)]
struct UnsignedRecord<'a> {
    schema: &'a str,
    device: &'a str,
    package: &'a str,
    channel: &'a str,
    version: &'a str,
    target: &'a str,
    artifact_digest: &'a str,
    artifact_size: u64,
    manifest: &'a PackageManifest,
    source_repo: &'a str,
    source_ref: &'a str,
    source_commit: &'a str,
    merge_commit: &'a str,
    builder: &'a str,
    test_receipt_digest: &'a str,
    service: &'a DesiredService,
    ownership: &'a Ownership,
    rollback_digest: &'a Option<String>,
    canary: bool,
    cohort: &'a str,
    provenance: &'a serde_json::Value,
    signer: &'a str,
}

impl DesiredStateRecord {
    fn unsigned_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(&UnsignedRecord {
            schema: &self.schema,
            device: &self.device,
            package: &self.package,
            channel: &self.channel,
            version: &self.version,
            target: &self.target,
            artifact_digest: &self.artifact_digest,
            artifact_size: self.artifact_size,
            manifest: &self.manifest,
            source_repo: &self.source_repo,
            source_ref: &self.source_ref,
            source_commit: &self.source_commit,
            merge_commit: &self.merge_commit,
            builder: &self.builder,
            test_receipt_digest: &self.test_receipt_digest,
            service: &self.service,
            ownership: &self.ownership,
            rollback_digest: &self.rollback_digest,
            canary: self.canary,
            cohort: &self.cohort,
            provenance: &self.provenance,
            signer: &self.signer,
        })
    }

    /// Fill signer/signature from a 32-byte Ed25519 signing key.
    pub fn sign(mut self, key: &SigningKey) -> Result<Self, AnyError> {
        self.signer = encode_hex(key.verifying_key().as_bytes());
        self.signature.clear();
        let bytes = self.unsigned_bytes()?;
        self.signature = encode_hex(&key.sign(&bytes).to_bytes());
        Ok(self)
    }

    pub fn verify(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("unsupported desired-state schema {}", self.schema));
        }
        if self.package.is_empty() || self.device.is_empty() {
            return Err("desired-state record needs device and package".into());
        }
        self.manifest
            .verify()
            .map_err(|error| format!("package manifest: {error}"))?;
        if self.manifest.name != self.package
            || self.manifest.version != self.version
            || self.manifest.channel != self.channel
            || self.manifest.target != self.target
            || self.manifest.artifact_digest != self.artifact_digest
            || self.manifest.artifact_size != self.artifact_size
        {
            return Err("desired-state fields do not match the signed package manifest".into());
        }
        if self.signer != self.manifest.signer {
            return Err("desired-state signer does not match the signed package manifest".into());
        }
        let signer = decode_array::<32>(&self.signer)?;
        let key = VerifyingKey::from_bytes(&signer).map_err(|error| error.to_string())?;
        let signature = Signature::from_bytes(&decode_array::<64>(&self.signature)?);
        let bytes = self.unsigned_bytes().map_err(|error| error.to_string())?;
        key.verify(&bytes, &signature)
            .map_err(|error| format!("desired-state signature: {error}"))
    }

    pub fn record_digest(&self) -> Result<String, AnyError> {
        Ok(sha256_hex(&serde_json::to_vec(self)?))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesiredReconcileReceipt {
    pub schema: String,
    pub device: String,
    pub package: String,
    pub desired_digest: String,
    pub previous_digest: Option<String>,
    pub actual_digest: Option<String>,
    pub previous_version: Option<String>,
    pub actual_version: Option<String>,
    pub record_digest: String,
    pub service_unit: String,
    pub service_manager: ServiceManager,
    pub ok: bool,
    pub rolled_back: bool,
    pub error: Option<String>,
    pub checked_at_ms: u64,
}

pub fn desired_dir() -> PathBuf {
    crate::home_dir().join("desired-state")
}

pub fn record_path(device: &str, package: &str) -> PathBuf {
    desired_dir().join(device).join(format!("{package}.json"))
}

pub fn write_record(record: &DesiredStateRecord) -> Result<PathBuf, AnyError> {
    record
        .verify()
        .map_err(|error| -> AnyError { error.into() })?;
    let path = record_path(&record.device, &record.package);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut bytes = serde_json::to_vec_pretty(record)?;
    bytes.push(b'\n');
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, &path)?;
    Ok(path)
}

pub fn read_record(path: &Path) -> Result<DesiredStateRecord, AnyError> {
    let record: DesiredStateRecord = serde_json::from_slice(&std::fs::read(path)?)?;
    record
        .verify()
        .map_err(|error| -> AnyError { error.into() })?;
    Ok(record)
}

pub fn read_signing_key(path: &Path) -> Result<SigningKey, AnyError> {
    let bytes = std::fs::read(path)?;
    let array: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "desired-state signing key must be exactly 32 bytes")?;
    Ok(SigningKey::from_bytes(&array))
}

fn installed_version(name: &str) -> Option<String> {
    std::fs::read_link(crate::software_dir().join(name).join("current"))
        .ok()
        .and_then(|path| {
            path.file_name()
                .map(|value| value.to_string_lossy().into_owned())
        })
}

fn installed_digest(name: &str) -> Option<String> {
    let executable = crate::software_dir().join(name).join("current").join(name);
    std::fs::read(executable)
        .ok()
        .map(|bytes| sha256_hex(&bytes))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or_default()
}

/// Reconcile one signed desired-state record. With `write == false`, this is a
/// read-only desired-vs-actual observation. With `write == true`, it delegates
/// to the existing signed OTA activation transaction; a failed health check
/// restores the previous digest and the receipt records the rollback.
pub fn reconcile_record(
    record: &DesiredStateRecord,
    write: bool,
    artifacts: &Path,
    software: &Path,
) -> DesiredReconcileReceipt {
    let record_digest = record.record_digest().unwrap_or_default();
    let previous_digest = installed_digest(&record.package);
    let previous_version = installed_version(&record.package);
    let binding = record.service.binding();
    let mut receipt = DesiredReconcileReceipt {
        schema: RECEIPT_SCHEMA.to_owned(),
        device: record.device.clone(),
        package: record.package.clone(),
        desired_digest: record.artifact_digest.clone(),
        previous_digest: previous_digest.clone(),
        actual_digest: previous_digest.clone(),
        previous_version: previous_version.clone(),
        actual_version: previous_version,
        record_digest,
        service_unit: record.service.unit.clone(),
        service_manager: record.service.manager,
        ok: false,
        rolled_back: false,
        error: None,
        checked_at_ms: now_ms(),
    };
    if let Err(error) = record.verify() {
        receipt.error = Some(error);
        return receipt;
    }
    if !write {
        let actual = installed_digest(&record.package);
        let version = installed_version(&record.package);
        receipt.actual_digest = actual.clone();
        receipt.actual_version = version;
        let healthy = actual.as_deref() == Some(record.artifact_digest.as_str())
            && binding
                .as_ref()
                .is_none_or(|binding| binding.check(&record.artifact_digest).is_ok());
        receipt.ok = healthy;
        if !healthy {
            receipt.error =
                Some("installed state does not match desired digest or health binding".into());
        }
        return receipt;
    }
    let lifecycle = binding
        .as_ref()
        .map(|binding| binding as &dyn crate::software_service::Lifecycle);
    match crate::software::activate_in(&record.manifest, artifacts, software, lifecycle) {
        Ok(activated) => {
            let actual = installed_digest(&record.package);
            receipt.actual_digest = actual.clone();
            receipt.actual_version = installed_version(&record.package);
            receipt.ok = activated.digest == record.artifact_digest
                && actual.as_deref() == Some(record.artifact_digest.as_str());
            if !receipt.ok {
                receipt.error =
                    Some("activation returned but installed digest did not converge".into());
            }
        }
        Err(error) => {
            receipt.error = Some(error.to_string());
            receipt.actual_digest = installed_digest(&record.package);
            receipt.actual_version = installed_version(&record.package);
            receipt.rolled_back =
                previous_digest.is_some() && receipt.actual_digest == previous_digest;
        }
    }
    receipt.checked_at_ms = now_ms();
    receipt
}

pub fn write_receipt(
    receipt: &DesiredReconcileReceipt,
    out: Option<&Path>,
) -> Result<PathBuf, AnyError> {
    let path = out.map(Path::to_path_buf).unwrap_or_else(|| {
        crate::home_dir()
            .join("desired-state-receipts")
            .join(format!(
                "{}-{}-{}.json",
                receipt.device, receipt.package, receipt.checked_at_ms
            ))
    });
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut bytes = serde_json::to_vec_pretty(receipt)?;
    bytes.push(b'\n');
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(temporary, &path)?;
    Ok(path)
}

pub fn local_hostname() -> String {
    let mut buffer = [0u8; 256];
    #[cfg(unix)]
    {
        let rc = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if rc == 0 {
            let end = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            return String::from_utf8_lossy(&buffer[..end]).trim().to_owned();
        }
    }
    std::env::var("HOSTNAME").unwrap_or_default()
}

/// Reconcile every desired-state record for this device. Used by Pulse and by
/// the pipeline's single-command acceptance path.
pub fn reconcile_local_records(write: bool) -> Result<Vec<DesiredReconcileReceipt>, AnyError> {
    let device = local_hostname();
    let directory = desired_dir().join(&device);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|value| value.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    let mut receipts = Vec::new();
    for path in paths {
        let record = read_record(&path)?;
        if record.device != device {
            continue;
        }
        let receipt = reconcile_record(
            &record,
            write,
            &crate::artifacts_dir(),
            &crate::software_dir(),
        );
        let _ = write_receipt(&receipt, None);
        receipts.push(receipt);
    }
    Ok(receipts)
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn decode_array<const N: usize>(value: &str) -> Result<[u8; N], String> {
    let bytes = value.as_bytes();
    if bytes.len() != N * 2 {
        return Err(format!("expected {} hex characters", N * 2));
    }
    let mut out = [0u8; N];
    for (index, chunk) in bytes.chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(chunk).map_err(|error| error.to_string())?;
        out[index] = u8::from_str_radix(text, 16).map_err(|error| error.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn record() -> DesiredStateRecord {
        let key = key();
        let artifact = b"#!/bin/sh\necho ok\n";
        let manifest = PackageManifest::sign(
            &key,
            "demo".into(),
            "1.0.0".into(),
            "canary".into(),
            "x86_64-unknown-linux-gnu".into(),
            artifact,
        )
        .unwrap();
        DesiredStateRecord {
            schema: SCHEMA.into(),
            device: "demo-host".into(),
            package: "demo".into(),
            channel: "canary".into(),
            version: "1.0.0".into(),
            target: "x86_64-unknown-linux-gnu".into(),
            artifact_digest: manifest.artifact_digest.clone(),
            artifact_size: manifest.artifact_size,
            manifest,
            source_repo: "mycelium-linux/demo".into(),
            source_ref: "refs/heads/main".into(),
            source_commit: "a".repeat(40),
            merge_commit: "b".repeat(40),
            builder: "local-test".into(),
            test_receipt_digest: sha256_hex(b"tests"),
            service: DesiredService {
                manager: ServiceManager::Systemd,
                unit: "demo.service".into(),
                user_manager: true,
                mode: "service".into(),
                readiness: Readiness::Tcp {
                    address: "127.0.0.1:9".parse().unwrap(),
                    request: "ping\n".into(),
                    expect_prefix: "pong".into(),
                },
                timeout_secs: 5,
            },
            ownership: Ownership {
                user: "tester".into(),
                group: "tester".into(),
                unit_owner: "tester".into(),
                artifact_owner: "tester".into(),
            },
            rollback_digest: None,
            canary: true,
            cohort: "canary".into(),
            provenance: serde_json::json!({"test": true}),
            signer: String::new(),
            signature: String::new(),
        }
    }

    #[test]
    fn signed_record_verifies_and_detects_tamper() {
        let signed = record().sign(&key()).unwrap();
        signed.verify().unwrap();
        let mut tampered = signed.clone();
        tampered.device = "other-host".into();
        assert!(tampered.verify().is_err());
    }

    #[test]
    fn record_manifest_must_match_fields() {
        let mut signed = record().sign(&key()).unwrap();
        signed.version = "9.9.9".into();
        assert!(signed.verify().is_err());
    }

    #[test]
    fn binding_shape_is_stable() {
        let signed = record().sign(&key()).unwrap();
        let binding = signed.service.binding().expect("service binding");
        assert_eq!(binding.unit, "demo.service");
        assert!(matches!(binding.manager, ServiceManager::Systemd));
        assert_eq!(signed.ownership.user, "tester");
    }
}

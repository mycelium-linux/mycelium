//! Daemon-owned runtime artifact admission contract.
//!
//! This is the first bounded native slice for admitting an already-signed
//! release artifact to a runtime. The daemon evaluates the release with the
//! same `ReleaseManifest` signature and `AuthorityResolver` policy it already
//! uses for gossip and updates: configured authority roots, delegated
//! `release.publish` capabilities, and legacy release trust keys loaded at
//! boot. A caller cannot supply a trust root for this decision.
//!
//! A successful decision returns a typed [`VerifiedArtifactIdentity`] binding
//! the artifact digest and size, release identity, trust path, and a nonzero
//! [`ActivationEpoch`]. It proves the daemon inspected these exact bytes under
//! its policy; it does not seal execution or claim that a later process cannot
//! execute different bytes. Sealed execution and Records CAS integration are
//! specified in `docs/runtime-artifact-admission.md` and remain a native
//! Loam/Soil host-boundary dependency.

use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use mycelium_peer_protocol::{AuthorityRecord, ReleaseManifest, PROTOCOL_VERSION};
use serde::Serialize;

use crate::authority::{AuthorityResolver, AuthoritySource};

/// Stable schema identifier for the daemon-produced verified identity.
pub const VERIFIED_ARTIFACT_SCHEMA: &str = "mycelium.verified-artifact/1";

/// Upper bound on cached artifact bytes the daemon will verify for a native
/// runtime admission request. Matches Loam's sealed execution bound.
pub const MAX_RUNTIME_ARTIFACT_BYTES: u64 = 128 * 1024 * 1024;

/// Positive activation-generation fence bound to a verified artifact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct ActivationEpoch(u64);

impl ActivationEpoch {
    /// Creates an epoch from an activation generation. Zero is reserved for
    /// "no activation" and is rejected rather than treated as valid.
    pub fn new(value: u64) -> Result<Self, RuntimeAdmissionError> {
        if value == 0 {
            return Err(RuntimeAdmissionError::InvalidActivationEpoch);
        }
        Ok(Self(value))
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Typed receipt for an artifact verified against daemon-owned trust policy.
///
/// Fields are private so callers cannot fabricate a verified identity with
/// struct literal syntax; construct it through the daemon admission method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VerifiedArtifactIdentity {
    schema: &'static str,
    release_version: String,
    channel: String,
    target: String,
    artifact_digest: String,
    artifact_size: u64,
    signer: String,
    authority_source: AuthoritySource,
    #[serde(skip_serializing_if = "Option::is_none")]
    delegation_id: Option<String>,
    activation_epoch: ActivationEpoch,
}

impl VerifiedArtifactIdentity {
    pub const fn schema(&self) -> &'static str {
        self.schema
    }

    pub fn release_version(&self) -> &str {
        &self.release_version
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn artifact_digest(&self) -> &str {
        &self.artifact_digest
    }

    pub fn artifact_size(&self) -> u64 {
        self.artifact_size
    }

    pub fn signer(&self) -> &str {
        &self.signer
    }

    pub fn authority_source(&self) -> &AuthoritySource {
        &self.authority_source
    }

    pub fn delegation_id(&self) -> Option<&str> {
        self.delegation_id.as_deref()
    }

    pub fn activation_epoch(&self) -> ActivationEpoch {
        self.activation_epoch
    }
}

/// Why daemon runtime admission refused an artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeAdmissionError {
    /// No authority or release trust root is configured for runtime admission.
    EmptyTrustRoots,
    /// The supplied epoch is zero; zero is not a runtime activation fence.
    InvalidActivationEpoch,
    /// The signed release names an unsupported wire protocol.
    InvalidReleaseProtocol { expected: u16, actual: u16 },
    /// The signed release digest is not a 64-character hexadecimal SHA-256.
    InvalidReleaseDigest,
    /// The release manifest's Ed25519 signature is invalid or malformed.
    ReleaseSignatureInvalid(String),
    /// No active root or delegated capability authorizes the release signer.
    AuthorityDenied { signer: String, reason: String },
    /// Artifact bytes do not have the signed size.
    ArtifactSizeMismatch { expected: u64, actual: u64 },
    /// Artifact bytes do not have the signed SHA-256 digest.
    ArtifactDigestMismatch { expected: String, actual: String },
    /// The daemon could not open a bounded regular cached artifact for the
    /// signed digest.
    ArtifactUnavailable(String),
}

impl fmt::Display for RuntimeAdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTrustRoots => formatter.write_str("runtime admission has no trust roots"),
            Self::InvalidActivationEpoch => {
                formatter.write_str("runtime admission activation epoch must be nonzero")
            }
            Self::InvalidReleaseProtocol { expected, actual } => write!(
                formatter,
                "release protocol {} is not supported (expected {})",
                actual, expected
            ),
            Self::InvalidReleaseDigest => {
                formatter.write_str("release artifact digest is not 64 hexadecimal characters")
            }
            Self::ReleaseSignatureInvalid(error) => {
                write!(formatter, "release signature is invalid: {error}")
            }
            Self::AuthorityDenied { signer, reason } => {
                write!(
                    formatter,
                    "release signer {signer} is not authorized: {reason}"
                )
            }
            Self::ArtifactSizeMismatch { expected, actual } => write!(
                formatter,
                "artifact size {actual} does not match signed size {expected}"
            ),
            Self::ArtifactDigestMismatch { expected, actual } => write!(
                formatter,
                "artifact digest {actual} does not match signed digest {expected}"
            ),
            Self::ArtifactUnavailable(detail) => {
                write!(formatter, "cached artifact is unavailable: {detail}")
            }
        }
    }
}

impl std::error::Error for RuntimeAdmissionError {}

/// The daemon's boot-loaded trust roots, borrowed read-only for one admission.
///
/// Construction is crate-private; public callers reach admission through
/// `Mesh::admit_verified_artifact`, which passes the daemon's own configured
/// policy instead of accepting trust keys from the caller.
pub(crate) struct DaemonTrustPolicy<'a> {
    pub(crate) authority_roots: &'a BTreeSet<String>,
    pub(crate) trusted_access_keys: &'a BTreeSet<String>,
    pub(crate) trusted_release_keys: &'a BTreeSet<String>,
}

impl<'a> DaemonTrustPolicy<'a> {
    pub(crate) fn from_daemon(
        authority_roots: &'a BTreeSet<String>,
        trusted_access_keys: &'a BTreeSet<String>,
        trusted_release_keys: &'a BTreeSet<String>,
    ) -> Self {
        Self {
            authority_roots,
            trusted_access_keys,
            trusted_release_keys,
        }
    }

    fn has_release_trust_root(&self) -> bool {
        !self.authority_roots.is_empty() || !self.trusted_release_keys.is_empty()
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn open_cached_artifact(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    options.open(path)
}

/// Read the daemon's own cached artifact bytes by signed digest with a regular
/// file check, no-follow open, and the runtime size bound.
pub(crate) fn read_cached_artifact(
    artifacts_root: &Path,
    release: &ReleaseManifest,
) -> Result<Vec<u8>, RuntimeAdmissionError> {
    if !valid_digest(&release.artifact_digest) {
        return Err(RuntimeAdmissionError::InvalidReleaseDigest);
    }
    let path = artifacts_root.join(&release.artifact_digest);
    let file = open_cached_artifact(&path).map_err(|error| {
        RuntimeAdmissionError::ArtifactUnavailable(format!("open cached artifact: {error}"))
    })?;
    let metadata = file.metadata().map_err(|error| {
        RuntimeAdmissionError::ArtifactUnavailable(format!("stat cached artifact: {error}"))
    })?;
    if !metadata.is_file() {
        return Err(RuntimeAdmissionError::ArtifactUnavailable(
            "cached artifact is not a regular file".into(),
        ));
    }
    if metadata.len() > MAX_RUNTIME_ARTIFACT_BYTES {
        return Err(RuntimeAdmissionError::ArtifactUnavailable(format!(
            "cached artifact size {} exceeds limit {MAX_RUNTIME_ARTIFACT_BYTES}",
            metadata.len()
        )));
    }
    if metadata.len() != release.artifact_size {
        return Err(RuntimeAdmissionError::ArtifactSizeMismatch {
            expected: release.artifact_size,
            actual: metadata.len(),
        });
    }
    let mut bytes = Vec::new();
    file.take(MAX_RUNTIME_ARTIFACT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            RuntimeAdmissionError::ArtifactUnavailable(format!("read cached artifact: {error}"))
        })?;
    if bytes.len() as u64 != release.artifact_size {
        return Err(RuntimeAdmissionError::ArtifactSizeMismatch {
            expected: release.artifact_size,
            actual: bytes.len() as u64,
        });
    }
    Ok(bytes)
}

/// Verifies a signed release and exact artifact bytes under one daemon policy.
///
/// This is intentionally sync and pure so tests and future native hosts can
/// exercise the contract without filesystem, network, or SQLite access.
pub(crate) fn verify_release_artifact(
    policy: DaemonTrustPolicy<'_>,
    authority_records: &[AuthorityRecord],
    release: &ReleaseManifest,
    artifact: &[u8],
    activation_epoch: ActivationEpoch,
    now_unix_s: u64,
) -> Result<VerifiedArtifactIdentity, RuntimeAdmissionError> {
    if !policy.has_release_trust_root() {
        return Err(RuntimeAdmissionError::EmptyTrustRoots);
    }
    if release.protocol_version != PROTOCOL_VERSION {
        return Err(RuntimeAdmissionError::InvalidReleaseProtocol {
            expected: PROTOCOL_VERSION,
            actual: release.protocol_version,
        });
    }
    if !valid_digest(&release.artifact_digest) {
        return Err(RuntimeAdmissionError::InvalidReleaseDigest);
    }
    release
        .verify()
        .map_err(RuntimeAdmissionError::ReleaseSignatureInvalid)?;

    let decision = AuthorityResolver::new(
        policy.authority_roots,
        policy.trusted_access_keys,
        policy.trusted_release_keys,
        authority_records.iter(),
        now_unix_s,
    )
    .release(&release.signer);
    if !decision.authorized {
        return Err(RuntimeAdmissionError::AuthorityDenied {
            signer: release.signer.clone(),
            reason: decision.reason,
        });
    }

    let actual_size = artifact.len() as u64;
    if actual_size != release.artifact_size {
        return Err(RuntimeAdmissionError::ArtifactSizeMismatch {
            expected: release.artifact_size,
            actual: actual_size,
        });
    }
    let actual_digest = mycelium_peer_protocol::sha256_hex(artifact);
    if actual_digest != release.artifact_digest {
        return Err(RuntimeAdmissionError::ArtifactDigestMismatch {
            expected: release.artifact_digest.clone(),
            actual: actual_digest,
        });
    }

    Ok(VerifiedArtifactIdentity {
        schema: VERIFIED_ARTIFACT_SCHEMA,
        release_version: release.version.clone(),
        channel: release.channel.clone(),
        target: release.target.clone(),
        artifact_digest: release.artifact_digest.clone(),
        artifact_size: release.artifact_size,
        signer: release.signer.clone(),
        authority_source: decision.source,
        delegation_id: decision.delegation_id,
        activation_epoch,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ed25519_dalek::SigningKey;
    use mycelium_peer_protocol::{
        AuthorityCapability, AuthorityRecord, AuthorityStatement, ReleaseManifest,
    };

    use super::*;

    fn key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn id(key: &SigningKey) -> String {
        mycelium_peer_protocol::encode_hex(key.verifying_key().as_bytes())
    }

    fn release(key: &SigningKey, artifact: &[u8]) -> ReleaseManifest {
        ReleaseManifest::sign(
            key,
            "0.2.31".into(),
            "canary".into(),
            "x86_64-unknown-linux-gnu".into(),
            artifact,
        )
        .unwrap()
    }

    fn policy<'a>(
        roots: &'a BTreeSet<String>,
        access: &'a BTreeSet<String>,
        legacy_release: &'a BTreeSet<String>,
    ) -> DaemonTrustPolicy<'a> {
        DaemonTrustPolicy::from_daemon(roots, access, legacy_release)
    }

    fn empty() -> BTreeSet<String> {
        BTreeSet::new()
    }

    #[test]
    fn empty_trust_roots_refuse_runtime_admission() {
        let signer = key(1);
        let artifact = b"artifact-bytes";
        let release = release(&signer, artifact);
        let epoch = ActivationEpoch::new(1).unwrap();
        let empty = empty();

        let error = verify_release_artifact(
            policy(&empty, &empty, &empty),
            &[],
            &release,
            artifact,
            epoch,
            100,
        )
        .unwrap_err();
        assert_eq!(error, RuntimeAdmissionError::EmptyTrustRoots);
    }

    #[test]
    fn untrusted_signer_is_refused_even_with_valid_signature() {
        let root = key(1);
        let untrusted = key(2);
        let artifact = b"artifact-bytes";
        let release = release(&untrusted, artifact);
        let epoch = ActivationEpoch::new(1).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let error = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[],
            &release,
            artifact,
            epoch,
            100,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            RuntimeAdmissionError::AuthorityDenied { ref signer, .. } if signer == &id(&untrusted)
        ));
    }

    #[test]
    fn root_signed_release_binds_digest_and_activation_epoch() {
        let root = key(1);
        let artifact = b"artifact-bytes";
        let release = release(&root, artifact);
        let epoch = ActivationEpoch::new(7).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let identity = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[],
            &release,
            artifact,
            epoch,
            100,
        )
        .unwrap();
        assert_eq!(identity.schema(), VERIFIED_ARTIFACT_SCHEMA);
        assert_eq!(
            identity.artifact_digest(),
            mycelium_peer_protocol::sha256_hex(artifact)
        );
        assert_eq!(identity.artifact_size(), artifact.len() as u64);
        assert_eq!(identity.release_version(), "0.2.31");
        assert_eq!(identity.channel(), "canary");
        assert_eq!(identity.target(), "x86_64-unknown-linux-gnu");
        assert_eq!(identity.signer(), id(&root));
        assert_eq!(identity.authority_source(), &AuthoritySource::Root);
        assert_eq!(identity.delegation_id(), None);
        assert_eq!(identity.activation_epoch(), epoch);
    }

    #[test]
    fn delegated_release_publish_authority_is_reused() {
        let root = key(1);
        let publisher = key(2);
        let artifact = b"delegated-release-bytes";
        let release = release(&publisher, artifact);
        let delegation = AuthorityRecord::sign(
            &root,
            AuthorityStatement::Delegate {
                delegation_id: "release-delegation-1".into(),
                subject: id(&publisher),
                capabilities: vec![AuthorityCapability::ReleasePublish],
                not_before: 10,
                not_after: 100,
            },
        )
        .unwrap();
        let epoch = ActivationEpoch::new(3).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let identity = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[delegation],
            &release,
            artifact,
            epoch,
            50,
        )
        .unwrap();
        assert_eq!(identity.authority_source(), &AuthoritySource::Delegation);
        assert_eq!(identity.delegation_id(), Some("release-delegation-1"));
        assert_eq!(identity.activation_epoch(), epoch);
    }

    #[test]
    fn revoked_delegation_is_refused() {
        let root = key(1);
        let publisher = key(2);
        let artifact = b"delegated-release-bytes";
        let release = release(&publisher, artifact);
        let delegation = AuthorityRecord::sign(
            &root,
            AuthorityStatement::Delegate {
                delegation_id: "release-delegation-1".into(),
                subject: id(&publisher),
                capabilities: vec![AuthorityCapability::ReleasePublish],
                not_before: 10,
                not_after: 100,
            },
        )
        .unwrap();
        let revocation = AuthorityRecord::sign(
            &root,
            AuthorityStatement::Revoke {
                revocation_id: "revoke-release-1".into(),
                delegation_id: "release-delegation-1".into(),
                revoked_at: 40,
                reason: "rotation".into(),
            },
        )
        .unwrap();
        let epoch = ActivationEpoch::new(3).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let error = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[delegation, revocation],
            &release,
            artifact,
            epoch,
            50,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            RuntimeAdmissionError::AuthorityDenied { .. }
        ));
    }

    #[test]
    fn legacy_daemon_release_key_remains_compatible() {
        let signer = key(5);
        let artifact = b"legacy-release-bytes";
        let release = release(&signer, artifact);
        let epoch = ActivationEpoch::new(2).unwrap();
        let empty = empty();
        let legacy_release = BTreeSet::from([id(&signer)]);

        let identity = verify_release_artifact(
            policy(&empty, &empty, &legacy_release),
            &[],
            &release,
            artifact,
            epoch,
            100,
        )
        .unwrap();
        assert_eq!(identity.authority_source(), &AuthoritySource::Legacy);
        assert_eq!(identity.activation_epoch(), epoch);
    }

    #[test]
    fn tampered_release_manifest_is_refused() {
        let root = key(1);
        let artifact = b"artifact-bytes";
        let mut release = release(&root, artifact);
        release.version.push_str("-tampered");
        let epoch = ActivationEpoch::new(1).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let error = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[],
            &release,
            artifact,
            epoch,
            100,
        )
        .unwrap_err();
        assert!(matches!(
            error,
            RuntimeAdmissionError::ReleaseSignatureInvalid(_)
        ));
    }

    #[test]
    fn tampered_artifact_bytes_and_size_are_refused() {
        let root = key(1);
        let artifact = b"artifact-bytes";
        let release = release(&root, artifact);
        let epoch = ActivationEpoch::new(1).unwrap();
        let roots = BTreeSet::from([id(&root)]);
        let empty = empty();

        let same_size = b"artifact-BYTES";
        let digest_error = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[],
            &release,
            same_size,
            epoch,
            100,
        )
        .unwrap_err();
        assert!(matches!(
            digest_error,
            RuntimeAdmissionError::ArtifactDigestMismatch { .. }
        ));

        let size_error = verify_release_artifact(
            policy(&roots, &empty, &empty),
            &[],
            &release,
            b"short",
            epoch,
            100,
        )
        .unwrap_err();
        assert_eq!(
            size_error,
            RuntimeAdmissionError::ArtifactSizeMismatch {
                expected: artifact.len() as u64,
                actual: 5,
            }
        );
    }

    #[test]
    fn zero_activation_epoch_is_not_a_runtime_fence() {
        assert_eq!(
            ActivationEpoch::new(0),
            Err(RuntimeAdmissionError::InvalidActivationEpoch)
        );
    }

    #[tokio::test]
    async fn cached_artifact_admission_reuses_daemon_policy_and_bounded_cache_read() {
        let root = key(10);
        let artifact = b"cached-runtime-artifact-bytes";
        let release = release(&root, artifact);
        let epoch = ActivationEpoch::new(6).unwrap();
        let mesh = crate::peer::Mesh::ephemeral_with_trust_for_test(
            BTreeSet::from([id(&root)]),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let cache = crate::test_dir("runtime-artifact-cache");
        std::fs::write(cache.join(&release.artifact_digest), artifact).unwrap();

        let identity = mesh
            .admit_cached_verified_artifact_in(&cache, &release, epoch)
            .await
            .unwrap();
        assert_eq!(
            identity.artifact_digest(),
            mycelium_peer_protocol::sha256_hex(artifact)
        );
        assert_eq!(identity.activation_epoch(), epoch);

        // A tampered cache file is refused before any identity is minted.
        std::fs::write(cache.join(&release.artifact_digest), b"tampered").unwrap();
        let error = mesh
            .admit_cached_verified_artifact_in(&cache, &release, epoch)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            RuntimeAdmissionError::ArtifactSizeMismatch { .. }
                | RuntimeAdmissionError::ArtifactDigestMismatch { .. }
        ));

        // Missing cache and missing configured roots both fail closed.
        std::fs::remove_file(cache.join(&release.artifact_digest)).unwrap();
        let error = mesh
            .admit_cached_verified_artifact_in(&cache, &release, epoch)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            RuntimeAdmissionError::ArtifactUnavailable(_)
        ));

        std::fs::write(cache.join(&release.artifact_digest), artifact).unwrap();
        let empty_mesh = crate::peer::Mesh::ephemeral_for_test();
        let error = empty_mesh
            .admit_cached_verified_artifact_in(&cache, &release, epoch)
            .await
            .unwrap_err();
        assert_eq!(error, RuntimeAdmissionError::EmptyTrustRoots);
    }

    #[tokio::test]
    async fn mesh_runtime_admission_uses_daemon_owned_trust_policy() {
        let root = key(9);
        let artifact = b"daemon-owned-policy-bytes";
        let release = release(&root, artifact);
        let epoch = ActivationEpoch::new(4).unwrap();

        // No caller-supplied trust keys: an ephemeral daemon with no roots
        // refuses even a validly signed release.
        let empty_mesh = crate::peer::Mesh::ephemeral_for_test();
        let error = empty_mesh
            .admit_verified_artifact(&release, artifact, epoch)
            .await
            .unwrap_err();
        assert_eq!(error, RuntimeAdmissionError::EmptyTrustRoots);

        // Same daemon API accepts when the daemon itself is booted with the
        // trusted root; admission has no key arguments to override it.
        let mesh = crate::peer::Mesh::ephemeral_with_trust_for_test(
            BTreeSet::from([id(&root)]),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        let identity = mesh
            .admit_verified_artifact(&release, artifact, epoch)
            .await
            .unwrap();
        assert_eq!(
            identity.artifact_digest(),
            mycelium_peer_protocol::sha256_hex(artifact)
        );
        assert_eq!(identity.activation_epoch(), epoch);
    }
}

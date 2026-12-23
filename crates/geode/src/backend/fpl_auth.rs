//! FPL-auth bridge provider.
//!
//! FPL-auth (sso.fpl.dev / keys.fpl.dev) is the identity and lifecycle
//! authority for company credentials: enrollment, rotation, and revocation
//! happen there, and the materialized secret lands in the host Geode store
//! under an operator reference (e.g. `geode://fungos/github/edgerunner-token`).
//! This backend is the bridge seam between that authority and Geode leasing:
//! it publishes *purpose-scoped virtual references*
//! (e.g. `geode://git/fpl/loam-mcp-forge`) that resolve to the FPL-auth
//! managed source entry, with the purpose allowlist narrowed to exactly what
//! the bridge mapping declares.
//!
//! Properties:
//! - Not a second vault: secret bytes stay in the inner backend; the bridge
//!   only rewrites reference + purpose metadata on read.
//! - Read-only for bridged references: writes/deletes through a virtual
//!   reference are refused; lifecycle stays with FPL-auth/operator tooling
//!   acting on the source reference.
//! - Narrowing only: a mapping can never grant a purpose the operator did
//!   not declare in the bridge config, and the config contains references
//!   and purposes only — never secret material.
//! - Unmapped references delegate to the inner backend unchanged, so
//!   existing profiles keep working when the bridge is installed.

use std::collections::BTreeSet;

use serde::Deserialize;

use super::{Backend, StoredRecord};
use crate::reference::GeodeRef;
use crate::secret::Purpose;
use crate::GeodeError;

/// One FPL-auth managed credential published under a purpose-scoped
/// virtual reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeMapping {
    /// Virtual reference callers lease, e.g. `geode://git/fpl/loam-mcp-forge`.
    pub reference: GeodeRef,
    /// Source reference holding the FPL-auth managed material.
    pub source_reference: GeodeRef,
    /// Exact purposes this virtual reference may be leased for.
    pub purposes: BTreeSet<Purpose>,
    /// Non-secret label shown in metadata/audit.
    pub label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BridgeConfigFile {
    #[serde(default)]
    mappings: Vec<BridgeMappingFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BridgeMappingFile {
    reference: String,
    source_reference: String,
    purposes: Vec<String>,
    #[serde(default)]
    label: Option<String>,
}

/// Backend wrapper implementing the FPL-auth bridge provider over an inner
/// backend (the host `FileBackend` in production).
pub struct FplAuthBridgeBackend<B: Backend> {
    inner: B,
    mappings: Vec<BridgeMapping>,
}

impl<B: Backend> FplAuthBridgeBackend<B> {
    pub fn new(inner: B, mappings: Vec<BridgeMapping>) -> Result<Self, GeodeError> {
        let mut seen = BTreeSet::new();
        for mapping in &mappings {
            if mapping.purposes.is_empty() {
                return Err(GeodeError::EmptyPurposeSet);
            }
            if mapping.reference == mapping.source_reference {
                return Err(GeodeError::Backend(
                    "fpl-auth bridge mapping must not alias a reference to itself".into(),
                ));
            }
            if !seen.insert(mapping.reference.as_reference()) {
                return Err(GeodeError::Backend(format!(
                    "duplicate fpl-auth bridge mapping for {}",
                    mapping.reference.as_reference()
                )));
            }
        }
        Ok(Self { inner, mappings })
    }

    /// Parse the non-secret bridge config (JSON). References and purposes
    /// only; a config carrying secret-shaped fields is rejected by
    /// `deny_unknown_fields`.
    pub fn mappings_from_json(json: &str) -> Result<Vec<BridgeMapping>, GeodeError> {
        let file: BridgeConfigFile = serde_json::from_str(json)
            .map_err(|e| GeodeError::Backend(format!("invalid fpl-auth bridge config: {e}")))?;
        file.mappings
            .into_iter()
            .map(|m| {
                Ok(BridgeMapping {
                    reference: GeodeRef::parse(&m.reference)?,
                    source_reference: GeodeRef::parse(&m.source_reference)?,
                    purposes: m
                        .purposes
                        .into_iter()
                        .map(Purpose::parse)
                        .collect::<Result<BTreeSet<_>, _>>()?,
                    label: m.label,
                })
            })
            .collect()
    }

    pub fn mapping_count(&self) -> usize {
        self.mappings.len()
    }

    fn mapping(&self, reference: &GeodeRef) -> Option<&BridgeMapping> {
        self.mappings.iter().find(|m| &m.reference == reference)
    }
}

impl<B: Backend> Backend for FplAuthBridgeBackend<B> {
    fn read(&self, reference: &GeodeRef) -> Result<Option<StoredRecord>, GeodeError> {
        let Some(mapping) = self.mapping(reference) else {
            return self.inner.read(reference);
        };
        let Some(mut record) = self.inner.read(&mapping.source_reference)? else {
            return Ok(None);
        };
        // Narrow to the bridge-declared purposes; the source entry's own
        // allowlist (e.g. github.repo) does not leak through the bridge.
        record.meta.purposes = mapping.purposes.clone();
        if mapping.label.is_some() {
            record.meta.label = mapping.label.clone();
        }
        Ok(Some(record))
    }

    fn write(&self, reference: &GeodeRef, record: StoredRecord) -> Result<(), GeodeError> {
        if self.mapping(reference).is_some() {
            return Err(GeodeError::ReadOnly);
        }
        self.inner.write(reference, record)
    }

    fn delete(&self, reference: &GeodeRef) -> Result<bool, GeodeError> {
        if self.mapping(reference).is_some() {
            return Err(GeodeError::ReadOnly);
        }
        self.inner.delete(reference)
    }

    fn writable(&self) -> bool {
        self.inner.writable()
    }

    fn kind(&self) -> &'static str {
        "fpl-auth-bridge"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::MemoryBackend;
    use crate::secret::{CredentialKind, SecretBytes, SecretMeta};
    use crate::Store;
    use std::time::Duration;

    fn seeded() -> MemoryBackend {
        let backend = MemoryBackend::new();
        let reference = GeodeRef::parse("geode://fungos/github/edgerunner-token").unwrap();
        backend
            .write(
                &reference,
                StoredRecord::new(
                    SecretBytes::from("test-token-value"),
                    SecretMeta {
                        kind: CredentialKind::ApiKey,
                        label: Some("edgerunner".into()),
                        created_at: 1,
                        rotated_at: 1,
                        last_used_at: None,
                        expires_at: None,
                        purposes: [Purpose::parse("github.repo").unwrap()]
                            .into_iter()
                            .collect(),
                    },
                ),
            )
            .unwrap();
        backend
    }

    fn bridge() -> FplAuthBridgeBackend<MemoryBackend> {
        let mappings = FplAuthBridgeBackend::<MemoryBackend>::mappings_from_json(
            r#"{"mappings":[{
                "reference":"geode://git/fpl/loam-mcp-forge",
                "source_reference":"geode://fungos/github/edgerunner-token",
                "purposes":["forge.pr.create","forge.pr.list"],
                "label":"FPL GitHub via FPL-auth bridge"
            }]}"#,
        )
        .unwrap();
        FplAuthBridgeBackend::new(seeded(), mappings).unwrap()
    }

    #[test]
    fn bridged_reference_leases_only_declared_purposes() {
        let store = Store::new(bridge());
        let reference = GeodeRef::parse("geode://git/fpl/loam-mcp-forge").unwrap();
        let lease = store
            .lease(
                &reference,
                &Purpose::parse("forge.pr.create").unwrap(),
                Duration::from_secs(60),
            )
            .unwrap();
        assert_eq!(lease.expose().unwrap(), b"test-token-value");
        // The source purpose does not leak through the bridge.
        assert!(store
            .lease(
                &reference,
                &Purpose::parse("github.repo").unwrap(),
                Duration::from_secs(60),
            )
            .is_err());
    }

    #[test]
    fn bridged_reference_is_read_only_and_unmapped_delegates() {
        let backend = bridge();
        let virtual_ref = GeodeRef::parse("geode://git/fpl/loam-mcp-forge").unwrap();
        assert!(matches!(
            backend.delete(&virtual_ref),
            Err(GeodeError::ReadOnly)
        ));
        let source = GeodeRef::parse("geode://fungos/github/edgerunner-token").unwrap();
        assert!(backend.read(&source).unwrap().is_some());
    }

    #[test]
    fn config_rejects_secret_shaped_fields_and_self_alias() {
        assert!(
            FplAuthBridgeBackend::<MemoryBackend>::mappings_from_json(
                r#"{"mappings":[{"reference":"geode://git/fpl/x","source_reference":"geode://fungos/github/y","purposes":["forge.pr.create"],"token":"nope"}]}"#
            )
            .is_err()
        );
        let mappings = FplAuthBridgeBackend::<MemoryBackend>::mappings_from_json(
            r#"{"mappings":[{"reference":"geode://git/fpl/x","source_reference":"geode://git/fpl/x","purposes":["forge.pr.create"]}]}"#,
        )
        .unwrap();
        assert!(FplAuthBridgeBackend::new(MemoryBackend::new(), mappings).is_err());
    }
}

//! Bounded, origin-scoped discovery deltas.
//!
//! This is an additive wire contract. A peer that understands it can apply
//! contiguous changes without retransmitting the whole topology provenance.
//! Peers that do not understand it discard the event and continue using the
//! existing bounded topology snapshot fallback.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_DISCOVERY_CHANGES: usize = 64;
pub const MAX_DISCOVERY_DELTA_BYTES: usize = 32 * 1024;
pub const MAX_DISCOVERY_SERVICE_ID: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum DiscoveryChange {
    Upsert(DiscoveryUpsert),
    Withdraw(DiscoveryWithdraw),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryUpsert {
    pub service_id: String,
    pub revision: String,
    pub observed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryWithdraw {
    pub service_id: String,
    pub revision: String,
    pub observed_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryDelta {
    pub origin: String,
    pub epoch: u64,
    /// The last contiguous sequence the sender believes the receiver has.
    pub base_sequence: u64,
    /// The new contiguous watermark after applying this delta.
    pub sequence: u64,
    /// Digest of the canonical origin/epoch/sequence/changes body.
    pub digest: String,
    pub changes: Vec<DiscoveryChange>,
}

#[derive(Serialize)]
struct DiscoveryBody<'a> {
    origin: &'a str,
    epoch: u64,
    base_sequence: u64,
    sequence: u64,
    changes: &'a [DiscoveryChange],
}

impl DiscoveryDelta {
    pub fn new(
        origin: String,
        epoch: u64,
        base_sequence: u64,
        sequence: u64,
        changes: Vec<DiscoveryChange>,
    ) -> Result<Self, String> {
        let digest = digest_body(&origin, epoch, base_sequence, sequence, &changes)?;
        let delta = Self {
            origin,
            epoch,
            base_sequence,
            sequence,
            digest,
            changes,
        };
        delta.validate()?;
        Ok(delta)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !valid_origin(&self.origin) {
            return Err("discovery delta origin is not a 64-hex node id".into());
        }
        if self.epoch == 0
            || self.sequence == 0
            || self.base_sequence.checked_add(1) != Some(self.sequence)
        {
            return Err("discovery delta epoch/sequence watermark is not contiguous".into());
        }
        if self.changes.is_empty() || self.changes.len() > MAX_DISCOVERY_CHANGES {
            return Err(format!(
                "discovery delta must contain 1..={MAX_DISCOVERY_CHANGES} changes"
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for change in &self.changes {
            let (service_id, revision, observed_at, expires_at) = match change {
                DiscoveryChange::Upsert(change) => (
                    &change.service_id,
                    &change.revision,
                    change.observed_at,
                    change.expires_at,
                ),
                DiscoveryChange::Withdraw(change) => (
                    &change.service_id,
                    &change.revision,
                    change.observed_at,
                    None,
                ),
            };
            if service_id.is_empty() || service_id.len() > MAX_DISCOVERY_SERVICE_ID {
                return Err("discovery service id is empty or oversized".into());
            }
            if !valid_sha(revision) {
                return Err("discovery revision is not a 64-hex digest".into());
            }
            if observed_at == 0 || expires_at.is_some_and(|expiry| expiry < observed_at) {
                return Err("discovery change timestamps are invalid".into());
            }
            if !seen.insert(service_id.clone()) {
                return Err("discovery delta repeats a service id".into());
            }
        }
        let bytes = serde_json::to_vec(self).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_DISCOVERY_DELTA_BYTES {
            return Err(format!(
                "discovery delta is {} bytes, over the {MAX_DISCOVERY_DELTA_BYTES} byte bound",
                bytes.len()
            ));
        }
        if digest_body(
            &self.origin,
            self.epoch,
            self.base_sequence,
            self.sequence,
            &self.changes,
        )? != self.digest
        {
            return Err("discovery delta digest does not match its body".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryDisposition {
    Apply,
    Duplicate,
    Gap { expected_sequence: u64 },
    EpochAdvanced,
    StaleEpoch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryCursor {
    pub origin: String,
    pub epoch: u64,
    pub sequence: u64,
    pub digest: String,
}

impl DiscoveryCursor {
    pub fn new(origin: String, epoch: u64) -> Self {
        Self {
            origin,
            epoch,
            sequence: 0,
            digest: String::new(),
        }
    }

    /// A maximum sequence is not proof that earlier changes were received.
    pub fn accept(&mut self, delta: &DiscoveryDelta) -> Result<DiscoveryDisposition, String> {
        delta.validate()?;
        if delta.origin != self.origin {
            return Err("discovery delta origin does not match cursor".into());
        }
        if delta.epoch < self.epoch {
            return Ok(DiscoveryDisposition::StaleEpoch);
        }
        if delta.epoch > self.epoch {
            self.epoch = delta.epoch;
            self.sequence = 0;
            self.digest.clear();
            return Ok(DiscoveryDisposition::EpochAdvanced);
        }
        if delta.sequence <= self.sequence {
            if delta.sequence == self.sequence && delta.digest == self.digest {
                return Ok(DiscoveryDisposition::Duplicate);
            }
            return Err("discovery delta is stale or conflicts at the same watermark".into());
        }
        if delta.base_sequence != self.sequence {
            return Ok(DiscoveryDisposition::Gap {
                expected_sequence: self.sequence.saturating_add(1),
            });
        }
        self.sequence = delta.sequence;
        self.digest = delta.digest.clone();
        Ok(DiscoveryDisposition::Apply)
    }
}

fn valid_origin(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_sha(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest_body(
    origin: &str,
    epoch: u64,
    base_sequence: u64,
    sequence: u64,
    changes: &[DiscoveryChange],
) -> Result<String, String> {
    let bytes = serde_json::to_vec(&DiscoveryBody {
        origin,
        epoch,
        base_sequence,
        sequence,
        changes,
    })
    .map_err(|error| error.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const REV: &str = "abcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcdefabcd";

    fn upsert(service: &str, observed_at: u64, expires_at: Option<u64>) -> DiscoveryChange {
        DiscoveryChange::Upsert(DiscoveryUpsert {
            service_id: service.into(),
            revision: REV.into(),
            observed_at,
            expires_at,
        })
    }

    #[test]
    fn one_change_delta_is_bounded_and_small() {
        let delta = DiscoveryDelta::new(
            ORIGIN.into(),
            1,
            0,
            1,
            vec![upsert("service/printer", 100, Some(200))],
        )
        .unwrap();
        let bytes = serde_json::to_vec(&delta).unwrap();
        eprintln!("discovery_delta_one_change_bytes={}", bytes.len());
        assert!(bytes.len() < MAX_DISCOVERY_DELTA_BYTES);
        assert!(bytes.len() < 2_048);
    }

    #[test]
    fn duplicate_sequence_is_not_equality_and_gap_is_not_accepted() {
        let mut cursor = DiscoveryCursor::new(ORIGIN.into(), 1);
        let first = DiscoveryDelta::new(ORIGIN.into(), 1, 0, 1, vec![upsert("printer", 100, None)])
            .unwrap();
        assert_eq!(cursor.accept(&first).unwrap(), DiscoveryDisposition::Apply);
        assert_eq!(
            cursor.accept(&first).unwrap(),
            DiscoveryDisposition::Duplicate
        );

        let ahead = DiscoveryDelta::new(ORIGIN.into(), 1, 2, 3, vec![upsert("printer", 120, None)])
            .unwrap();
        assert_eq!(
            cursor.accept(&ahead).unwrap(),
            DiscoveryDisposition::Gap {
                expected_sequence: 2
            }
        );
        assert_eq!(cursor.sequence, 1);

        // A later-arriving contiguous delta is accepted, but the cursor does
        // not infer equality from a larger sequence number.
        let late = DiscoveryDelta::new(ORIGIN.into(), 1, 1, 2, vec![upsert("printer", 110, None)])
            .unwrap();
        assert_eq!(cursor.accept(&late).unwrap(), DiscoveryDisposition::Apply);
        assert!(cursor.accept(&first).is_err());
    }

    #[test]
    fn restart_epoch_and_lease_or_withdraw_are_explicit() {
        let mut cursor = DiscoveryCursor::new(ORIGIN.into(), 1);
        let first = DiscoveryDelta::new(
            ORIGIN.into(),
            1,
            0,
            1,
            vec![upsert("printer", 100, Some(200))],
        )
        .unwrap();
        assert_eq!(cursor.accept(&first).unwrap(), DiscoveryDisposition::Apply);
        let expired = DiscoveryDelta::new(
            ORIGIN.into(),
            1,
            1,
            2,
            vec![DiscoveryChange::Withdraw(DiscoveryWithdraw {
                service_id: "printer".into(),
                revision: REV.into(),
                observed_at: 201,
            })],
        )
        .unwrap();
        assert_eq!(
            cursor.accept(&expired).unwrap(),
            DiscoveryDisposition::Apply
        );
        let restarted =
            DiscoveryDelta::new(ORIGIN.into(), 2, 0, 1, vec![upsert("printer", 300, None)])
                .unwrap();
        assert_eq!(
            cursor.accept(&restarted).unwrap(),
            DiscoveryDisposition::EpochAdvanced
        );
        assert_eq!(cursor.epoch, 2);
        assert_eq!(cursor.sequence, 0);
    }

    #[test]
    fn wrong_origin_malformed_and_oversized_are_rejected() {
        let wrong = DiscoveryDelta::new(ORIGIN.into(), 1, 0, 1, vec![upsert("printer", 100, None)])
            .unwrap();
        let mut cursor = DiscoveryCursor::new(
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into(),
            1,
        );
        assert!(cursor.accept(&wrong).is_err());

        let mut malformed = wrong.clone();
        malformed.changes[0] = DiscoveryChange::Upsert(DiscoveryUpsert {
            service_id: "printer".into(),
            revision: "not-a-digest".into(),
            observed_at: 100,
            expires_at: None,
        });
        assert!(malformed.validate().is_err());

        let too_many = (0..=MAX_DISCOVERY_CHANGES)
            .map(|index| upsert(&format!("service-{index}"), 100, None))
            .collect();
        assert!(DiscoveryDelta::new(ORIGIN.into(), 1, 0, 1, too_many).is_err());
    }
}

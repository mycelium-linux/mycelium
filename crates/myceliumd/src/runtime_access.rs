//! Runtime resource-grant projection for an authenticated fleet peer.
//!
//! The access view is a signed grant, not a permission by itself. This module
//! binds that grant to the fleet(s) authenticated for the peer, rejects mixed
//! legacy/fleet-scoped grants, and evaluates the canonical resource selector.
//! It is deliberately independent of the transport handshake: the Iroh/mTLS
//! layer supplies `peer_fleets` after verifying the signed membership proof.

use mycelium_peer_protocol::identity::fleet_from_scope;
use mycelium_peer_protocol::{AccessRecord, AccessStatement, ResourceDecision};
use std::collections::BTreeSet;

/// The serving action being authorized. The role is not an ambient capability:
/// a viewer may read, while a mutation requires an editor grant on the exact
/// resource subtree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceAction {
    Read,
    Write,
}

/// Evaluate a signed grant for one read or mutation action.
///
/// This is the narrow policy seam a VFS/Records serving path should call before
/// touching bytes or metadata. It fails closed when the resource has no grant,
/// the role is unknown, the grant is revoked, or the action exceeds the role.
pub fn resource_action_decision(
    record: &AccessRecord,
    peer_fleets: &BTreeSet<String>,
    resource: &str,
    action: ResourceAction,
    at: u64,
    revoked: bool,
) -> Result<ResourceDecision, String> {
    let decision = resource_decision(record, peer_fleets, resource, at, revoked)?;
    let role = decision.role.as_deref().unwrap_or("");
    let allowed = match (role, action) {
        ("viewer", ResourceAction::Read) => true,
        ("editor", ResourceAction::Read | ResourceAction::Write) => true,
        _ => false,
    };
    if allowed {
        Ok(decision)
    } else {
        Err(format!(
            "role-{role}-denied-{}",
            match action {
                ResourceAction::Read => "read",
                ResourceAction::Write => "write",
            }
        ))
    }
}

/// Evaluate one already-retained signed access record for an authenticated peer.
///
/// `peer_fleets` is the verified fleet set from the peer's membership proofs.
/// `revoked` must be supplied by the serving node's canonical revocation view;
/// this function does not maintain a second revocation store.
pub fn resource_decision(
    record: &AccessRecord,
    peer_fleets: &BTreeSet<String>,
    resource: &str,
    at: u64,
    revoked: bool,
) -> Result<ResourceDecision, String> {
    record.verify()?;
    if revoked {
        return Err("grant-revoked".into());
    }
    let AccessStatement::Grant { scopes, .. } = &record.statement else {
        return Err("not-a-resource-grant".into());
    };

    let mut grant_fleets = BTreeSet::new();
    for scope in scopes {
        match fleet_from_scope(scope) {
            Ok(Some(fleet)) => {
                grant_fleets.insert(fleet.as_str().to_owned());
            }
            Ok(None) => {}
            Err(error) => return Err(format!("invalid-fleet-scope: {error}")),
        }
    }
    if grant_fleets.len() > 1 {
        return Err("multiple-fleet-scopes".into());
    }

    if grant_fleets.is_empty() {
        if peer_fleets.len() != 1 {
            return Err("legacy-grant-ambiguous-for-multi-fleet-peer".into());
        }
    } else {
        let fleet = grant_fleets.iter().next().expect("exactly one fleet scope");
        if !peer_fleets.contains(fleet) {
            return Err("grant-fleet-not-authenticated".into());
        }
    }

    let decision = record.statement.resource_decision(resource, at);
    if decision.allowed {
        Ok(decision)
    } else {
        Err(decision.reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use mycelium_peer_protocol::UnixId;
    use std::collections::BTreeMap;

    fn grant(scopes: Vec<&str>, resource_roles: BTreeMap<String, String>) -> AccessRecord {
        let key = SigningKey::from_bytes(&[55; 32]);
        AccessRecord::sign(
            &key,
            AccessStatement::Grant {
                grant_id: "grant-runtime".into(),
                principal: "oidc:https://sso.fpl.dev#avery".into(),
                serial: 1,
                roles: vec!["operator".into()],
                scopes: scopes.into_iter().map(str::to_owned).collect(),
                unix_users: vec!["avery".into()],
                unix_ids: BTreeMap::<String, UnixId>::new(),
                ssh_public_keys: vec![],
                oidc_audiences: vec![],
                oidc_ssh_key_exchange: false,
                resource_roles,
                not_before: 10,
                not_after: 20,
            },
        )
        .unwrap()
    }

    fn roles() -> BTreeMap<String, String> {
        BTreeMap::from([("vfs:desktop/fpl/projects/".into(), "editor".into())])
    }

    #[test]
    fn legacy_grant_is_only_valid_for_one_authenticated_fleet() {
        let record = grant(vec![], roles());
        let one = BTreeSet::from(["fpl".into()]);
        assert_eq!(
            resource_decision(&record, &one, "vfs:desktop/fpl/projects/a", 15, false)
                .unwrap()
                .role
                .as_deref(),
            Some("editor")
        );
        let two = BTreeSet::from(["fpl".into(), "home".into()]);
        assert_eq!(
            resource_decision(&record, &two, "vfs:desktop/fpl/projects/a", 15, false).unwrap_err(),
            "legacy-grant-ambiguous-for-multi-fleet-peer"
        );
    }

    #[test]
    fn fleet_scoped_grant_must_match_the_authenticated_peer() {
        let record = grant(vec!["fleet:fpl"], roles());
        let fpl = BTreeSet::from(["fpl".into()]);
        assert!(resource_decision(&record, &fpl, "vfs:desktop/fpl/projects/a", 15, false).is_ok());
        let home = BTreeSet::from(["home".into()]);
        assert_eq!(
            resource_decision(&record, &home, "vfs:desktop/fpl/projects/a", 15, false).unwrap_err(),
            "grant-fleet-not-authenticated"
        );
    }

    #[test]
    fn viewer_reads_but_cannot_mutate_and_editor_is_subtree_scoped() {
        let viewer = grant(
            vec!["fleet:fpl"],
            BTreeMap::from([("vfs:desktop/fpl/projects/".into(), "viewer".into())]),
        );
        let editor = grant(vec!["fleet:fpl"], roles());
        let fpl = BTreeSet::from(["fpl".into()]);
        assert!(resource_action_decision(
            &viewer,
            &fpl,
            "vfs:desktop/fpl/projects/a",
            ResourceAction::Read,
            15,
            false
        )
        .is_ok());
        assert_eq!(
            resource_action_decision(
                &viewer,
                &fpl,
                "vfs:desktop/fpl/projects/a",
                ResourceAction::Write,
                15,
                false
            )
            .unwrap_err(),
            "role-viewer-denied-write"
        );
        assert!(resource_action_decision(
            &editor,
            &fpl,
            "vfs:desktop/fpl/projects/a",
            ResourceAction::Write,
            15,
            false
        )
        .is_ok());
        assert_eq!(
            resource_action_decision(
                &editor,
                &fpl,
                "vfs:desktop/home/projects/a",
                ResourceAction::Write,
                15,
                false
            )
            .unwrap_err(),
            "no-matching-resource-grant"
        );
    }

    #[test]
    fn revocation_expiry_and_unknown_role_fail_closed_for_actions() {
        let editor = grant(vec!["fleet:fpl"], roles());
        let fpl = BTreeSet::from(["fpl".into()]);
        assert_eq!(
            resource_action_decision(
                &editor,
                &fpl,
                "vfs:desktop/fpl/projects/a",
                ResourceAction::Write,
                15,
                true
            )
            .unwrap_err(),
            "grant-revoked"
        );
        assert_eq!(
            resource_action_decision(
                &editor,
                &fpl,
                "vfs:desktop/fpl/projects/a",
                ResourceAction::Write,
                20,
                false
            )
            .unwrap_err(),
            "grant-expired"
        );
        let unknown = grant(
            vec!["fleet:fpl"],
            BTreeMap::from([("vfs:desktop/fpl/projects/".into(), "admin".into())]),
        );
        assert_eq!(
            resource_action_decision(
                &unknown,
                &fpl,
                "vfs:desktop/fpl/projects/a",
                ResourceAction::Read,
                15,
                false
            )
            .unwrap_err(),
            "role-admin-denied-read"
        );
    }

    #[test]
    fn revocation_ambiguity_and_missing_resource_fail_closed() {
        let record = grant(vec!["fleet:fpl"], roles());
        let fpl = BTreeSet::from(["fpl".into()]);
        assert_eq!(
            resource_decision(&record, &fpl, "vfs:desktop/fpl/projects/a", 15, true).unwrap_err(),
            "grant-revoked"
        );
        assert_eq!(
            resource_decision(&record, &fpl, "records:fpl/crm", 15, false).unwrap_err(),
            "no-matching-resource-grant"
        );
        let two = grant(vec!["fleet:fpl", "fleet:home"], roles());
        assert_eq!(
            resource_decision(&two, &fpl, "vfs:desktop/fpl/projects/a", 15, false).unwrap_err(),
            "multiple-fleet-scopes"
        );
    }
}

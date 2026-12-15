//! Provider-owned ingress lifecycle.
//!
//! This is the native Rust half of the `mycelium:cloud@0.2.0` lifecycle
//! contract. It models observed/desired resources and reuses the existing
//! reconciliation identity rules (`canonical_digest`, action IDs, explicit
//! preconditions/postconditions) without creating a second route registry.
//!
//! Palisade remains the route authority: route operations carry the existing
//! RouteSet generation, readiness and drain semantics. A provider adapter is
//! the only component allowed to talk to Cloudflare/OpenTofu/Palisade, and a
//! Spore names only opaque `soil:creds` references.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::reconcile::canonical_digest;

pub const PROVIDER_PLAN_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderResourceKind {
    CloudflareTunnel,
    CloudflareDns,
    PalisadeRoute,
    MyceliumLease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAction {
    Create,
    Update,
    Adopt,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRisk {
    Strict,
    Fluid,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ProviderResourceId {
    pub kind: ProviderResourceKind,
    pub zone: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderResourceSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub identity: ProviderResourceId,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
    #[serde(default)]
    pub adopt: bool,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    #[serde(default)]
    pub secret_refs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
}

impl ProviderResourceSpec {
    pub fn key(&self) -> &ProviderResourceId {
        &self.identity
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedResource {
    pub resource_id: String,
    pub spec: ProviderResourceSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_by: Option<String>,
    pub generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedState {
    pub revision: u64,
    pub provider_account: String,
    #[serde(default)]
    pub resources: BTreeMap<String, ObservedResource>,
}

impl ObservedState {
    pub fn empty(account: impl Into<String>) -> Self {
        Self {
            revision: 0,
            provider_account: account.into(),
            resources: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAuthorization {
    pub project: String,
    pub actor: String,
    pub namespace: String,
    pub grant_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_from: Option<String>,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub granted_targets: BTreeSet<(String, String)>,
    #[serde(default)]
    pub destinations: BTreeSet<String>,
    #[serde(default)]
    pub zones: BTreeSet<String>,
    #[serde(default)]
    pub resource_kinds: BTreeSet<ProviderResourceKind>,
}

impl ProviderAuthorization {
    pub fn digest(&self) -> String {
        canonical_digest(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderApproval {
    pub plan_digest: String,
    pub grant_digest: String,
    pub approved_by: String,
    #[serde(default)]
    pub destructive_ack: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderOperation {
    pub action: ProviderAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<ProviderResourceSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<ProviderResourceSpec>,
    #[serde(default)]
    pub diff: Vec<FieldChange>,
    #[serde(default)]
    pub destructive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPlan {
    pub base_revision: u64,
    pub provider_account: String,
    pub authorization_digest: String,
    pub desired_digest: String,
    pub operations: Vec<ProviderOperation>,
    pub destructive: bool,
    pub risk: ProviderRisk,
    pub plan_digest: String,
}

impl ProviderPlan {
    pub fn digest(&self) -> &str {
        &self.plan_digest
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderJournalEntry {
    pub sequence: u32,
    pub action: ProviderAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub state: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderApplyResult {
    pub status: String,
    pub plan_digest: String,
    #[serde(default)]
    pub applied: Vec<ProviderOperation>,
    #[serde(default)]
    pub journal: Vec<ProviderJournalEntry>,
    pub readback: ObservedState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderRollbackResult {
    pub status: String,
    pub guaranteed_immediate: bool,
    pub note: String,
    #[serde(default)]
    pub compensated: Vec<ProviderOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<ProviderOperation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PalisadeRouteEffect {
    pub domain: String,
    pub path: String,
    pub addr: String,
    pub generation: u64,
    pub readiness_path: String,
    pub readiness_expect: u16,
    pub drain: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProviderError {
    #[error("authorization denied: {0}")]
    Denied(String),
    #[error("authorization revoked")]
    Revoked,
    #[error("stale plan: {0}")]
    Stale(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("lock held")]
    LockHeld,
    #[error("destructive change requires explicit acknowledgement")]
    DestructiveAcknowledgement,
    #[error("invalid provider plan: {0}")]
    Invalid(String),
    #[error("provider failure: {0}")]
    Provider(String),
    #[error("unsupported provider operation: {0}")]
    Unsupported(String),
}

pub type ProviderResult<T> = Result<T, ProviderError>;

pub trait ProviderAdapter {
    fn account(&self) -> &str;
    fn observe(&self) -> ProviderResult<ObservedState>;
    fn apply(&mut self, operation: &ProviderOperation) -> ProviderResult<ObservedResource>;
    fn lock(&mut self) -> ProviderResult<()>;
    fn unlock(&mut self);
}

pub fn classify_provider_risk(
    surface: &str,
    privileged: bool,
    schema_change: bool,
) -> ProviderRisk {
    const STRICT: &[&str] = &[
        "installer",
        "updater",
        "frontdoor",
        "palisade",
        "myceliumd",
        "loamd",
        "iroh-tun",
        "kernel",
        "fuse",
        "identity",
        "pam",
        "nss",
        "storage-engine",
        "trust-policy",
        "privilege-policy",
        "network-policy",
        "irreversible-migration",
        "cloudflared-connector",
    ];
    if privileged || schema_change || STRICT.contains(&surface) {
        ProviderRisk::Strict
    } else if matches!(surface, "app-route" | "soil-patch") {
        ProviderRisk::Fluid
    } else {
        ProviderRisk::Strict
    }
}

fn field_change(path: &str, before: Option<String>, after: Option<String>) -> FieldChange {
    FieldChange {
        path: path.into(),
        before,
        after,
    }
}

fn attribute_diff(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<FieldChange> {
    let mut changes = Vec::new();
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).cloned().collect();
    for key in keys {
        if before.get(&key) != after.get(&key) {
            changes.push(field_change(
                &format!("attributes.{key}"),
                before.get(&key).cloned(),
                after.get(&key).cloned(),
            ));
        }
    }
    changes
}

fn require_attribute<'a>(spec: &'a ProviderResourceSpec, key: &str) -> ProviderResult<&'a str> {
    spec.attributes
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| ProviderError::Invalid(format!("{} requires `{key}`", spec.identity.name)))
}

fn validate_palisade_route(
    spec: &ProviderResourceSpec,
    observed_generation: Option<u64>,
) -> ProviderResult<()> {
    let generation = require_attribute(spec, "generation")?
        .parse::<u64>()
        .map_err(|_| {
            ProviderError::Invalid("Palisade generation must be a positive integer".into())
        })?;
    if generation == 0 {
        return Err(ProviderError::Invalid(
            "Palisade generation must be positive".into(),
        ));
    }
    if let Some(current) = observed_generation {
        if generation <= current {
            return Err(ProviderError::Stale(format!(
                "Palisade generation {generation} is not newer than observed {current}"
            )));
        }
    }
    let readiness_path = require_attribute(spec, "readiness_path")?;
    if !readiness_path.starts_with('/') || readiness_path.starts_with("//") {
        return Err(ProviderError::Invalid(
            "Palisade readiness path must be an origin path".into(),
        ));
    }
    let readiness_expect = require_attribute(spec, "readiness_expect")?
        .parse::<u16>()
        .map_err(|_| ProviderError::Invalid("readiness_expect must be a status code".into()))?;
    if !(200..400).contains(&readiness_expect) {
        return Err(ProviderError::Invalid(
            "readiness_expect must be a non-error HTTP status".into(),
        ));
    }
    if let Some(drain) = spec.attributes.get("drain") {
        if drain != "in-flight" && drain != "immediate" {
            return Err(ProviderError::Invalid(format!(
                "unsupported drain mode `{drain}`"
            )));
        }
    }
    Ok(())
}

fn validate_authorization(
    spec: &ProviderResourceSpec,
    auth: &ProviderAuthorization,
) -> ProviderResult<()> {
    if auth.revoked {
        return Err(ProviderError::Revoked);
    }
    if spec.owner != auth.project {
        return Err(ProviderError::Denied(format!(
            "resource owner `{}` does not match grant project `{}`",
            spec.owner, auth.project
        )));
    }
    if !auth.resource_kinds.contains(&spec.identity.kind) {
        return Err(ProviderError::Denied(format!(
            "resource kind {:?} is not granted",
            spec.identity.kind
        )));
    }
    if let Some(zone) = &spec.identity.zone {
        if !auth.zones.is_empty() && !auth.zones.contains(zone) {
            return Err(ProviderError::Denied(format!(
                "zone `{zone}` is not granted"
            )));
        }
    }
    if spec.identity.kind == ProviderResourceKind::PalisadeRoute {
        let domain = require_attribute(spec, "domain")?;
        let path = require_attribute(spec, "path")?;
        let upstream = require_attribute(spec, "upstream")?;
        if !auth
            .granted_targets
            .contains(&(domain.to_string(), path.to_string()))
        {
            return Err(ProviderError::Denied(format!(
                "route {domain}{path} is not granted"
            )));
        }
        if !auth.destinations.contains(upstream) {
            return Err(ProviderError::Denied(format!(
                "upstream `{upstream}` is not granted"
            )));
        }
        validate_palisade_route(spec, None)?;
    }
    if spec.identity.kind == ProviderResourceKind::CloudflareTunnel
        && spec.attributes.get("direct").map(String::as_str) == Some("true")
        && spec.attributes.contains_key("via")
    {
        return Err(ProviderError::Invalid(
            "direct Cloudflare -> Boat tunnel must not declare a transit hop".into(),
        ));
    }
    Ok(())
}

pub struct ProviderPlanner {
    provider_account: String,
    risk: ProviderRisk,
}

impl ProviderPlanner {
    pub fn new(provider_account: impl Into<String>, risk: ProviderRisk) -> Self {
        Self {
            provider_account: provider_account.into(),
            risk,
        }
    }

    pub fn plan(
        &self,
        desired: &[ProviderResourceSpec],
        observed: &ObservedState,
        auth: &ProviderAuthorization,
    ) -> ProviderResult<ProviderPlan> {
        if observed.provider_account != self.provider_account {
            return Err(ProviderError::Invalid(format!(
                "observed account `{}` does not match provider account `{}`",
                observed.provider_account, self.provider_account
            )));
        }
        let mut desired_sorted = desired.to_vec();
        desired_sorted.sort_by(|left, right| left.identity.cmp(&right.identity));
        for spec in &desired_sorted {
            validate_authorization(spec, auth)?;
        }

        let by_key: BTreeMap<_, _> = observed
            .resources
            .values()
            .map(|resource| (resource.spec.identity.clone(), resource))
            .collect();
        let by_native: BTreeMap<_, _> = observed
            .resources
            .values()
            .filter_map(|resource| {
                resource
                    .spec
                    .native_id
                    .as_ref()
                    .map(|native| (native.clone(), resource))
            })
            .collect();
        let mut seen = BTreeSet::new();
        let mut operations = Vec::new();

        for spec in &desired_sorted {
            let matched = spec
                .native_id
                .as_ref()
                .and_then(|native| by_native.get(native).copied())
                .or_else(|| by_key.get(&spec.identity).copied());
            let Some(current) = matched else {
                operations.push(ProviderOperation {
                    action: ProviderAction::Create,
                    resource_id: None,
                    before: None,
                    after: Some(spec.clone()),
                    diff: Vec::new(),
                    destructive: false,
                });
                continue;
            };
            seen.insert(current.resource_id.clone());
            if spec.adopt && current.managed_by.as_deref() != Some(spec.owner.as_str()) {
                operations.push(ProviderOperation {
                    action: ProviderAction::Adopt,
                    resource_id: Some(current.resource_id.clone()),
                    before: Some(current.spec.clone()),
                    after: Some(spec.clone()),
                    diff: vec![field_change(
                        "managed_by",
                        current.managed_by.clone(),
                        Some(spec.owner.clone()),
                    )],
                    destructive: false,
                });
                continue;
            }
            let mut diff = attribute_diff(&current.spec.attributes, &spec.attributes);
            if current.spec.identity.kind == ProviderResourceKind::PalisadeRoute {
                if let (Some(before), Some(after)) = (
                    current.spec.attributes.get("auth"),
                    spec.attributes.get("auth"),
                ) {
                    if before != after {
                        return Err(ProviderError::Denied(
                            "IaC cannot alter configured route authentication".into(),
                        ));
                    }
                }
                if !diff.is_empty() {
                    let observed_generation = current
                        .spec
                        .attributes
                        .get("generation")
                        .and_then(|value| value.parse().ok())
                        .or(Some(current.generation));
                    validate_palisade_route(spec, observed_generation)?;
                }
            }
            if current.spec.secret_refs != spec.secret_refs {
                diff.push(field_change(
                    "secret_refs",
                    Some(format!("{:?}", current.spec.secret_refs)),
                    Some(format!("{:?}", spec.secret_refs)),
                ));
            }
            if current.spec.owner != spec.owner {
                diff.push(field_change(
                    "owner",
                    Some(current.spec.owner.clone()),
                    Some(spec.owner.clone()),
                ));
            }
            if !diff.is_empty() {
                operations.push(ProviderOperation {
                    action: ProviderAction::Update,
                    resource_id: Some(current.resource_id.clone()),
                    before: Some(current.spec.clone()),
                    after: Some(spec.clone()),
                    diff,
                    destructive: false,
                });
            }
        }

        for resource in observed.resources.values() {
            if seen.contains(&resource.resource_id) {
                continue;
            }
            if resource.managed_by.as_deref() != Some(auth.project.as_str()) {
                continue;
            }
            operations.push(ProviderOperation {
                action: ProviderAction::Delete,
                resource_id: Some(resource.resource_id.clone()),
                before: Some(resource.spec.clone()),
                after: None,
                diff: Vec::new(),
                destructive: true,
            });
        }

        let destructive = operations.iter().any(|operation| operation.destructive);
        let desired_digest = canonical_digest(&desired_sorted);
        let authorization_digest = auth.digest();
        let plan_digest = canonical_digest(&(
            PROVIDER_PLAN_SCHEMA_VERSION,
            observed.revision,
            &self.provider_account,
            &desired_digest,
            &authorization_digest,
            &operations,
            destructive,
            self.risk,
        ));
        Ok(ProviderPlan {
            base_revision: observed.revision,
            provider_account: self.provider_account.clone(),
            authorization_digest,
            desired_digest,
            operations,
            destructive,
            risk: self.risk,
            plan_digest,
        })
    }
}

pub struct ProviderApplier;

impl ProviderApplier {
    pub fn apply(
        plan: &ProviderPlan,
        approval: &ProviderApproval,
        auth: &ProviderAuthorization,
        provider: &mut dyn ProviderAdapter,
    ) -> ProviderResult<ProviderApplyResult> {
        if auth.revoked {
            return Err(ProviderError::Revoked);
        }
        if approval.plan_digest != plan.plan_digest {
            return Err(ProviderError::Stale(
                "approval does not bind this plan digest".into(),
            ));
        }
        if approval.grant_digest != auth.grant_digest {
            return Err(ProviderError::Stale(
                "approval does not bind the verified grant".into(),
            ));
        }
        if plan.destructive && !approval.destructive_ack {
            return Err(ProviderError::DestructiveAcknowledgement);
        }
        if auth.digest() != plan.authorization_digest {
            return Err(ProviderError::Stale(
                "authorization snapshot changed after planning".into(),
            ));
        }
        if provider.account() != plan.provider_account {
            return Err(ProviderError::Invalid(
                "provider account changed after planning".into(),
            ));
        }
        provider.lock()?;
        let result = Self::apply_locked(plan, provider);
        provider.unlock();
        result
    }

    fn apply_locked(
        plan: &ProviderPlan,
        provider: &mut dyn ProviderAdapter,
    ) -> ProviderResult<ProviderApplyResult> {
        let current = provider.observe()?;
        if current.revision != plan.base_revision {
            return Err(ProviderError::Stale(format!(
                "base revision {} != current {}",
                plan.base_revision, current.revision
            )));
        }
        if plan.operations.is_empty() {
            return Ok(ProviderApplyResult {
                status: "noop".into(),
                plan_digest: plan.plan_digest.clone(),
                applied: Vec::new(),
                journal: Vec::new(),
                readback: current,
                error: None,
            });
        }
        let mut applied = Vec::new();
        let mut journal = Vec::new();
        for (index, operation) in plan.operations.iter().enumerate() {
            let sequence = (index + 1) as u32;
            journal.push(ProviderJournalEntry {
                sequence,
                action: operation.action,
                resource_id: operation.resource_id.clone(),
                state: "started".into(),
                detail: String::new(),
            });
            match provider.apply(operation) {
                Ok(_) => {
                    journal.push(ProviderJournalEntry {
                        sequence,
                        action: operation.action,
                        resource_id: operation.resource_id.clone(),
                        state: "applied".into(),
                        detail: String::new(),
                    });
                    applied.push(operation.clone());
                }
                Err(error) => {
                    let message = error.to_string();
                    journal.push(ProviderJournalEntry {
                        sequence,
                        action: operation.action,
                        resource_id: operation.resource_id.clone(),
                        state: "failed".into(),
                        detail: message.clone(),
                    });
                    let readback = provider
                        .observe()
                        .unwrap_or_else(|_| ObservedState::empty(plan.provider_account.clone()));
                    return Ok(ProviderApplyResult {
                        status: "partial".into(),
                        plan_digest: plan.plan_digest.clone(),
                        applied,
                        journal,
                        readback,
                        error: Some(message),
                    });
                }
            }
        }
        let readback = provider.observe()?;
        Ok(ProviderApplyResult {
            status: "applied".into(),
            plan_digest: plan.plan_digest.clone(),
            applied,
            journal,
            readback,
            error: None,
        })
    }

    pub fn replan(
        plan: &ProviderPlan,
        auth: &ProviderAuthorization,
        provider: &dyn ProviderAdapter,
        risk: ProviderRisk,
    ) -> ProviderResult<ProviderPlan> {
        let observed = provider.observe()?;
        ProviderPlanner::new(plan.provider_account.clone(), risk).plan(
            &plan_desired(plan),
            &observed,
            auth,
        )
    }

    pub fn rollback(
        _plan: &ProviderPlan,
        result: &ProviderApplyResult,
        auth: &ProviderAuthorization,
        provider: &mut dyn ProviderAdapter,
    ) -> ProviderResult<ProviderRollbackResult> {
        if auth.revoked {
            return Err(ProviderError::Revoked);
        }
        provider.lock()?;
        let mut compensated = Vec::new();
        for operation in result.applied.iter().rev() {
            let inverse = match operation.action {
                ProviderAction::Create => ProviderOperation {
                    action: ProviderAction::Delete,
                    resource_id: result
                        .readback
                        .resources
                        .values()
                        .find(|resource| {
                            resource.spec.identity == operation.after.as_ref().unwrap().identity
                                && resource.managed_by.as_deref()
                                    == Some(operation.after.as_ref().unwrap().owner.as_str())
                        })
                        .map(|resource| resource.resource_id.clone()),
                    before: None,
                    after: None,
                    diff: Vec::new(),
                    destructive: true,
                },
                ProviderAction::Update | ProviderAction::Adopt => ProviderOperation {
                    action: ProviderAction::Update,
                    resource_id: operation.resource_id.clone(),
                    before: None,
                    after: operation.before.clone(),
                    diff: Vec::new(),
                    destructive: false,
                },
                ProviderAction::Delete => ProviderOperation {
                    action: ProviderAction::Create,
                    resource_id: None,
                    before: None,
                    after: operation.before.clone(),
                    diff: Vec::new(),
                    destructive: false,
                },
            };
            if let Err(error) = provider.apply(&inverse) {
                provider.unlock();
                return Ok(ProviderRollbackResult {
                    status: "partial".into(),
                    guaranteed_immediate: false,
                    note: format!("compensation stopped: {error}"),
                    compensated,
                    failed: Some(operation.clone()),
                });
            }
            compensated.push(inverse);
        }
        provider.unlock();
        let dns_touched = result.applied.iter().any(|operation| {
            operation
                .after
                .as_ref()
                .is_some_and(|spec| spec.identity.kind == ProviderResourceKind::CloudflareDns)
                || operation
                    .before
                    .as_ref()
                    .is_some_and(|spec| spec.identity.kind == ProviderResourceKind::CloudflareDns)
        });
        Ok(ProviderRollbackResult {
            status: "compensated".into(),
            guaranteed_immediate: !dns_touched,
            note: if dns_touched {
                "DNS changes are compensated at the provider API; resolution/cache convergence is not instant."
                    .into()
            } else {
                "provider compensation applied in reverse order".into()
            },
            compensated,
            failed: None,
        })
    }
}

fn plan_desired(plan: &ProviderPlan) -> Vec<ProviderResourceSpec> {
    let mut desired: BTreeMap<ProviderResourceId, ProviderResourceSpec> = BTreeMap::new();
    for operation in &plan.operations {
        if let Some(after) = &operation.after {
            desired.insert(after.identity.clone(), after.clone());
        }
    }
    // A no-op/replan can only rebuild desired from the current operations; the
    // caller should keep the original desired state for a fresh plan.
    desired.into_values().collect()
}

pub fn palisade_effects(plan: &ProviderPlan) -> ProviderResult<Vec<PalisadeRouteEffect>> {
    let mut effects = Vec::new();
    for operation in &plan.operations {
        let Some(spec) = &operation.after else {
            continue;
        };
        if spec.identity.kind != ProviderResourceKind::PalisadeRoute {
            continue;
        }
        effects.push(PalisadeRouteEffect {
            domain: require_attribute(spec, "domain")?.to_string(),
            path: require_attribute(spec, "path")?.to_string(),
            addr: require_attribute(spec, "upstream")?.to_string(),
            generation: require_attribute(spec, "generation")?
                .parse()
                .map_err(|_| {
                    ProviderError::Invalid("Palisade generation must be an integer".into())
                })?,
            readiness_path: require_attribute(spec, "readiness_path")?.to_string(),
            readiness_expect: require_attribute(spec, "readiness_expect")?
                .parse()
                .map_err(|_| {
                    ProviderError::Invalid("readiness_expect must be a status code".into())
                })?,
            drain: spec
                .attributes
                .get("drain")
                .cloned()
                .unwrap_or_else(|| "in-flight".into()),
        });
    }
    Ok(effects)
}

#[derive(Default)]
pub struct MockProvider {
    account: String,
    resources: BTreeMap<String, ObservedResource>,
    revision: u64,
    next_id: u64,
    locked: bool,
    failures: BTreeSet<(ProviderAction, String)>,
}

impl MockProvider {
    pub fn new(account: impl Into<String>) -> Self {
        Self {
            account: account.into(),
            ..Self::default()
        }
    }

    pub fn with_unmanaged(mut self, spec: ProviderResourceSpec) -> (Self, ObservedResource) {
        let resource = self.insert_unmanaged(spec);
        (self, resource)
    }

    pub fn inject_unmanaged(&mut self, spec: ProviderResourceSpec) -> ObservedResource {
        self.insert_unmanaged(spec)
    }

    fn insert_unmanaged(&mut self, spec: ProviderResourceSpec) -> ObservedResource {
        let id = self.new_id(&spec);
        self.revision += 1;
        let resource = ObservedResource {
            resource_id: id.clone(),
            spec,
            managed_by: None,
            generation: self.revision,
        };
        self.resources.insert(id, resource.clone());
        resource
    }

    pub fn inject_failure(&mut self, action: ProviderAction, name: impl Into<String>) {
        self.failures.insert((action, name.into()));
    }

    pub fn clear_failures(&mut self) {
        self.failures.clear();
    }

    pub fn inject_external_update(
        &mut self,
        resource_id: &str,
        attributes: BTreeMap<String, String>,
    ) {
        self.revision += 1;
        if let Some(resource) = self.resources.get_mut(resource_id) {
            resource.spec.attributes = attributes;
            resource.generation = self.revision;
        }
    }

    fn new_id(&mut self, spec: &ProviderResourceSpec) -> String {
        self.next_id += 1;
        format!(
            "{:?}:{}:{}:{}",
            spec.identity.kind,
            spec.identity.zone.as_deref().unwrap_or("-"),
            spec.identity.name,
            self.next_id
        )
    }
}

impl ProviderAdapter for MockProvider {
    fn account(&self) -> &str {
        &self.account
    }

    fn observe(&self) -> ProviderResult<ObservedState> {
        Ok(ObservedState {
            revision: self.revision,
            provider_account: self.account.clone(),
            resources: self.resources.clone(),
        })
    }

    fn apply(&mut self, operation: &ProviderOperation) -> ProviderResult<ObservedResource> {
        if !self.locked {
            return Err(ProviderError::LockHeld);
        }
        let name = operation
            .after
            .as_ref()
            .map(|spec| spec.identity.name.clone())
            .or_else(|| {
                operation
                    .before
                    .as_ref()
                    .map(|spec| spec.identity.name.clone())
            })
            .unwrap_or_default();
        if self.failures.contains(&(operation.action, name)) {
            return Err(ProviderError::Provider(format!(
                "injected {:?} failure",
                operation.action
            )));
        }
        match operation.action {
            ProviderAction::Create => {
                let spec = operation
                    .after
                    .clone()
                    .ok_or_else(|| ProviderError::Invalid("create requires after".into()))?;
                let id = self.new_id(&spec);
                self.revision += 1;
                let resource = ObservedResource {
                    resource_id: id.clone(),
                    spec: spec.clone(),
                    managed_by: Some(spec.owner.clone()),
                    generation: self.revision,
                };
                self.resources.insert(id, resource.clone());
                Ok(resource)
            }
            ProviderAction::Update => {
                let resource_id = operation
                    .resource_id
                    .as_ref()
                    .ok_or_else(|| ProviderError::Invalid("update requires resource id".into()))?;
                let spec = operation
                    .after
                    .clone()
                    .ok_or_else(|| ProviderError::Invalid("update requires after".into()))?;
                let current = self
                    .resources
                    .get_mut(resource_id)
                    .ok_or_else(|| ProviderError::Provider("resource not found".into()))?;
                current.spec = spec;
                self.revision += 1;
                current.generation = self.revision;
                Ok(current.clone())
            }
            ProviderAction::Adopt => {
                let resource_id = operation
                    .resource_id
                    .as_ref()
                    .ok_or_else(|| ProviderError::Invalid("adopt requires resource id".into()))?;
                let spec = operation
                    .after
                    .clone()
                    .ok_or_else(|| ProviderError::Invalid("adopt requires after".into()))?;
                let owner = spec.owner.clone();
                let current = self
                    .resources
                    .get_mut(resource_id)
                    .ok_or_else(|| ProviderError::Provider("resource not found".into()))?;
                current.spec = spec;
                current.managed_by = Some(owner);
                self.revision += 1;
                current.generation = self.revision;
                Ok(current.clone())
            }
            ProviderAction::Delete => {
                let resource_id = operation
                    .resource_id
                    .as_ref()
                    .ok_or_else(|| ProviderError::Invalid("delete requires resource id".into()))?;
                let resource = self
                    .resources
                    .remove(resource_id)
                    .ok_or_else(|| ProviderError::Provider("resource not found".into()))?;
                self.revision += 1;
                Ok(resource)
            }
        }
    }

    fn lock(&mut self) -> ProviderResult<()> {
        if self.locked {
            return Err(ProviderError::LockHeld);
        }
        self.locked = true;
        Ok(())
    }

    fn unlock(&mut self) {
        self.locked = false;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait HttpTransport {
    fn send(&mut self, request: &HttpRequest) -> ProviderResult<HttpResponse>;
}

fn http_error(response: &HttpResponse, operation: &str) -> ProviderError {
    ProviderError::Provider(format!(
        "{operation} returned HTTP {}: {}",
        response.status,
        response.body.chars().take(240).collect::<String>()
    ))
}

fn auth_headers(token: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("authorization".into(), format!("Bearer {token}")),
        ("accept".into(), "application/json".into()),
    ])
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PalisadeState {
    #[serde(default)]
    sources: BTreeMap<String, PalisadeAccepted>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PalisadeAccepted {
    generation: u64,
    #[serde(default)]
    digest: String,
    routes: PalisadeRouteSet,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PalisadeRouteSet {
    source: String,
    source_name: String,
    route_host: String,
    generation: u64,
    #[serde(default)]
    routes: Vec<PalisadeRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PalisadeRoute {
    source_name: String,
    route_host: String,
    #[serde(default)]
    vm: String,
    #[serde(default)]
    service_id: String,
    #[serde(default)]
    service_name: String,
    domain: String,
    path: String,
    addr: String,
    #[serde(default)]
    use_tls: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tls_domain_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    readiness: Option<PalisadeReadiness>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PalisadeReadiness {
    path: String,
    expected_status: u16,
}

pub struct PalisadeRouteReceiverAdapter<T: HttpTransport> {
    transport: T,
    endpoint: String,
    token: String,
    state_path: PathBuf,
    account: String,
    project: String,
    source: String,
    source_name: String,
    route_host: String,
    locked: bool,
}

impl<T: HttpTransport> PalisadeRouteReceiverAdapter<T> {
    pub fn new(
        transport: T,
        endpoint: impl Into<String>,
        token: impl Into<String>,
        state_path: impl Into<PathBuf>,
        account: impl Into<String>,
        project: impl Into<String>,
        source_name: impl Into<String>,
    ) -> Self {
        let source_name = source_name.into();
        Self {
            transport,
            endpoint: endpoint.into().trim_end_matches('/').into(),
            token: token.into(),
            state_path: state_path.into(),
            account: account.into(),
            project: project.into(),
            source: source_name.clone(),
            source_name,
            route_host: "native".into(),
            locked: false,
        }
    }

    fn read_state(&self) -> ProviderResult<PalisadeState> {
        match std::fs::read(&self.state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                ProviderError::Provider(format!("invalid Palisade state: {error}"))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(PalisadeState {
                sources: BTreeMap::new(),
            }),
            Err(error) => Err(ProviderError::Provider(format!(
                "read Palisade state {}: {error}",
                self.state_path.display()
            ))),
        }
    }

    fn accepted(&self) -> ProviderResult<Option<PalisadeAccepted>> {
        Ok(self.read_state()?.sources.get(&self.source_name).cloned())
    }

    fn route_to_spec(&self, route: &PalisadeRoute) -> ProviderResourceSpec {
        let name = format!("{}{}", route.domain, route.path);
        let mut attributes = BTreeMap::from([
            ("domain".into(), route.domain.clone()),
            ("path".into(), route.path.clone()),
            ("upstream".into(), route.addr.clone()),
            ("auth".into(), "none".into()),
            ("drain".into(), "in-flight".into()),
        ]);
        if route.route_host != self.route_host {
            attributes.insert("route_host".into(), route.route_host.clone());
        }
        if let Some(readiness) = &route.readiness {
            attributes.insert("readiness_path".into(), readiness.path.clone());
            attributes.insert(
                "readiness_expect".into(),
                readiness.expected_status.to_string(),
            );
        }
        ProviderResourceSpec {
            id: Some(format!("palisade:{}:{name}", self.source_name)),
            identity: ProviderResourceId {
                kind: ProviderResourceKind::PalisadeRoute,
                zone: None,
                name,
            },
            owner: self.project.clone(),
            native_id: Some(route.domain.clone()),
            adopt: true,
            attributes,
            secret_refs: BTreeMap::new(),
            site: None,
        }
    }

    fn apply_route_set(
        &mut self,
        operation: &ProviderOperation,
    ) -> ProviderResult<ObservedResource> {
        let current = self.accepted()?.unwrap_or(PalisadeAccepted {
            generation: 0,
            digest: String::new(),
            routes: PalisadeRouteSet {
                source: self.source.clone(),
                source_name: self.source_name.clone(),
                route_host: self.route_host.clone(),
                generation: 0,
                routes: Vec::new(),
            },
        });
        let target = operation
            .after
            .as_ref()
            .or(operation.before.as_ref())
            .ok_or_else(|| ProviderError::Invalid("Palisade operation needs a route".into()))?;
        let target_domain = require_attribute(target, "domain")?;
        let target_path = require_attribute(target, "path")?;
        let mut routes = current.routes.routes.clone();
        routes.retain(|route| !(route.domain == target_domain && route.path == target_path));
        if operation.action != ProviderAction::Delete {
            let after = operation
                .after
                .as_ref()
                .ok_or_else(|| ProviderError::Invalid("Palisade mutation needs after".into()))?;
            routes.push(self.route_from_spec(after)?);
        }
        let generation = operation
            .after
            .as_ref()
            .or(operation.before.as_ref())
            .and_then(|spec| spec.attributes.get("generation"))
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(current.generation + 1);
        if generation <= current.generation {
            return Err(ProviderError::Stale(format!(
                "Palisade generation {generation} is not newer than {}",
                current.generation
            )));
        }
        let set = PalisadeRouteSet {
            source: self.source.clone(),
            source_name: self.source_name.clone(),
            route_host: self.route_host.clone(),
            generation,
            routes,
        };
        let body = serde_json::to_string(&set)
            .map_err(|error| ProviderError::Provider(format!("serialize RouteSet: {error}")))?;
        let request = HttpRequest {
            method: "POST".into(),
            url: format!("{}/deploy/routes", self.endpoint),
            headers: BTreeMap::from([
                ("authorization".into(), format!("Bearer {}", self.token)),
                ("content-type".into(), "application/json".into()),
            ]),
            body: Some(body),
        };
        let response = self.transport.send(&request)?;
        if response.status != 200 {
            return Err(http_error(&response, "Palisade route publication"));
        }
        self.observe()?
            .resources
            .into_values()
            .find(|resource| resource.spec.identity.name == format!("{target_domain}{target_path}"))
            .ok_or_else(|| {
                ProviderError::Provider(
                    "Palisade accepted response but route is not in readback".into(),
                )
            })
    }

    fn route_from_spec(&self, spec: &ProviderResourceSpec) -> ProviderResult<PalisadeRoute> {
        let readiness = match (
            spec.attributes.get("readiness_path"),
            spec.attributes.get("readiness_expect"),
        ) {
            (Some(path), Some(expected)) => Some(PalisadeReadiness {
                path: path.clone(),
                expected_status: expected.parse().map_err(|_| {
                    ProviderError::Invalid("readiness_expect must be a status code".into())
                })?,
            }),
            _ => None,
        };
        Ok(PalisadeRoute {
            source_name: self.source_name.clone(),
            route_host: spec
                .attributes
                .get("route_host")
                .cloned()
                .unwrap_or_else(|| self.route_host.clone()),
            vm: "native".into(),
            service_id: "native".into(),
            service_name: "http".into(),
            domain: require_attribute(spec, "domain")?.into(),
            path: require_attribute(spec, "path")?.into(),
            addr: require_attribute(spec, "upstream")?.into(),
            use_tls: spec.attributes.get("use_tls").map(String::as_str) == Some("true"),
            tls_domain_override: spec.attributes.get("tls_domain_override").cloned(),
            readiness,
        })
    }
}

impl<T: HttpTransport> ProviderAdapter for PalisadeRouteReceiverAdapter<T> {
    fn account(&self) -> &str {
        &self.account
    }

    fn observe(&self) -> ProviderResult<ObservedState> {
        let accepted = self.accepted()?;
        let mut resources = BTreeMap::new();
        if let Some(accepted) = accepted {
            for route in &accepted.routes.routes {
                let mut spec = self.route_to_spec(route);
                spec.attributes
                    .insert("generation".into(), accepted.generation.to_string());
                let resource = ObservedResource {
                    resource_id: format!(
                        "palisade:{}:{}{}",
                        self.source_name, route.domain, route.path
                    ),
                    spec,
                    managed_by: Some(self.project.clone()),
                    generation: accepted.generation,
                };
                resources.insert(resource.resource_id.clone(), resource);
            }
        }
        Ok(ObservedState {
            revision: resources
                .values()
                .map(|resource| resource.generation)
                .max()
                .unwrap_or(0),
            provider_account: self.account.clone(),
            resources,
        })
    }

    fn apply(&mut self, operation: &ProviderOperation) -> ProviderResult<ObservedResource> {
        if !self.locked {
            return Err(ProviderError::LockHeld);
        }
        if operation
            .after
            .as_ref()
            .or(operation.before.as_ref())
            .is_none_or(|spec| spec.identity.kind != ProviderResourceKind::PalisadeRoute)
        {
            return Err(ProviderError::Unsupported(
                "Palisade adapter only applies palisade-route resources".into(),
            ));
        }
        self.apply_route_set(operation)
    }

    fn lock(&mut self) -> ProviderResult<()> {
        if self.locked {
            return Err(ProviderError::LockHeld);
        }
        self.locked = true;
        Ok(())
    }

    fn unlock(&mut self) {
        self.locked = false;
    }
}

pub struct CloudflareReadOnlyAdapter<T: HttpTransport> {
    transport: RefCell<T>,
    endpoint: String,
    token: String,
    account: String,
    zones: Vec<String>,
}

impl<T: HttpTransport> CloudflareReadOnlyAdapter<T> {
    pub fn new(
        transport: T,
        endpoint: impl Into<String>,
        token: impl Into<String>,
        account: impl Into<String>,
        zones: Vec<String>,
    ) -> Self {
        Self {
            transport: RefCell::new(transport),
            endpoint: endpoint.into().trim_end_matches('/').into(),
            token: token.into(),
            account: account.into(),
            zones,
        }
    }

    fn get(&self, url: String, operation: &str) -> ProviderResult<serde_json::Value> {
        let response = self.transport.borrow_mut().send(&HttpRequest {
            method: "GET".into(),
            url,
            headers: auth_headers(&self.token),
            body: None,
        })?;
        if response.status != 200 {
            return Err(http_error(&response, operation));
        }
        serde_json::from_str(&response.body)
            .map_err(|error| ProviderError::Provider(format!("{operation} invalid JSON: {error}")))
    }
}

impl<T: HttpTransport> ProviderAdapter for CloudflareReadOnlyAdapter<T> {
    fn account(&self) -> &str {
        &self.account
    }

    fn observe(&self) -> ProviderResult<ObservedState> {
        self.observe_inner()
    }

    fn apply(&mut self, _operation: &ProviderOperation) -> ProviderResult<ObservedResource> {
        Err(ProviderError::Unsupported(
            "Cloudflare read-only adapter cannot apply".into(),
        ))
    }

    fn lock(&mut self) -> ProviderResult<()> {
        Ok(())
    }

    fn unlock(&mut self) {}
}

impl<T: HttpTransport> CloudflareReadOnlyAdapter<T> {
    pub fn observe_inner(&self) -> ProviderResult<ObservedState> {
        let mut resources = BTreeMap::new();
        for zone in self.zones.clone() {
            let zones = self.get(
                format!("{}/zones?name={}", self.endpoint, percent_encode(&zone)),
                "Cloudflare zone lookup",
            )?;
            let zone_id = zones["result"]
                .as_array()
                .and_then(|items| items.first())
                .and_then(|item| item["id"].as_str())
                .ok_or_else(|| ProviderError::Provider(format!("zone {zone} not visible")))?;
            let records = self.get(
                format!("{}/zones/{zone_id}/dns_records?per_page=100", self.endpoint),
                "Cloudflare DNS read",
            )?;
            let Some(items) = records["result"].as_array() else {
                return Err(ProviderError::Provider(
                    "Cloudflare DNS response has no result array".into(),
                ));
            };
            for record in items {
                let id = record["id"].as_str().unwrap_or_default();
                let name = record["name"].as_str().unwrap_or_default();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                let record_type = record["type"].as_str().unwrap_or_default();
                let mut attributes = BTreeMap::from([
                    ("type".into(), record_type.into()),
                    (
                        "content".into(),
                        record["content"].as_str().unwrap_or_default().into(),
                    ),
                    (
                        "proxied".into(),
                        record["proxied"].as_bool().unwrap_or(false).to_string(),
                    ),
                    (
                        "ttl".into(),
                        record["ttl"].as_u64().unwrap_or(1).to_string(),
                    ),
                ]);
                if let Some(priority) = record["priority"].as_u64() {
                    attributes.insert("priority".into(), priority.to_string());
                }
                let spec = ProviderResourceSpec {
                    id: Some(id.into()),
                    identity: ProviderResourceId {
                        kind: ProviderResourceKind::CloudflareDns,
                        zone: Some(zone.clone()),
                        name: name.into(),
                    },
                    owner: self.account.clone(),
                    native_id: Some(id.into()),
                    adopt: true,
                    attributes,
                    secret_refs: BTreeMap::new(),
                    site: None,
                };
                resources.insert(
                    id.into(),
                    ObservedResource {
                        resource_id: id.into(),
                        spec,
                        managed_by: None,
                        generation: record["modified_on"]
                            .as_str()
                            .map(stable_generation)
                            .unwrap_or(1),
                    },
                );
            }
        }
        Ok(ObservedState {
            revision: resources.len() as u64,
            provider_account: self.account.clone(),
            resources,
        })
    }
}

fn stable_generation(value: &str) -> u64 {
    let hash = canonical_digest(&value);
    u64::from_str_radix(&hash[..16], 16).unwrap_or(1)
}

fn percent_encode(value: &str) -> String {
    value
        .bytes()
        .flat_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                vec![byte as char]
            }
            _ => format!("%{byte:02X}").chars().collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "cloudflare:acct-1";

    fn auth() -> ProviderAuthorization {
        ProviderAuthorization {
            project: "sites".into(),
            actor: "founder@example".into(),
            namespace: "player".into(),
            grant_digest: "grant-sha256".into(),
            delegated_from: None,
            revoked: false,
            granted_targets: BTreeSet::from([("app.example".into(), "/".into())]),
            destinations: BTreeSet::from(["127.0.0.1:8080".into()]),
            zones: BTreeSet::from(["example".into()]),
            resource_kinds: BTreeSet::from([
                ProviderResourceKind::CloudflareTunnel,
                ProviderResourceKind::CloudflareDns,
                ProviderResourceKind::PalisadeRoute,
                ProviderResourceKind::MyceliumLease,
            ]),
        }
    }

    fn approval(plan: &ProviderPlan, auth: &ProviderAuthorization) -> ProviderApproval {
        ProviderApproval {
            plan_digest: plan.plan_digest.clone(),
            grant_digest: auth.grant_digest.clone(),
            approved_by: "founder@example".into(),
            destructive_ack: false,
        }
    }

    fn dns(name: &str, content: &str) -> ProviderResourceSpec {
        ProviderResourceSpec {
            id: None,
            identity: ProviderResourceId {
                kind: ProviderResourceKind::CloudflareDns,
                zone: Some("example".into()),
                name: name.into(),
            },
            owner: "sites".into(),
            native_id: None,
            adopt: false,
            attributes: BTreeMap::from([
                ("type".into(), "CNAME".into()),
                ("content".into(), content.into()),
                ("proxied".into(), "true".into()),
                ("ttl".into(), "auto".into()),
            ]),
            secret_refs: BTreeMap::new(),
            site: Some("fpl".into()),
        }
    }

    fn tunnel(native_id: Option<&str>, adopt: bool) -> ProviderResourceSpec {
        ProviderResourceSpec {
            id: None,
            identity: ProviderResourceId {
                kind: ProviderResourceKind::CloudflareTunnel,
                zone: Some("example".into()),
                name: "studio-ingress".into(),
            },
            owner: "sites".into(),
            native_id: native_id.map(str::to_string),
            adopt,
            attributes: BTreeMap::from([
                ("account".into(), "acct-1".into()),
                ("direct".into(), "true".into()),
            ]),
            secret_refs: BTreeMap::from([(
                "token".into(),
                "geode://fungos/cloudflare/tunnel-token".into(),
            )]),
            site: Some("fpl".into()),
        }
    }

    fn route(generation: &str, path: &str) -> ProviderResourceSpec {
        ProviderResourceSpec {
            id: None,
            identity: ProviderResourceId {
                kind: ProviderResourceKind::PalisadeRoute,
                zone: None,
                name: format!("app.example{path}"),
            },
            owner: "sites".into(),
            native_id: None,
            adopt: false,
            attributes: BTreeMap::from([
                ("domain".into(), "app.example".into()),
                ("path".into(), path.into()),
                ("upstream".into(), "127.0.0.1:8080".into()),
                ("auth".into(), "none".into()),
                ("generation".into(), generation.into()),
                ("readiness_path".into(), "/healthz".into()),
                ("readiness_expect".into(), "204".into()),
                ("drain".into(), "in-flight".into()),
            ]),
            secret_refs: BTreeMap::new(),
            site: Some("fpl".into()),
        }
    }

    #[test]
    fn approval_binds_plan_and_verified_grant_digest() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let auth = auth();
        let plan = planner
            .plan(
                &[dns("app.example", "sites.fpl.dev")],
                &provider.observe().unwrap(),
                &auth,
            )
            .unwrap();
        let mut wrong_plan = approval(&plan, &auth);
        wrong_plan.plan_digest = "0".repeat(64);
        assert!(matches!(
            ProviderApplier::apply(&plan, &wrong_plan, &auth, &mut provider).unwrap_err(),
            ProviderError::Stale(_)
        ));
        let mut wrong_grant = approval(&plan, &auth);
        wrong_grant.grant_digest = "other-grant".into();
        assert!(matches!(
            ProviderApplier::apply(&plan, &wrong_grant, &auth, &mut provider).unwrap_err(),
            ProviderError::Stale(_)
        ));
    }

    #[test]
    fn route_auth_policy_cannot_be_changed() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Strict);
        let auth = auth();
        let create = planner
            .plan(&[route("1", "/")], &provider.observe().unwrap(), &auth)
            .unwrap();
        let applied =
            ProviderApplier::apply(&create, &approval(&create, &auth), &auth, &mut provider)
                .unwrap();
        let mut changed = route("2", "/");
        changed.attributes.insert("auth".into(), "vouch".into());
        let error = planner
            .plan(&[changed], &applied.readback, &auth)
            .unwrap_err();
        assert!(matches!(error, ProviderError::Denied(_)));
    }

    #[test]
    fn provider_account_mismatch_is_rejected() {
        let provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new("cloudflare:other-account", ProviderRisk::Fluid);
        let error = planner
            .plan(
                &[dns("app.example", "sites.fpl.dev")],
                &provider.observe().unwrap(),
                &auth(),
            )
            .unwrap_err();
        assert!(matches!(error, ProviderError::Invalid(_)));
    }

    #[test]
    fn noop_plan_and_apply() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let desired = vec![dns("app.example", "sites.fpl.dev")];
        let plan = planner
            .plan(&desired, &provider.observe().unwrap(), &auth())
            .unwrap();
        let result =
            ProviderApplier::apply(&plan, &approval(&plan, &auth()), &auth(), &mut provider)
                .unwrap();
        assert_eq!(result.status, "applied");
        let replan = planner.plan(&desired, &result.readback, &auth()).unwrap();
        assert!(replan.operations.is_empty());
        let noop =
            ProviderApplier::apply(&replan, &approval(&replan, &auth()), &auth(), &mut provider)
                .unwrap();
        assert_eq!(noop.status, "noop");
    }

    #[test]
    fn update_and_adopt_bind_provider_ids() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let existing = provider.inject_unmanaged(tunnel(Some("tunnel-native-1"), false));
        let desired_tunnel = tunnel(Some("tunnel-native-1"), true);
        let plan = planner
            .plan(
                &[
                    desired_tunnel.clone(),
                    dns("app.example", "old.sites.fpl.dev"),
                ],
                &provider.observe().unwrap(),
                &auth(),
            )
            .unwrap();
        let result =
            ProviderApplier::apply(&plan, &approval(&plan, &auth()), &auth(), &mut provider)
                .unwrap();
        assert_eq!(result.status, "applied");
        let adopted = result
            .readback
            .resources
            .get(&existing.resource_id)
            .unwrap();
        assert_eq!(adopted.managed_by.as_deref(), Some("sites"));
        let update = planner
            .plan(
                &[desired_tunnel, dns("app.example", "sites.fpl.dev")],
                &result.readback,
                &auth(),
            )
            .unwrap();
        assert_eq!(update.operations.len(), 1);
        assert_eq!(update.operations[0].action, ProviderAction::Update);
    }

    #[test]
    fn stale_plan_is_rejected_before_partial_apply() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let plan = planner
            .plan(
                &[dns("app.example", "sites.fpl.dev")],
                &provider.observe().unwrap(),
                &auth(),
            )
            .unwrap();
        provider.inject_unmanaged(dns("other.example", "sites.fpl.dev"));
        let error =
            ProviderApplier::apply(&plan, &approval(&plan, &auth()), &auth(), &mut provider)
                .unwrap_err();
        assert!(matches!(error, ProviderError::Stale(_)));
        assert_eq!(provider.observe().unwrap().resources.len(), 1);
    }

    #[test]
    fn revoked_and_foreign_grants_fail_closed() {
        let provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let mut revoked = auth();
        revoked.revoked = true;
        assert_eq!(
            planner
                .plan(
                    &[dns("app.example", "sites.fpl.dev")],
                    &provider.observe().unwrap(),
                    &revoked
                )
                .unwrap_err(),
            ProviderError::Revoked
        );
        let mut foreign = auth();
        foreign.project = "other".into();
        let error = planner
            .plan(
                &[dns("app.example", "sites.fpl.dev")],
                &provider.observe().unwrap(),
                &foreign,
            )
            .unwrap_err();
        assert!(matches!(error, ProviderError::Denied(_)));
    }

    #[test]
    fn palisade_generation_readiness_and_drain_are_checked() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Strict);
        let plan = planner
            .plan(&[route("2", "/")], &provider.observe().unwrap(), &auth())
            .unwrap();
        let effects = palisade_effects(&plan).unwrap();
        assert_eq!(effects[0].generation, 2);
        assert_eq!(effects[0].readiness_path, "/healthz");
        assert_eq!(effects[0].drain, "in-flight");
        let result =
            ProviderApplier::apply(&plan, &approval(&plan, &auth()), &auth(), &mut provider)
                .unwrap();
        let mut stale_spec = route("2", "/");
        stale_spec
            .attributes
            .insert("readiness_expect".into(), "205".into());
        let stale = planner
            .plan(&[stale_spec], &result.readback, &auth())
            .unwrap_err();
        assert!(matches!(stale, ProviderError::Stale(_)));
        let bad = route("3", "/");
        let mut bad = bad;
        bad.attributes
            .insert("readiness_expect".into(), "500".into());
        assert!(matches!(
            planner.plan(&[bad], &result.readback, &auth()).unwrap_err(),
            ProviderError::Invalid(_)
        ));
    }

    #[test]
    fn partial_failure_journals_readback_and_replans() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let desired = vec![
            dns("a.example", "a.sites.fpl.dev"),
            dns("b.example", "b.sites.fpl.dev"),
        ];
        let plan = planner
            .plan(&desired, &provider.observe().unwrap(), &auth())
            .unwrap();
        provider.inject_failure(ProviderAction::Create, "b.example");
        let result =
            ProviderApplier::apply(&plan, &approval(&plan, &auth()), &auth(), &mut provider)
                .unwrap();
        assert_eq!(result.status, "partial");
        assert_eq!(result.applied.len(), 1);
        assert_eq!(result.readback.resources.len(), 1);
        assert!(result.journal.iter().any(|entry| entry.state == "failed"));
        provider.clear_failures();
        let replan =
            ProviderApplier::replan(&plan, &auth(), &provider, ProviderRisk::Fluid).unwrap();
        assert_eq!(replan.operations.len(), 1);
    }

    #[test]
    fn rollback_compensates_without_instant_dns_promise() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let old = vec![dns("app.example", "old.sites.fpl.dev")];
        let create = planner
            .plan(&old, &provider.observe().unwrap(), &auth())
            .unwrap();
        let applied =
            ProviderApplier::apply(&create, &approval(&create, &auth()), &auth(), &mut provider)
                .unwrap();
        let new = vec![dns("app.example", "sites.fpl.dev")];
        let update = planner.plan(&new, &applied.readback, &auth()).unwrap();
        let updated =
            ProviderApplier::apply(&update, &approval(&update, &auth()), &auth(), &mut provider)
                .unwrap();
        let rollback =
            ProviderApplier::rollback(&update, &updated, &auth(), &mut provider).unwrap();
        assert_eq!(rollback.status, "compensated");
        assert!(!rollback.guaranteed_immediate);
        assert!(rollback.note.contains("not instant"));
        let current = provider
            .observe()
            .unwrap()
            .resources
            .into_values()
            .next()
            .unwrap();
        assert_eq!(current.spec.attributes["content"], "old.sites.fpl.dev");
    }

    #[test]
    fn destructive_delete_requires_ack_and_lock_is_single_writer() {
        let mut provider = MockProvider::new(ACCOUNT);
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        let create = planner
            .plan(
                &[dns("app.example", "sites.fpl.dev")],
                &provider.observe().unwrap(),
                &auth(),
            )
            .unwrap();
        let result =
            ProviderApplier::apply(&create, &approval(&create, &auth()), &auth(), &mut provider)
                .unwrap();
        let delete = planner.plan(&[], &result.readback, &auth()).unwrap();
        assert!(delete.destructive);
        assert_eq!(
            ProviderApplier::apply(&delete, &approval(&delete, &auth()), &auth(), &mut provider)
                .unwrap_err(),
            ProviderError::DestructiveAcknowledgement
        );
        let mut ack = approval(&delete, &auth());
        ack.destructive_ack = true;
        provider.lock().unwrap();
        assert_eq!(
            ProviderApplier::apply(&delete, &ack, &auth(), &mut provider).unwrap_err(),
            ProviderError::LockHeld
        );
        provider.unlock();
        assert_eq!(
            ProviderApplier::apply(&delete, &ack, &auth(), &mut provider)
                .unwrap()
                .status,
            "applied"
        );
    }

    #[test]
    fn risk_tracks_and_direct_boat_path() {
        assert_eq!(
            classify_provider_risk("installer", false, false),
            ProviderRisk::Strict
        );
        assert_eq!(
            classify_provider_risk("palisade", false, false),
            ProviderRisk::Strict
        );
        assert_eq!(
            classify_provider_risk("app-route", false, false),
            ProviderRisk::Fluid
        );
        assert_eq!(
            classify_provider_risk("app-route", true, false),
            ProviderRisk::Strict
        );
        let mut spec = tunnel(Some("native"), true);
        spec.site = Some("boat".into());
        spec.attributes.insert("direct".into(), "true".into());
        spec.attributes.insert("via".into(), "batty".into());
        let planner = ProviderPlanner::new(ACCOUNT, ProviderRisk::Fluid);
        assert!(matches!(
            planner
                .plan(&[spec], &ObservedState::empty(ACCOUNT), &auth())
                .unwrap_err(),
            ProviderError::Invalid(_)
        ));
    }

    #[derive(Default)]
    struct MockHttp {
        responses: std::collections::VecDeque<HttpResponse>,
        requests: Vec<HttpRequest>,
    }

    impl MockHttp {
        fn with(responses: Vec<HttpResponse>) -> Self {
            Self {
                responses: responses.into(),
                requests: Vec::new(),
            }
        }
    }

    impl HttpTransport for MockHttp {
        fn send(&mut self, request: &HttpRequest) -> ProviderResult<HttpResponse> {
            self.requests.push(request.clone());
            self.responses
                .pop_front()
                .ok_or_else(|| ProviderError::Provider("mock transport has no response".into()))
        }
    }

    struct LocalHttp;

    impl HttpTransport for LocalHttp {
        fn send(&mut self, request: &HttpRequest) -> ProviderResult<HttpResponse> {
            use std::io::{Read, Write};
            use std::net::TcpStream;
            let rest = request
                .url
                .strip_prefix("http://")
                .ok_or_else(|| ProviderError::Provider("fixture transport requires http".into()))?;
            let (authority, path) = match rest.split_once('/') {
                Some((authority, path)) => (authority, format!("/{path}")),
                None => (rest, "/".into()),
            };
            let mut stream = TcpStream::connect(authority)
                .map_err(|error| ProviderError::Provider(format!("fixture connect: {error}")))?;
            let body = request.body.clone().unwrap_or_default();
            let mut payload = format!(
                "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n",
                request.method, path, authority
            );
            for (key, value) in &request.headers {
                payload.push_str(&format!("{key}: {value}\r\n"));
            }
            if request.body.is_some() {
                payload.push_str(&format!("content-length: {}\r\n", body.len()));
            }
            payload.push_str("\r\n");
            payload.push_str(&body);
            stream
                .write_all(payload.as_bytes())
                .map_err(|error| ProviderError::Provider(format!("fixture write: {error}")))?;
            let mut bytes = Vec::new();
            stream
                .read_to_end(&mut bytes)
                .map_err(|error| ProviderError::Provider(format!("fixture read: {error}")))?;
            let text = String::from_utf8_lossy(&bytes).to_string();
            let (head, body) = text
                .split_once("\r\n\r\n")
                .ok_or_else(|| ProviderError::Provider("fixture response missing body".into()))?;
            let status = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| ProviderError::Provider("fixture response missing status".into()))?;
            Ok(HttpResponse {
                status,
                body: body.into(),
            })
        }
    }

    fn fixture_state_path(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "mycelium-provider-{label}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("routes.json")
    }

    fn spawn_palisade_fixture(
        state_path: std::path::PathBuf,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 4096];
            let mut header_end = 0;
            let mut content_length = 0;
            loop {
                let read = stream.read(&mut chunk).unwrap_or(0);
                if read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..read]);
                if header_end == 0 {
                    if let Some(position) = buf.windows(4).position(|window| window == b"\r\n\r\n")
                    {
                        header_end = position + 4;
                        let head = String::from_utf8_lossy(&buf[..position]);
                        for line in head.lines() {
                            if let Some((key, value)) = line.split_once(':') {
                                if key.eq_ignore_ascii_case("content-length") {
                                    content_length = value.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if header_end > 0 && buf.len() >= header_end + content_length {
                    break;
                }
            }
            let body_start = header_end;
            let body_end = body_start + content_length;
            if body_end > buf.len() {
                return;
            }
            let route_set: PalisadeRouteSet =
                serde_json::from_slice(&buf[body_start..body_end]).unwrap();
            let state = PalisadeState {
                sources: BTreeMap::from([(
                    "native".into(),
                    PalisadeAccepted {
                        generation: route_set.generation,
                        digest: "fixture".into(),
                        routes: route_set.clone(),
                    },
                )]),
            };
            std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
            let response_body = format!(
                "{{\"sourceName\":\"native\",\"generation\":{},\"applied\":true}}",
                route_set.generation
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            let _ = stream.write_all(response.as_bytes());
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn palisade_fixture_observe_plan_apply_noop_readback() {
        let state_path = fixture_state_path("palisade");
        let (endpoint, handle) = spawn_palisade_fixture(state_path.clone());
        let mut adapter = PalisadeRouteReceiverAdapter::new(
            LocalHttp,
            endpoint,
            "fixture-token",
            state_path,
            "palisade:fixture",
            "sites",
            "native",
        );
        let planner = ProviderPlanner::new("palisade:fixture", ProviderRisk::Strict);
        let auth = auth();
        let observed = adapter.observe().unwrap();
        assert!(observed.resources.is_empty());
        let plan = planner.plan(&[route("1", "/")], &observed, &auth).unwrap();
        let result =
            ProviderApplier::apply(&plan, &approval(&plan, &auth), &auth, &mut adapter).unwrap();
        assert_eq!(result.status, "applied");
        handle.join().unwrap();
        let readback = adapter.observe().unwrap();
        assert_eq!(readback.resources.len(), 1);
        assert_eq!(readback.revision, 1);
        let noop = planner.plan(&[route("1", "/")], &readback, &auth).unwrap();
        assert!(noop.operations.is_empty());
    }

    #[test]
    fn cloudflare_read_only_observe_and_scope_failure() {
        let zone = serde_json::json!({
            "success": true,
            "result": [{"id": "zone-1", "name": "example.com"}]
        });
        let records = serde_json::json!({
            "success": true,
            "result": [{
                "id": "rec-1",
                "name": "app.example.com",
                "type": "CNAME",
                "content": "sites.fpl.dev",
                "proxied": true,
                "ttl": 1,
                "modified_on": "2026-12-11T00:00:00Z"
            }]
        });
        let transport = MockHttp::with(vec![
            HttpResponse {
                status: 200,
                body: zone.to_string(),
            },
            HttpResponse {
                status: 200,
                body: records.to_string(),
            },
        ]);
        let adapter = CloudflareReadOnlyAdapter::new(
            transport,
            "https://api.cloudflare.test/client/v4",
            "test-token",
            "cloudflare:acct-1",
            vec!["example.com".into()],
        );
        let observed = adapter.observe().unwrap();
        let resource = observed.resources.get("rec-1").unwrap();
        assert_eq!(resource.spec.attributes["content"], "sites.fpl.dev");
        assert_eq!(resource.spec.attributes["proxied"], "true");
        let denied = CloudflareReadOnlyAdapter::new(
            MockHttp::with(vec![HttpResponse {
                status: 403,
                body: "{\"success\":false,\"errors\":[{\"message\":\"scope\"}]}".into(),
            }]),
            "https://api.cloudflare.test/client/v4",
            "test-token",
            "cloudflare:acct-1",
            vec!["example.com".into()],
        );
        assert!(matches!(
            denied.observe().unwrap_err(),
            ProviderError::Provider(_)
        ));
    }
}

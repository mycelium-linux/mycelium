//! Peer freshness and path selection.
//!
//! This is the native home for the "is this peer actually reachable?" question.
//! It exists because a presence value that is stamped whenever it is *read* can
//! never go stale, and a stale peer that still reports `Ok` will keep being
//! selected for failover.
//!
//! Invariants:
//!
//! * `last_seen_ms` advances **only** through [`PeerHealth::record_contact`].
//! * [`PeerHealth::status_of`] is a pure read: repeated calls never change state.
//! * the status ladder is monotone in age: `Ok -> Degraded -> Stale -> Unknown ->
//!   Offline`, and never returns to `Ok` without a new contact.
//! * two consecutive failures make a peer `Stale` (not selectable) even while its
//!   last contact is recent; a single failure is only `Degraded`, so one flap
//!   cannot move traffic.
//! * a path marked inactive (declared but not running, e.g. an HA peer with no
//!   listener) is `Unknown`, never `Ok`, and is never selected.
//!
//! No I/O, no clock: callers pass `now_ms`, which keeps the behaviour testable and
//! the module free of ambient state.

use std::collections::BTreeMap;

/// Presence of a peer, as reported to consumers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PeerStatus {
    Ok,
    Degraded,
    Stale,
    Unknown,
    Offline,
}

impl PeerStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PeerStatus::Ok => "ok",
            PeerStatus::Degraded => "degraded",
            PeerStatus::Stale => "stale",
            PeerStatus::Unknown => "unknown",
            PeerStatus::Offline => "offline",
        }
    }

    /// Only these may carry traffic.
    pub fn is_selectable(self) -> bool {
        matches!(self, PeerStatus::Ok | PeerStatus::Degraded)
    }
}

/// Age thresholds, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FreshnessWindow {
    pub stale_after_ms: u64,
    pub unknown_after_ms: u64,
    pub offline_after_ms: u64,
}

impl Default for FreshnessWindow {
    fn default() -> Self {
        Self { stale_after_ms: 90_000, unknown_after_ms: 300_000, offline_after_ms: 900_000 }
    }
}

/// Retry pacing after consecutive failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial_ms: u64,
    pub max_ms: u64,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { initial_ms: 1_000, max_ms: 30_000 }
    }
}

/// A candidate transport to a peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerPath {
    pub id: String,
    /// `false` means declared but not running: never used.
    pub active: bool,
}

impl PeerPath {
    pub fn active(id: impl Into<String>) -> Self {
        Self { id: id.into(), active: true }
    }

    pub fn inactive(id: impl Into<String>) -> Self {
        Self { id: id.into(), active: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerRecord {
    pub last_seen_ms: Option<u64>,
    pub last_seen_source: Option<String>,
    pub consecutive_failures: u32,
    pub next_probe_at_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSnapshot {
    pub id: String,
    pub last_seen_ms: Option<u64>,
    pub consecutive_failures: u32,
    pub next_probe_at_ms: Option<u64>,
    pub status: PeerStatus,
}

/// Tracker for a set of peers.
#[derive(Clone, Debug)]
pub struct PeerHealth {
    records: BTreeMap<String, PeerRecord>,
    window: FreshnessWindow,
    backoff: Backoff,
    failover_after: u32,
}

impl Default for PeerHealth {
    fn default() -> Self {
        Self::new(FreshnessWindow::default(), Backoff::default(), 2)
    }
}

impl PeerHealth {
    pub fn new(window: FreshnessWindow, backoff: Backoff, failover_after: u32) -> Self {
        Self {
            records: BTreeMap::new(),
            window,
            backoff,
            failover_after: failover_after.max(1),
        }
    }

    pub fn window(&self) -> FreshnessWindow {
        self.window
    }

    fn record_mut(&mut self, id: &str) -> &mut PeerRecord {
        self.records.entry(id.to_string()).or_default()
    }

    /// Record a real upstream contact. The only writer of `last_seen_ms`.
    ///
    /// A contact older than the recorded one is ignored: out-of-order reports
    /// must not rewind liveness.
    pub fn record_contact(&mut self, id: &str, at_ms: u64, source: &str) -> PeerSnapshot {
        let rec = self.record_mut(id);
        let accept = match rec.last_seen_ms {
            Some(prev) => at_ms >= prev,
            None => true,
        };
        if accept {
            rec.last_seen_ms = Some(at_ms);
            rec.last_seen_source = Some(source.to_string());
            rec.consecutive_failures = 0;
            rec.next_probe_at_ms = None;
        }
        self.snapshot(id, at_ms)
    }

    /// Record a failed probe. Returns the deadline for the next attempt.
    pub fn record_failure(&mut self, id: &str, at_ms: u64) -> u64 {
        let failover_after = self.failover_after;
        let backoff = self.backoff;
        let rec = self.record_mut(id);
        rec.consecutive_failures = rec.consecutive_failures.saturating_add(1);
        let _ = failover_after;
        let exponent = rec.consecutive_failures.saturating_sub(1).min(30);
        let scaled = backoff.initial_ms.saturating_mul(1u64 << exponent);
        let delay = scaled.min(backoff.max_ms);
        let deadline = at_ms.saturating_add(delay);
        rec.next_probe_at_ms = Some(deadline);
        deadline
    }

    /// Pure read. Must never mutate.
    pub fn status_of(&self, id: &str, now_ms: u64) -> PeerStatus {
        let Some(rec) = self.records.get(id) else {
            return PeerStatus::Unknown;
        };
        let Some(last_seen) = rec.last_seen_ms else {
            return PeerStatus::Unknown;
        };
        // Two consecutive failures are not trusted for selection even if the
        // last contact is recent, otherwise freshness alone keeps routing to a
        // path that is actually failing.
        if rec.consecutive_failures >= self.failover_after {
            return PeerStatus::Stale;
        }
        let age = now_ms.saturating_sub(last_seen);
        if age <= self.window.stale_after_ms {
            return if rec.consecutive_failures > 0 { PeerStatus::Degraded } else { PeerStatus::Ok };
        }
        if age <= self.window.unknown_after_ms {
            return PeerStatus::Stale;
        }
        if age <= self.window.offline_after_ms {
            return PeerStatus::Unknown;
        }
        PeerStatus::Offline
    }

    pub fn snapshot(&self, id: &str, now_ms: u64) -> PeerSnapshot {
        let rec = self.records.get(id).cloned().unwrap_or_default();
        PeerSnapshot {
            id: id.to_string(),
            last_seen_ms: rec.last_seen_ms,
            consecutive_failures: rec.consecutive_failures,
            next_probe_at_ms: rec.next_probe_at_ms,
            status: self.status_of(id, now_ms),
        }
    }

    /// First selectable path in preference order, or `None`.
    pub fn select<'a>(&self, paths: &'a [PeerPath], now_ms: u64) -> Option<(&'a PeerPath, PeerStatus)> {
        paths.iter().find_map(|path| {
            if !path.active {
                return None;
            }
            let status = self.status_of(&path.id, now_ms);
            status.is_selectable().then_some((path, status))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000_000;

    fn h() -> PeerHealth {
        PeerHealth::new(
            FreshnessWindow { stale_after_ms: 1_000, unknown_after_ms: 5_000, offline_after_ms: 10_000 },
            Backoff { initial_ms: 100, max_ms: 800 },
            2,
        )
    }

    fn paths() -> Vec<PeerPath> {
        vec![
            PeerPath::active("role-a/primary"),
            PeerPath::active("role-a/backup"),
            PeerPath::inactive("role-a/ha"),
        ]
    }

    // T1: reads never advance last-seen.
    #[test]
    fn t1_repeated_reads_never_advance_last_seen() {
        let mut health = h();
        health.record_contact("role-a/primary", T0, "upstream");
        let mut seen = Vec::new();
        for i in 0..50u64 {
            let now = T0 + i * 100;
            health.status_of("role-a/primary", now);
            seen.push(health.snapshot("role-a/primary", now).last_seen_ms);
        }
        assert_eq!(seen, vec![Some(T0); 50]);
        assert_ne!(health.status_of("role-a/primary", T0 + 10_000), PeerStatus::Ok);
    }

    // T1b: out-of-order contact cannot rewind.
    #[test]
    fn t1b_out_of_order_contact_does_not_rewind() {
        let mut health = h();
        health.record_contact("role-a/primary", T0 + 5_000, "upstream");
        health.record_contact("role-a/primary", T0, "late-report");
        assert_eq!(health.snapshot("role-a/primary", T0 + 5_000).last_seen_ms, Some(T0 + 5_000));
    }

    // T2: monotone ladder, never back to Ok.
    #[test]
    fn t2_status_ladder_is_monotone() {
        let mut health = h();
        health.record_contact("role-b/primary", T0, "upstream");
        assert_eq!(health.status_of("role-b/primary", T0), PeerStatus::Ok);
        assert_eq!(health.status_of("role-b/primary", T0 + 900), PeerStatus::Ok);
        assert_eq!(health.status_of("role-b/primary", T0 + 1_500), PeerStatus::Stale);
        assert_eq!(health.status_of("role-b/primary", T0 + 6_000), PeerStatus::Unknown);
        assert_eq!(health.status_of("role-b/primary", T0 + 20_000), PeerStatus::Offline);
        assert_eq!(health.status_of("role-b/primary", T0 + 20_000), PeerStatus::Offline);
    }

    // T2b: stale peer is never selected.
    #[test]
    fn t2b_stale_peer_is_never_selected() {
        let mut health = h();
        let paths = paths();
        health.record_contact("role-a/primary", T0, "upstream");
        assert!(health.select(&paths, T0 + 2_000).is_none());
        health.record_contact("role-a/backup", T0 + 2_000, "upstream");
        let (path, status) = health.select(&paths, T0 + 2_000).expect("backup is fresh");
        assert_eq!(path.id, "role-a/backup");
        assert_eq!(status, PeerStatus::Ok);
    }

    // T4: one flap never triggers failover.
    #[test]
    fn t4_single_flap_never_triggers_failover() {
        let mut health = h();
        let paths = paths();
        health.record_contact("role-a/primary", T0, "upstream");
        health.record_contact("role-a/backup", T0, "upstream");
        for i in 0..5u64 {
            let now = T0 + i * 100;
            health.record_failure("role-a/primary", now);
            let (path, _) = health.select(&paths, now).expect("a path must remain");
            assert_eq!(path.id, "role-a/primary", "one failure must not move traffic");
            health.record_contact("role-a/primary", now + 50, "upstream");
        }
    }

    // T4b: two consecutive failures fail over; backoff grows then caps.
    #[test]
    fn t4b_two_failures_fail_over_and_backoff_caps() {
        let mut health = h();
        let paths = paths();
        health.record_contact("role-a/primary", T0, "upstream");
        health.record_contact("role-a/backup", T0, "upstream");

        health.record_failure("role-a/primary", T0 + 10);
        assert_eq!(health.status_of("role-a/primary", T0 + 10), PeerStatus::Degraded);

        health.record_failure("role-a/primary", T0 + 20);
        assert_eq!(health.status_of("role-a/primary", T0 + 20), PeerStatus::Stale);
        assert_eq!(health.select(&paths, T0 + 20).unwrap().0.id, "role-a/backup");

        let mut now = T0 + 20;
        let mut gaps = Vec::new();
        for _ in 0..2 {
            let deadline = health.record_failure("role-a/primary", now);
            gaps.push(deadline - now);
            now = deadline;
        }
        assert_eq!(gaps, vec![400, 800]);
        let deadline = health.record_failure("role-a/primary", now);
        assert_eq!(deadline - now, 800, "backoff is capped at max_ms");
    }

    // T6: inactive HA path is unknown and never selected.
    #[test]
    fn t6_inactive_ha_path_is_unknown_and_skipped() {
        let mut health = h();
        health.record_contact("role-a/primary", T0, "upstream");
        assert_eq!(health.status_of("role-a/ha", T0), PeerStatus::Unknown);

        let mut ha_first = vec![PeerPath::inactive("role-a/ha")];
        ha_first.extend(paths());
        let (path, _) = health.select(&ha_first, T0).expect("primary is fresh");
        assert_eq!(path.id, "role-a/primary");
    }

    // T6b: never-contacted peer is not selectable.
    #[test]
    fn t6b_never_contacted_peer_is_not_selectable() {
        let health = h();
        assert!(health.select(&paths(), T0).is_none());
    }
}

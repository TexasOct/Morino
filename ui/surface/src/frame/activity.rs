//! Generic activity observation, read-receipt ledger, and workspace aggregation.

use std::{collections::HashMap, hash::Hash};

use octarium_api::WorkspaceKey;
use octarium_ui_kit::style::StatusLight;

/// Precedence order: `Normal < Done < Running < Error`.
pub const fn status_rank(status: StatusLight) -> u8 {
    match status {
        StatusLight::Normal => 0,
        StatusLight::Done => 1,
        StatusLight::Running => 2,
        StatusLight::Error => 3,
    }
}

/// Returns the stronger status light (`Error > Running > Done > Normal`).
pub const fn combine_status(a: StatusLight, b: StatusLight) -> StatusLight {
    if status_rank(a) >= status_rank(b) {
        a
    } else {
        b
    }
}

/// Folds an iterator of statuses into the strongest one (`Normal` when empty).
pub fn strongest_status(statuses: impl IntoIterator<Item = StatusLight>) -> StatusLight {
    statuses
        .into_iter()
        .fold(StatusLight::Normal, combine_status)
}

/// Rolled-up workspace statuses split between the active frame and background providers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceStatusRollup {
    pub active: Option<(WorkspaceKey, StatusLight)>,
    pub background: HashMap<WorkspaceKey, StatusLight>,
}

/// A finished turn's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Error,
}

/// Activity facts for one source, with the source's own scope type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation<S> {
    pub scope: S,
    pub active: bool,
    pub waiting: bool,
    pub outcome: Option<Outcome>,
    pub receipt: Option<String>,
    pub initially_unread: bool,
    pub acknowledged: bool,
}

impl<S> Observation<S> {
    pub fn map_scope<T>(self, map: impl FnOnce(S) -> T) -> Observation<T> {
        Observation {
            scope: map(self.scope),
            active: self.active,
            waiting: self.waiting,
            outcome: self.outcome,
            receipt: self.receipt,
            initially_unread: self.initially_unread,
            acknowledged: self.acknowledged,
        }
    }
}

/// What a tab shows: the one status light plus any unread turn verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Indicator {
    pub status: StatusLight,
    pub unread: Option<Outcome>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry<S> {
    observed: Observation<S>,
    completed_receipt: Option<String>,
    unread: Option<Outcome>,
}

impl<S> Entry<S> {
    /// Done and error are one-shot: they hold until the tab is read.
    /// Ongoing work outranks an unread completion, and failure outranks both.
    fn status(&self) -> StatusLight {
        match self.unread {
            Some(Outcome::Error) => StatusLight::Error,
            _ if self.observed.active || self.observed.waiting => StatusLight::Running,
            Some(Outcome::Success) => StatusLight::Done,
            _ => StatusLight::Normal,
        }
    }
}

/// Tracks per-source observations and one-shot unread completions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ledger<K: Eq + Hash, S> {
    entries: HashMap<K, Entry<S>>,
}

impl<K: Eq + Hash, S> Default for Ledger<K, S> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, S: PartialEq> Ledger<K, S> {
    pub fn observe(&mut self, key: K, observed: Observation<S>, reading: bool) {
        let previous = self
            .entries
            .get(&key)
            .filter(|entry| entry.observed.scope == observed.scope);
        let completed = observed.outcome.is_some()
            && previous.map_or(observed.initially_unread, |entry| {
                if observed.receipt.is_some() {
                    entry.completed_receipt != observed.receipt
                } else {
                    entry.observed.active || entry.observed.outcome != observed.outcome
                }
            });
        let completed_receipt = observed
            .receipt
            .clone()
            .or_else(|| previous.and_then(|entry| entry.completed_receipt.clone()));
        let unread = if reading || observed.acknowledged {
            None
        } else if completed {
            observed.outcome
        } else {
            previous.and_then(|entry| entry.unread)
        };
        self.entries.insert(
            key,
            Entry {
                observed,
                completed_receipt,
                unread,
            },
        );
    }

    pub fn read(&mut self, key: &K) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.unread = None;
        }
    }

    /// Clears live work when a source detaches while preserving any unread result.
    pub fn release(&mut self, key: &K) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.observed.active = false;
            entry.observed.waiting = false;
            entry.observed.outcome = None;
        }
    }

    /// Releases every entry matching `pred`.
    pub fn release_where(&mut self, pred: impl Fn(&K) -> bool) {
        for (key, entry) in &mut self.entries {
            if pred(key) {
                entry.observed.active = false;
                entry.observed.waiting = false;
                entry.observed.outcome = None;
            }
        }
    }

    pub fn close(&mut self, key: &K) {
        self.entries.remove(key);
    }

    pub fn indicator(&self, key: &K) -> Indicator {
        self.entries
            .get(key)
            .map_or(Indicator::default(), |entry| Indicator {
                status: entry.status(),
                unread: entry.unread,
            })
    }

    /// Aggregates every entry's strongest status per group key.
    pub fn aggregate_by_group<G: Eq + Hash>(
        &self,
        group: impl Fn(&K) -> Option<G>,
    ) -> HashMap<G, StatusLight> {
        let mut grouped = HashMap::new();
        for (key, entry) in &self.entries {
            let Some(group_key) = group(key) else {
                continue;
            };
            let status = entry.status();
            grouped
                .entry(group_key)
                .and_modify(|existing: &mut StatusLight| {
                    *existing = combine_status(*existing, status);
                })
                .or_insert(status);
        }
        grouped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(
        scope: u64,
        active: bool,
        waiting: bool,
        outcome: Option<Outcome>,
        receipt: Option<&str>,
        initially_unread: bool,
    ) -> Observation<u64> {
        Observation {
            scope,
            active,
            waiting,
            outcome,
            receipt: receipt.map(str::to_owned),
            initially_unread,
            acknowledged: false,
        }
    }

    #[test]
    fn combine_status_respects_precedence_and_never_downgrades_running_to_done() {
        assert_eq!(
            combine_status(StatusLight::Normal, StatusLight::Done),
            StatusLight::Done
        );
        assert_eq!(
            combine_status(StatusLight::Running, StatusLight::Done),
            StatusLight::Running
        );
        assert_eq!(
            combine_status(StatusLight::Done, StatusLight::Running),
            StatusLight::Running
        );
        assert_eq!(
            combine_status(StatusLight::Running, StatusLight::Error),
            StatusLight::Error
        );
        assert_eq!(
            strongest_status([StatusLight::Normal, StatusLight::Done, StatusLight::Running]),
            StatusLight::Running
        );
        assert_eq!(
            strongest_status([StatusLight::Running, StatusLight::Error, StatusLight::Done]),
            StatusLight::Error
        );
        assert_eq!(strongest_status([]), StatusLight::Normal);
    }

    #[test]
    fn ledger_tracks_running_completion_read_decay_and_receipt_dedup() {
        let mut ledger = Ledger::<u64, u64>::default();
        assert_eq!(ledger.indicator(&1), Indicator::default());

        ledger.observe(1, obs(1, true, false, None, None, false), false);
        assert_eq!(ledger.indicator(&1).status, StatusLight::Running);

        ledger.observe(
            1,
            obs(1, false, false, Some(Outcome::Success), Some("r1"), false),
            false,
        );
        assert_eq!(
            ledger.indicator(&1),
            Indicator {
                status: StatusLight::Done,
                unread: Some(Outcome::Success),
            }
        );

        // Reading acknowledges the one-shot result.
        ledger.read(&1);
        assert_eq!(
            ledger.indicator(&1),
            Indicator {
                status: StatusLight::Normal,
                unread: None,
            }
        );

        // Re-observing the same receipt stays normal.
        ledger.observe(
            1,
            obs(1, false, false, Some(Outcome::Success), Some("r1"), true),
            false,
        );
        assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);

        // Observing while actively reading suppresses the unread flash.
        ledger.observe(
            1,
            obs(1, false, false, Some(Outcome::Success), Some("r2"), true),
            true,
        );
        assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);

        // Error outranks Running and decays when read.
        ledger.observe(
            1,
            obs(1, true, false, Some(Outcome::Error), Some("r3"), true),
            false,
        );
        assert_eq!(ledger.indicator(&1).status, StatusLight::Error);
        ledger.read(&1);
        assert_eq!(ledger.indicator(&1).status, StatusLight::Running);
    }

    #[test]
    fn ledger_release_preserves_unread_result_and_aggregates_by_group() {
        let mut ledger = Ledger::<(&'static str, u64), u64>::default();
        ledger.observe(("ws-a", 1), obs(1, true, false, None, None, false), false);
        ledger.observe(("ws-a", 2), obs(1, true, false, None, None, false), false);
        ledger.observe(
            ("ws-a", 2),
            obs(1, false, false, Some(Outcome::Success), None, false),
            false,
        );
        ledger.observe(
            ("ws-b", 3),
            obs(1, true, false, Some(Outcome::Error), Some("e1"), true),
            false,
        );

        let grouped = ledger.aggregate_by_group(|(ws, _)| Some(*ws));
        assert_eq!(grouped.get("ws-a"), Some(&StatusLight::Running));
        assert_eq!(grouped.get("ws-b"), Some(&StatusLight::Error));

        // Releasing ws-a clears live Running on tab 1 while keeping unread Done on tab 2.
        ledger.release_where(|(ws, _)| *ws == "ws-a");
        assert_eq!(ledger.indicator(&("ws-a", 1)).status, StatusLight::Normal);
        assert_eq!(ledger.indicator(&("ws-a", 2)).status, StatusLight::Done);
        let grouped = ledger.aggregate_by_group(|(ws, _)| Some(*ws));
        assert_eq!(grouped.get("ws-a"), Some(&StatusLight::Done));

        ledger.close(&("ws-a", 2));
        assert_eq!(ledger.indicator(&("ws-a", 2)), Indicator::default());
    }

    #[test]
    fn ledger_acknowledged_clears_unread_and_prevents_resurrection_on_scope_change() {
        let mut ledger = Ledger::<u64, u64>::default();
        ledger.observe(
            1,
            obs(1, false, false, Some(Outcome::Success), Some("r1"), true),
            false,
        );
        assert_eq!(ledger.indicator(&1).status, StatusLight::Done);

        let mut acked = obs(1, false, false, Some(Outcome::Success), Some("r1"), true);
        acked.acknowledged = true;
        ledger.observe(1, acked, false);
        assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);

        let mut new_scope = obs(2, false, false, Some(Outcome::Success), Some("r1"), true);
        new_scope.acknowledged = true;
        ledger.observe(1, new_scope, false);
        assert_eq!(ledger.indicator(&1).status, StatusLight::Normal);
    }
}

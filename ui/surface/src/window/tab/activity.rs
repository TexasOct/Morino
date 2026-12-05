//! Read receipts and indicator precedence shared by Dock tabs.
use std::{collections::HashMap, hash::Hash};

use octarium_ui_theme::style::StatusLight;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation<S> {
    pub scope: S,
    pub active: bool,
    pub waiting: bool,
    pub outcome: Option<Outcome>,
    pub receipt: Option<String>,
    pub initially_unread: bool,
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
        }
    }
}

/// What a tab shows: the one status light plus the unread turn receipt that
/// the tab's accessible name reports. Reading, not the light, acknowledges
/// a result.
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ledger<K: Eq + Hash, S> {
    entries: HashMap<K, Entry<S>>,
}
impl<S> Entry<S> {
    /// A failed turn outranks ongoing work, so an error is never hidden behind
    /// a running light. A turn blocked on the user is still open, so waiting
    /// keeps the running light instead of a fourth state.
    fn status(&self) -> StatusLight {
        if self.unread == Some(Outcome::Error) || self.observed.outcome == Some(Outcome::Error) {
            StatusLight::Error
        } else if self.observed.active || self.observed.waiting {
            StatusLight::Running
        } else {
            StatusLight::Normal
        }
    }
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
        let unread = if reading {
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
}

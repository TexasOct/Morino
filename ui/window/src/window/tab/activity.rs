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

/// What a closed tab leaves behind in the read ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosedActivity {
    /// Keep the entry and acknowledge it, so reopening cannot replay an old
    /// unread flag.
    Read,
    /// Drop the entry: the resource behind it is gone, not merely unread.
    Release,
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
    /// Done and error are one-shot: they last only until the tab is read.
    /// Ongoing work outranks an unread older result, and failure outranks both
    /// so a crash is never hidden behind a pulse.
    fn status(&self) -> StatusLight {
        self.status_with(self.unread)
    }
    fn status_with(&self, unread: Option<Outcome>) -> StatusLight {
        match unread {
            Some(Outcome::Error) => StatusLight::Error,
            _ if self.observed.active || self.observed.waiting => StatusLight::Running,
            Some(Outcome::Success) => StatusLight::Done,
            _ => StatusLight::Normal,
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
    /// A source that disappeared (an interrupted program, a returned shell)
    /// is no longer working. Its unread result stays until it is read.
    pub fn release(&mut self, key: &K) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.observed.active = false;
            entry.observed.waiting = false;
            entry.observed.outcome = None;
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
    /// Every outer group with a retained entry, so a group light can be published.
    pub fn groups<'a, G>(&'a self, group: impl Fn(&'a K) -> &'a G) -> impl Iterator<Item = &'a G>
    where
        G: 'a,
    {
        self.entries.keys().map(group)
    }
    /// A group shows the strongest state of its own entries. Reading the group
    /// acknowledges its results, so done and error decay here too.
    pub fn group<'a, G>(
        &'a self,
        group_key: &G,
        group: impl Fn(&'a K) -> &'a G,
        reading: bool,
    ) -> StatusLight
    where
        G: PartialEq + 'a,
    {
        self.entries
            .iter()
            .filter(|(key, _)| group(key) == group_key)
            .map(|(_, entry)| entry.status_with(if reading { None } else { entry.unread }))
            .fold(StatusLight::Normal, |strongest, status| match status {
                StatusLight::Error => StatusLight::Error,
                _ if strongest == StatusLight::Error => strongest,
                StatusLight::Running => StatusLight::Running,
                StatusLight::Done => StatusLight::Done,
                StatusLight::Normal => strongest,
            })
    }
}

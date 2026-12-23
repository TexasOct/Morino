//! Shared prewarm map container for feature runtimes.

use std::collections::HashMap;

use octarium_api::{ServiceId, WorkspaceKey};

const DEFAULT_MAX_PREWARM_ENTRIES: usize = 4;

/// Entry lifecycle hooks required by [`Prewarms`].
pub trait PrewarmEntry {
    fn is_settled(&self) -> bool;
    fn cancel(&mut self);
    fn estimated_bytes(&self) -> usize {
        0
    }
}

struct TrackedEntry<P> {
    last_touched: u64,
    entry: P,
}

/// Keyed by `(workspace, service)` for feature prewarm state with MRU count/byte caps.
pub struct Prewarms<P> {
    entries: HashMap<(WorkspaceKey, ServiceId), TrackedEntry<P>>,
    max_entries: Option<usize>,
    max_bytes: Option<usize>,
    clock: u64,
}

impl<P> Default for Prewarms<P> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: Some(DEFAULT_MAX_PREWARM_ENTRIES),
            max_bytes: None,
            clock: 0,
        }
    }
}

impl<P: PrewarmEntry> Prewarms<P> {
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries: Some(max_entries.max(1)),
            max_bytes: Some(max_bytes),
            clock: 0,
        }
    }

    fn touch(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn evict_over_budget(&mut self, protected: &(WorkspaceKey, ServiceId)) {
        loop {
            if self.entries.len() <= 1 {
                break;
            }
            let over_count = self
                .max_entries
                .is_some_and(|limit| self.entries.len() > limit);
            let over_bytes = self.max_bytes.is_some_and(|budget| {
                let total: usize = self
                    .entries
                    .values()
                    .map(|tracked| tracked.entry.estimated_bytes())
                    .sum();
                total > budget
            });
            if !over_count && !over_bytes {
                break;
            }
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(key, _)| *key != protected)
                .min_by_key(|(_, tracked)| tracked.last_touched)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(mut tracked) = self.entries.remove(&oldest) {
                tracked.entry.cancel();
            }
        }
    }

    pub fn insert(&mut self, workspace: WorkspaceKey, service: ServiceId, entry: P) {
        let key = (workspace, service);
        let touched = self.touch();
        if let Some(mut previous) = self.entries.insert(
            key.clone(),
            TrackedEntry {
                last_touched: touched,
                entry,
            },
        ) {
            previous.entry.cancel();
        }
        self.evict_over_budget(&key);
    }

    pub fn take(&mut self, workspace: &WorkspaceKey, service: &ServiceId) -> Option<P> {
        self.entries
            .remove(&(workspace.clone(), service.clone()))
            .map(|tracked| tracked.entry)
    }

    /// Stores `entry` back if it is not yet settled, returning whether it settled.
    pub fn put(&mut self, workspace: WorkspaceKey, service: ServiceId, entry: P) -> bool {
        if entry.is_settled() {
            true
        } else {
            let key = (workspace, service);
            let touched = self.touch();
            self.entries.insert(
                key.clone(),
                TrackedEntry {
                    last_touched: touched,
                    entry,
                },
            );
            self.evict_over_budget(&key);
            false
        }
    }

    pub fn cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        if let Some(mut entry) = self.take(workspace, service) {
            entry.cancel();
        }
    }

    pub fn retain_workspace(&mut self, workspace: &WorkspaceKey) {
        self.entries.retain(|(ws, _), tracked| {
            if ws == workspace {
                tracked.entry.cancel();
                false
            } else {
                true
            }
        });
    }

    pub fn drain_cancel(&mut self) {
        for (_, mut tracked) in self.entries.drain() {
            tracked.entry.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    struct DummyEntry {
        bytes: usize,
        cancels: Arc<AtomicUsize>,
    }

    impl PrewarmEntry for DummyEntry {
        fn is_settled(&self) -> bool {
            false
        }

        fn cancel(&mut self) {
            self.cancels.fetch_add(1, Ordering::Relaxed);
        }

        fn estimated_bytes(&self) -> usize {
            self.bytes
        }
    }

    fn key(name: &str, epoch: u128) -> (WorkspaceKey, ServiceId) {
        let backend = BackendId::parse("local").unwrap();
        (
            WorkspaceKey {
                backend: backend.clone(),
                workspace: WorkspaceId::parse(name).unwrap(),
            },
            ServiceId { backend, epoch },
        )
    }

    #[test]
    fn evicts_least_recently_used_entries_past_count_and_byte_limits() {
        let cancels = Arc::new(AtomicUsize::new(0));
        let mut prewarms = Prewarms::with_limits(4, 100);
        let (w1, s1) = key("w1", 1);
        let (w2, s2) = key("w2", 1);
        let (w3, s3) = key("w3", 1);

        prewarms.insert(
            w1.clone(),
            s1.clone(),
            DummyEntry {
                bytes: 60,
                cancels: cancels.clone(),
            },
        );
        prewarms.insert(
            w2.clone(),
            s2.clone(),
            DummyEntry {
                bytes: 40,
                cancels: cancels.clone(),
            },
        );
        // Touch w1 via take/put so w2 becomes oldest.
        let taken = prewarms.take(&w1, &s1).unwrap();
        assert!(!prewarms.put(w1.clone(), s1.clone(), taken));

        prewarms.insert(
            w3.clone(),
            s3.clone(),
            DummyEntry {
                bytes: 40,
                cancels: cancels.clone(),
            },
        );
        assert_eq!(cancels.load(Ordering::Relaxed), 1);
        assert!(prewarms.take(&w2, &s2).is_none());
        assert!(prewarms.take(&w1, &s1).is_some());
        assert!(prewarms.take(&w3, &s3).is_some());
    }
}

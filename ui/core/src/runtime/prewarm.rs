//! Shared prewarm map container for feature runtimes.

use std::collections::HashMap;

use octarium_api::{ServiceId, WorkspaceKey};

/// Entry lifecycle hooks required by [`Prewarms`].
pub trait PrewarmEntry {
    fn is_settled(&self) -> bool;
    fn cancel(&mut self);
}

/// Keyed by `(workspace, service)` for feature prewarm state.
pub struct Prewarms<P> {
    entries: HashMap<(WorkspaceKey, ServiceId), P>,
}

impl<P> Default for Prewarms<P> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }
}

impl<P: PrewarmEntry> Prewarms<P> {
    pub fn insert(&mut self, workspace: WorkspaceKey, service: ServiceId, entry: P) {
        if let Some(mut previous) = self.entries.insert((workspace, service), entry) {
            previous.cancel();
        }
    }

    pub fn take(&mut self, workspace: &WorkspaceKey, service: &ServiceId) -> Option<P> {
        self.entries.remove(&(workspace.clone(), service.clone()))
    }

    /// Stores `entry` back if it is not yet settled, returning whether it settled.
    pub fn put(&mut self, workspace: WorkspaceKey, service: ServiceId, entry: P) -> bool {
        if entry.is_settled() {
            true
        } else {
            self.entries.insert((workspace, service), entry);
            false
        }
    }

    pub fn cancel(&mut self, workspace: &WorkspaceKey, service: &ServiceId) {
        if let Some(mut entry) = self.take(workspace, service) {
            entry.cancel();
        }
    }

    pub fn retain_workspace(&mut self, workspace: &WorkspaceKey) {
        self.entries.retain(|(ws, _), entry| {
            if ws == workspace {
                entry.cancel();
                false
            } else {
                true
            }
        });
    }

    pub fn drain_cancel(&mut self) {
        for (_, mut entry) in self.entries.drain() {
            entry.cancel();
        }
    }
}

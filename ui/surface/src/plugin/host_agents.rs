//! Reactive cache of daemon-owned session Agent, preset, and terminal Agent
//! snapshots shared by the client bridge and feature plugins.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use nsh_core::prelude::{Signal, signal, untracked};

/// Per-backend snapshot cache keyed by daemon backend identity.
///
/// The payload is the JSON form of `WireHostAgentsSnapshot`, keeping this
/// surface contract independent of the wire crate while still letting plugins
/// track snapshot updates reactively.
#[derive(Clone)]
pub struct HostAgentsCache {
    revision: Signal<u64>,
    snapshots: Rc<RefCell<HashMap<String, serde_json::Value>>>,
}

impl HostAgentsCache {
    pub fn new() -> Self {
        Self {
            revision: signal(0),
            snapshots: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// Store the latest snapshot for `backend` and notify reactive readers.
    pub fn set(&self, backend: impl Into<String>, snapshot: serde_json::Value) {
        let backend = backend.into();
        let changed = {
            let mut snapshots = self.snapshots.borrow_mut();
            match snapshots.get_mut(&backend) {
                Some(existing) if *existing == snapshot => false,
                Some(existing) => {
                    *existing = snapshot;
                    true
                }
                None => {
                    snapshots.insert(backend, snapshot);
                    true
                }
            }
        };
        if changed {
            untracked(|| {
                self.revision
                    .update(|revision| *revision = revision.wrapping_add(1));
            });
        }
    }

    /// Read the snapshot for `backend`; tracked readers subscribe to updates.
    pub fn get(&self, backend: &str) -> Option<serde_json::Value> {
        let _ = self.revision.get();
        self.snapshots.borrow().get(backend).cloned()
    }

    /// Read the snapshot for `backend` without subscribing to updates.
    pub fn get_untracked(&self, backend: &str) -> Option<serde_json::Value> {
        self.snapshots.borrow().get(backend).cloned()
    }

    /// Subscribes the current reactive owner to any agent-config cache change.
    pub fn track(&self) {
        let _ = self.revision.get();
    }

    /// Forget one backend snapshot (used when a host is removed).
    pub fn remove(&self, backend: &str) {
        let removed = self.snapshots.borrow_mut().remove(backend).is_some();
        if removed {
            untracked(|| {
                self.revision
                    .update(|revision| *revision = revision.wrapping_add(1));
            });
        }
    }
}

impl Default for HostAgentsCache {
    fn default() -> Self {
        Self::new()
    }
}

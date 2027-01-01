//! Reactive cache of multi-host member summaries and workspace titles shared
//! by the client core and feature plugins without exposing runtime internals.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use morino_api::{BackendId, SessionKey, WorkspaceKey, observe::summary::MemberSummary};
use nsh_core::prelude::{ReadSignal, Signal, signal, untracked};

/// Read-only multi-host inventory of live member summaries for plugin observers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemberInventorySnapshot {
    pub summaries: Arc<HashMap<SessionKey, MemberSummary>>,
    pub live_backends: Arc<HashSet<BackendId>>,
    /// DEPRECATED(notifications-legacy): capability cutover flag used only to
    /// disable client-side fallback inference on daemons advertising `notifications.v1`.
    pub authoritative_notification_backends: Arc<HashSet<BackendId>>,
    pub service_epochs: Arc<HashMap<BackendId, u128>>,
    pub workspace_titles: Arc<HashMap<WorkspaceKey, String>>,
}

/// Service-container cache updated by the client host whenever daemon member
/// observation state changes.
#[derive(Clone)]
pub struct MemberSummariesCache {
    snapshot: Signal<MemberInventorySnapshot>,
}

impl MemberSummariesCache {
    pub fn new() -> Self {
        Self {
            snapshot: signal(MemberInventorySnapshot::default()),
        }
    }

    /// Returns a reactive read signal for the latest multi-host inventory.
    pub fn snapshot(&self) -> ReadSignal<MemberInventorySnapshot> {
        self.snapshot.read_only()
    }

    /// Replaces the inventory only when its contents differ.
    pub fn update(&self, next: MemberInventorySnapshot) {
        if self.snapshot.with_untracked(|current| *current != next) {
            untracked(|| self.snapshot.set(next));
        }
    }
}

impl Default for MemberSummariesCache {
    fn default() -> Self {
        Self::new()
    }
}

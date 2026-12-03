//! Resources tied to one IPC control connection and their shared shutdown order.
use std::sync::{Arc, Mutex};

use octarium_client_ipc::inbound::LaneInbox;
use octarium_sync::PoisonExt;

use super::Invalidation;
use crate::ipc::pty::output::OutputScopes;

#[derive(Default)]
pub(super) struct ControlLane {
    first_failure: Mutex<Option<Invalidation>>,
    pub(super) inbox: Arc<LaneInbox>,
    pub(super) output_scopes: OutputScopes,
}

impl ControlLane {
    pub(super) fn first_failure(&self) -> Option<Invalidation> {
        self.first_failure.lock_or_recover().clone()
    }

    /// Fence new writes without notifying anyone while the writer lock is held.
    pub(super) fn record_first_failure(&self, failure: Invalidation) -> Invalidation {
        self.first_failure
            .lock_or_recover()
            .get_or_insert(failure)
            .clone()
    }

    pub(super) fn invalidate(&self, failure: Invalidation) {
        let failure = self.record_first_failure(failure);
        // Serialize reader and writer teardown. All inboxes must be revoked and
        // pending calls settled before a PTY callback can observe the failure.
        let wakes = self.inbox.close(&failure.detail, || {
            self.output_scopes.revoke_all_deferred(&failure.detail)
        });
        for wake in wakes {
            wake();
        }
    }
}

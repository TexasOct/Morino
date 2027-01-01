//! Stop and returned-work custody, owned with the session drafts.
//!
//! Keeps the original Stop → restoration → discover → claim/import → durable
//! proof → ACK order inside the controller. Only the weak [`SessionHandle`]
//! escapes; the caller supplies current composition and accepted facts.
use std::{collections::HashMap, sync::Arc};

use morino_api::{
    BackendHandle, ServiceId, SessionKey, WorkspaceKey, commands::QueueRecoverySnapshot,
    snapshots::SessionSnapshot,
};

use crate::controller::custody::{Custody, SessionHandle};

pub(crate) mod control;
pub(crate) mod items;
pub(crate) mod recovery;
pub use control::{ClearIntent, StopIntent, StopTarget, StopView};
pub use items::{QueueCard, QueueIntent, QueueView};

impl Custody {
    fn poll_queue(
        &mut self,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        pinned: &dyn Fn(&SessionKey) -> bool,
        stopping: bool,
    ) -> bool {
        self.retained_snapshots.extend(
            snapshots
                .iter()
                .map(|(key, snapshot)| (key.clone(), snapshot.clone())),
        );
        let mut changed = self.items.tick();
        changed |= self
            .items
            .restore(&mut self.composers, &self.retained_snapshots, pinned);
        changed |= self.stops.tick();
        changed |= self
            .stops
            .restore(&mut self.composers, &self.retained_snapshots, pinned);
        for key in self.stops.observed() {
            self.recoveries.discover_key(key);
        }
        changed
            | self.recoveries.tick(
                &mut self.composers,
                &self.retained_snapshots,
                pinned,
                stopping,
            )
    }

    pub(crate) fn queue_settled(&self) -> bool {
        self.items.is_settled() && self.stops.is_settled() && self.recoveries.is_settled()
    }
}

/// Queue operations on the one custody allocation.
impl SessionHandle {
    pub fn change_queue_item(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: QueueIntent,
    ) -> Result<(), String> {
        self.change_queue_item_at(backend, snapshot, intent, None)
    }
    pub fn change_queue_item_at(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: QueueIntent,
        cursor_revision: Option<u64>,
    ) -> Result<(), String> {
        self.with(|owner| {
            owner
                .items
                .submit_at(backend, snapshot, intent, cursor_revision)
        })?
    }
    pub fn queue_view_at(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        cursor_revision: Option<u64>,
    ) -> QueueView {
        self.with(|owner| owner.items.view_at(snapshot, service, cursor_revision))
            .unwrap_or_else(|_| crate::controller::queue_view_from_snapshot(snapshot))
    }
    pub fn clear_queue(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: ClearIntent,
    ) -> Result<(), String> {
        self.with(|owner| owner.stops.submit_clear(backend, snapshot, intent))?
    }

    pub fn stop(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: StopIntent,
    ) -> Result<(), String> {
        self.with(|owner| owner.stops.submit(backend, snapshot, intent))?
    }

    pub fn stop_view(&self, snapshot: &SessionSnapshot, service: Option<&ServiceId>) -> StopView {
        self.with(|owner| owner.stops.view(snapshot, service))
            .unwrap_or_default()
    }

    /// Called only after successful acquisition and atomic controller handoff.
    /// Backend refusal remains an unavailable diagnostic, not fake recovery.
    pub fn attach_recovery(&mut self, backend: &BackendHandle, workspace: &WorkspaceKey) {
        let _ = self.with(|owner| owner.recoveries.attach(backend, workspace));
    }

    pub fn set_recovery_readonly(
        &mut self,
        read_only: bool,
        backend: Option<&BackendHandle>,
        workspace: Option<&WorkspaceKey>,
    ) {
        let _ = self.with(|owner| owner.recoveries.set_readonly(read_only, backend, workspace));
    }

    pub fn discover_recoveries(&mut self, snapshots: &[QueueRecoverySnapshot]) {
        let _ = self.with(|owner| owner.recoveries.discover(snapshots));
    }

    pub fn recovery_status(&self, key: &SessionKey) -> String {
        self.with(|owner| owner.recoveries.status(key))
            .unwrap_or_default()
    }

    /// Keep the original Stop→restoration→claim/commit/ACK order in the owner.
    /// The caller supplies only current composition and already-accepted facts.
    pub fn poll_queue(
        &mut self,
        snapshots: &HashMap<SessionKey, Arc<SessionSnapshot>>,
        pinned: &dyn Fn(&SessionKey) -> bool,
        stopping: bool,
    ) -> bool {
        self.with(|owner| owner.poll_queue(snapshots, pinned, stopping))
            .unwrap_or(false)
    }
}

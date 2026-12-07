//! Scope identity and per-feature publication slots.

use std::sync::{Arc, Mutex};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_sync::PoisonExt;
use tokio::sync::Notify;

pub use octarium_ui_plugin::api::scope::{
    DetachReason, PrewarmTarget, ScopeAttachment, WorkspaceCatalog, WorkspaceLocation,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeStamp {
    pub request: u64,
    pub service: Option<ServiceId>,
    pub workspace: Option<WorkspaceKey>,
}

impl ScopeStamp {
    pub fn matches(&self, other: &Self) -> bool {
        self == other
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scoped<T> {
    pub scope: ScopeStamp,
    pub value: T,
}

/// Thread-safe latest-wins publication slot for an independent feature view.
pub struct PublicationSlot<T> {
    latest: Mutex<Option<Scoped<T>>>,
    ui_wake: Arc<Notify>,
}

impl<T> PublicationSlot<T> {
    pub fn new(ui_wake: Arc<Notify>) -> Self {
        Self {
            latest: Mutex::new(None),
            ui_wake,
        }
    }

    pub fn publish(&self, scope: ScopeStamp, value: T) {
        *self.latest.lock_or_recover() = Some(Scoped { scope, value });
        self.ui_wake.notify_one();
    }

    pub fn try_take(&self) -> Option<Scoped<T>> {
        self.latest.try_lock().ok()?.take()
    }

    pub fn take(&self) -> Option<Scoped<T>> {
        self.latest.lock_or_recover().take()
    }

    pub fn clear(&self) {
        let _ = self.latest.lock_or_recover().take();
    }
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    fn stamp(request: u64, backend: &str, workspace: &str, epoch: u128) -> ScopeStamp {
        let backend = BackendId::parse(backend).unwrap();
        ScopeStamp {
            request,
            service: Some(ServiceId {
                backend: backend.clone(),
                epoch,
            }),
            workspace: Some(WorkspaceKey {
                backend,
                workspace: WorkspaceId::parse(workspace).unwrap(),
            }),
        }
    }

    #[test]
    fn scope_stamp_matches_only_when_request_service_and_workspace_match() {
        let a = stamp(1, "local", "ws-a", 1);
        assert!(a.matches(&stamp(1, "local", "ws-a", 1)));
        assert!(!a.matches(&stamp(2, "local", "ws-a", 1)));
        assert!(!a.matches(&stamp(1, "local", "ws-a", 2)));
        assert!(!a.matches(&stamp(1, "local", "ws-b", 1)));
        assert!(!a.matches(&ScopeStamp::default()));
    }

    #[test]
    fn publication_slot_wakes_ui_drains_once_and_overwrites_stale_value() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let wake = Arc::new(Notify::new());
            let slot = PublicationSlot::new(wake.clone());
            let scope_a = stamp(1, "local", "ws-a", 1);
            let scope_b = stamp(2, "local", "ws-b", 1);

            let notified = wake.notified();
            slot.publish(scope_a.clone(), "first");
            notified.await;

            slot.publish(scope_b.clone(), "second");
            let taken = slot.take().expect("latest value");
            assert_eq!(
                taken,
                Scoped {
                    scope: scope_b,
                    value: "second",
                }
            );
            assert!(slot.take().is_none());
            assert!(slot.try_take().is_none());

            slot.publish(scope_a, "cleared");
            slot.clear();
            assert!(slot.take().is_none());
        });
    }
}

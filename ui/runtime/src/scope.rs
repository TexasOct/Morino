//! Scope identity and per-feature publication slots.

use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use octarium_api::{BackendError, ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;
use octarium_ui_ipc::request::{RequestError, Requests};
use octarium_ui_store::ClientStore;
use tokio::sync::Notify;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachReason {
    Navigate,
    Reconnect,
    LinkLost,
    Released,
    Reset,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLocation {
    pub key: WorkspaceKey,
    pub project_id: ProjectId,
    pub root: PathBuf,
    pub local: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceCatalog {
    pub connected: bool,
    pub workspaces: Vec<WorkspaceLocation>,
}

pub struct ScopeAttachment<'a> {
    pub request: u64,
    pub incarnation: u64,
    pub service: &'a ServiceId,
    pub daemon_service: &'a ServiceId,
    pub workspace: &'a WorkspaceKey,
    pub root: &'a Path,
    pub requests: &'a Arc<Requests>,
    pub owner: &'a Arc<dyn Any + Send + Sync>,
    pub store: Option<&'a ClientStore>,
    pub reconnecting: bool,
    /// Kind-owned restore payload; the owning runtime downcasts its own type.
    pub hints: &'a dyn Any,
    pub map_request_error: fn(RequestError) -> BackendError,
}

pub struct PrewarmTarget<'a> {
    pub service: &'a ServiceId,
    pub workspace: &'a WorkspaceKey,
    pub root: &'a Path,
    pub requests: &'a Arc<Requests>,
    pub owner: &'a Arc<dyn Any + Send + Sync>,
    pub store: Option<&'a ClientStore>,
}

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

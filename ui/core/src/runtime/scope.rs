//! Scope identity and per-feature publication slots.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    fmt::{Debug, Formatter},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use morino_api::{BackendError, BackendHandle, BackendId, ServiceId, SessionKey, WorkspaceKey};
use morino_domain::workspace::ProjectId;
use morino_sync::PoisonExt;
use morino_wire::catalog::WireBootstrap;
use tokio::sync::Notify;

use crate::{
    ipc::{
        lease::LeaseScope,
        output::OutputStreamConnector,
        request::{RequestError, Requests},
    },
    store::ClientStore,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachReason {
    Navigate,
    Reconnect,
    LinkLost,
    Parked,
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

#[derive(Clone)]
pub struct BackendRequests {
    pub backend: BackendId,
    pub requests: Arc<Requests>,
}

impl Debug for BackendRequests {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackendRequests")
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

impl PartialEq for BackendRequests {
    fn eq(&self, other: &Self) -> bool {
        self.backend == other.backend && Arc::ptr_eq(&self.requests, &other.requests)
    }
}

impl Eq for BackendRequests {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceCatalog {
    pub connected: bool,
    pub workspaces: Vec<WorkspaceLocation>,
    pub backend_requests: Vec<BackendRequests>,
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

    /// True when both stamps refer to the same non-empty workspace (e.g.
    /// link loss, park, manual retry advancing `request`, or reconnect).
    /// UI bindings retain cached readings across same-workspace transitions
    /// while revoking live write authority until a fresh publication lands.
    pub fn same_workspace(&self, other: &Self) -> bool {
        self.workspace.is_some() && self.workspace == other.workspace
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

    pub fn try_take_if(&self, accept: impl FnOnce(&ScopeStamp) -> bool) -> Option<Scoped<T>> {
        let mut guard = self.latest.try_lock().ok()?;
        guard
            .as_ref()
            .is_some_and(|pending| accept(&pending.scope))
            .then(|| guard.take())
            .flatten()
    }

    pub fn take(&self) -> Option<Scoped<T>> {
        self.latest.lock_or_recover().take()
    }

    pub fn clear(&self) {
        let _ = self.latest.lock_or_recover().take();
    }
}

type PublicationReader = Box<dyn Fn(&ScopeStamp)>;

/// UI-thread readers registered at worker startup. The connection supplies
/// the accepted scope even on a wake with only a feature publication.
#[derive(Default)]
pub struct SurfaceUpdates {
    readers: RefCell<Vec<PublicationReader>>,
}

impl SurfaceUpdates {
    pub fn register(&self, read: impl Fn(&ScopeStamp) + 'static) {
        self.readers.borrow_mut().push(Box::new(read));
    }

    pub fn poll(&self, scope: &ScopeStamp) {
        for read in self.readers.borrow().iter() {
            read(scope);
        }
    }
}

pub type SharedResourceInit = Box<
    dyn FnOnce(&Arc<Requests>, Option<Arc<dyn OutputStreamConnector>>) -> Arc<dyn Any + Send + Sync>
        + Send,
>;

/// Client-neutral workspace and transport capability access consumed by UI
/// feature plugins to implement their own workspace-owner traits.
pub trait WorkspaceAccess: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn workspace_root(&self) -> &Path;
    fn service_id(&self) -> &ServiceId;
    fn daemon_service_id(&self) -> Result<ServiceId, String>;
    fn retired(&self) -> bool;
    fn is_live(&self) -> bool;
    fn is_invalidated(&self) -> bool;
    fn output_scope(&self) -> &Arc<LeaseScope>;
    fn requests(&self) -> &Arc<Requests>;
    fn bootstrap(&self) -> WireBootstrap;
    fn backend(&self) -> BackendHandle;
    fn cached_session_keys(&self) -> Vec<SessionKey>;
    fn client_shared_resource(
        &self,
        type_id: TypeId,
        init: SharedResourceInit,
    ) -> Arc<dyn Any + Send + Sync>;
}

/// Cache and clone one client-scoped capability built from the shared request
/// lane and optional output connector.
pub fn shared_client_resource<T: Clone + Send + Sync + 'static>(
    workspace: &impl WorkspaceAccess,
    init: impl FnOnce(&Arc<Requests>, Option<Arc<dyn OutputStreamConnector>>) -> T + Send + 'static,
) -> T {
    let boxed = workspace.client_shared_resource(
        TypeId::of::<T>(),
        Box::new(move |requests, connector| Arc::new(init(requests, connector))),
    );
    (*boxed)
        .downcast_ref::<T>()
        .expect("shared_client_resource initialized with consistent type")
        .clone()
}

/// Host-installed lookup returning the live acquired workspace handle for a
/// serialized `WorkspaceKey` (or the selected workspace when omitted).
pub type WorkspaceResolver = fn(Option<&str>) -> Result<Arc<dyn WorkspaceAccess>, String>;

static HYBRID_WORKSPACE_RESOLVER: OnceLock<WorkspaceResolver> = OnceLock::new();

/// Installs the process-global resolver used by hybrid plugin backends.
/// Repeated calls after the first registration are ignored safely.
pub fn install_workspace_resolver(resolver: WorkspaceResolver) {
    let _ = HYBRID_WORKSPACE_RESOLVER.set(resolver);
}

/// Resolves the active live workspace handle through the host-installed resolver.
/// Must be called synchronously before any `.await` when the host stores its
/// active connection in thread-local storage.
pub fn resolve_hybrid_workspace(
    workspace_key: Option<&str>,
) -> Result<Arc<dyn WorkspaceAccess>, String> {
    let resolver = HYBRID_WORKSPACE_RESOLVER
        .get()
        .ok_or_else(|| "Workspace resolver has not been installed by host".to_owned())?;
    resolver(workspace_key)
}

#[cfg(test)]
mod tests {
    use morino_api::BackendId;
    use morino_domain::workspace::WorkspaceId;
    use tokio::runtime::Builder;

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
    fn scope_stamp_same_workspace_matches_only_non_empty_equal_workspaces() {
        let live_a = stamp(1, "local", "ws-a", 1);
        let offline_a = ScopeStamp {
            request: 1,
            service: None,
            workspace: live_a.workspace.clone(),
        };
        let retry_a = ScopeStamp {
            request: 2,
            service: None,
            workspace: live_a.workspace.clone(),
        };
        let reconnected_a = stamp(2, "local", "ws-a", 2);
        let live_b = stamp(1, "local", "ws-b", 1);
        let empty = ScopeStamp::default();

        assert!(live_a.same_workspace(&offline_a));
        assert!(offline_a.same_workspace(&retry_a));
        assert!(retry_a.same_workspace(&reconnected_a));
        assert!(live_a.same_workspace(&reconnected_a));
        assert!(!live_a.same_workspace(&live_b));
        assert!(!live_a.same_workspace(&empty));
        assert!(!empty.same_workspace(&empty));
    }

    #[test]
    fn publication_slot_wakes_ui_drains_once_and_overwrites_stale_value() {
        let rt = Builder::new_current_thread().enable_time().build().unwrap();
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
                    scope: scope_b.clone(),
                    value: "second",
                }
            );
            assert!(slot.take().is_none());
            assert!(slot.try_take().is_none());

            slot.publish(scope_a.clone(), "cleared");
            slot.clear();
            assert!(slot.take().is_none());

            slot.publish(scope_b.clone(), "scoped");
            assert!(slot.try_take_if(|s| s.matches(&scope_a)).is_none());
            assert_eq!(
                slot.try_take_if(|s| s.matches(&scope_b)),
                Some(Scoped {
                    scope: scope_b,
                    value: "scoped",
                })
            );
            assert!(slot.try_take().is_none());
        });
    }
}

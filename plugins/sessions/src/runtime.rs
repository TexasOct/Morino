//! Host contract for the Sessions runtime plugin and compatible re-exports.
//!
//! The plugin entry point, handle, publication slot and `WorkerPlugin`
//! implementation live in [`crate::plugin`].

use octarium_api::{BackendHandle, WorkspaceKey};
use octarium_ui_core::runtime::scope::WorkspaceAccess;

use crate::controller::details::DetailWorkspace;
pub use crate::plugin::{SessionsFeature, SessionsHandle, SessionsPublication, SessionsSlot};

pub(crate) mod projection;

/// Host-injected workspace lease capabilities needed by the Sessions runtime plugin.
pub trait SessionsWorkspaceOwner: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn backend(&self) -> BackendHandle;
    fn detail_workspace(&self) -> DetailWorkspace<'_>;
    fn is_invalidated(&self) -> bool;
}

impl<W: WorkspaceAccess> SessionsWorkspaceOwner for W {
    fn key(&self) -> &WorkspaceKey {
        WorkspaceAccess::key(self)
    }

    fn backend(&self) -> BackendHandle {
        WorkspaceAccess::backend(self)
    }

    fn detail_workspace(&self) -> DetailWorkspace<'_> {
        DetailWorkspace {
            requests: self.requests(),
            key: self.key(),
            service: self.service_id(),
            retired: self.retired(),
        }
    }

    fn is_invalidated(&self) -> bool {
        WorkspaceAccess::is_invalidated(self)
    }
}

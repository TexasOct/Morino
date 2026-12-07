//! Host contract for the Sessions runtime plugin and compatible re-exports.
//!
//! The plugin installation entry point, handle, publication slot, shutdown gate,
//! and `FeatureRuntime` implementation live in [`crate::plugin`].

use octarium_api::{BackendHandle, WorkspaceKey};

use crate::controller::details::DetailWorkspace;
pub use crate::plugin::{
    SessionsFeature, SessionsHandle, SessionsPublication, SessionsSlot, install,
};

pub(crate) mod projection;

/// Host-injected workspace lease capabilities needed by the Sessions runtime plugin.
pub trait SessionsWorkspaceOwner: Send + Sync + 'static {
    fn key(&self) -> &WorkspaceKey;
    fn backend(&self) -> BackendHandle;
    fn detail_workspace(&self) -> DetailWorkspace<'_>;
    fn is_invalidated(&self) -> bool;
}

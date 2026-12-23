//! Workspace registry and project identity helpers.
pub(crate) mod api;
pub mod registry;

pub use api::{
    CapturedRegistryRemoval, RegistryAccess, RegistryRemovalFailure, RegistryRemovalReceipt,
    SessionReadRegistry, SessionReadSource, WorkspaceDispatchAdmission, WorkspaceDispatchWinner,
    WorkspaceNativeAckRecorder, WorkspaceRegistryAdapter, WorkspaceRegistryKey,
};

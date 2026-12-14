//! UI-independent daemon connection and typed backend adapters.
//!
//! Blocking calls belong on the caller's background executor; workspace tokens
//! and cancellation admission remain memory-only. This module never opens a
//! backend store or constructs an agent runtime.
pub mod backend;
mod connect;
mod control;
mod dial;
pub mod remote;

pub use backend::{RemoteBackend, RemoteWorkspace};
pub use connect::{BusinessConnection, BusinessConnector};
pub use control::{
    ClientControl, PermissionLease, PreparedRegistryCommand, PreparedWorkspaceExecution,
    PreparedWorkspaceReservation, RegistryCommandObservation, WorkspaceExecutionOriginal,
    WorkspaceReservationOriginal,
};
pub(crate) use dial::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use dial::connect_local_at;
pub use dial::{LocalDaemon, hello_for_socket};
pub use octarium_ui_ipc::{Connection, ConnectionError, hello};
pub use remote::{
    CALL_TIMEOUT, Invalidation, InvalidationReason, LinkHealth, LinkHealthSnapshot,
    MAX_SUBSCRIPTION_EVENTS, RemoteClient, RemoteError, RemoteSubscription, SubscriptionFrame,
};

#[cfg(test)]
#[path = "ipc/tests/files.rs"]
mod file_tests;
#[cfg(any(test, feature = "service-tests"))]
#[path = "../tests/support/ipc_fixtures.rs"]
pub(crate) mod fixtures;

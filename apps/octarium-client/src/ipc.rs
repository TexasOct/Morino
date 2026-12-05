//! UI-independent daemon connection and typed backend adapters.
//!
//! Blocking calls belong on the caller's background executor; workspace tokens
//! and cancellation admission remain memory-only. This module never opens a
//! backend store or constructs an agent runtime.
mod archive;
pub(crate) mod backend;
mod connect;
mod control;
mod dial;
mod files;
#[cfg(test)]
pub(crate) mod fixtures;
mod git;
#[cfg(all(test, unix))]
mod pty;
pub(crate) mod remote;
mod workspace;

pub use backend::{HistoryDemand, HistoryLoad, HistoryStatus, RemoteBackend, RemoteWorkspace};
pub use connect::{BusinessConnection, BusinessConnector};
pub use control::{
    ClientControl, PermissionLease, PreparedRegistryCommand, PreparedWorkspaceExecution,
    PreparedWorkspaceReservation, RegistryCommandObservation, RegistryCommandOutcome,
    WorkspaceExecutionOriginal, WorkspaceExecutionOutcome, WorkspaceNativeAcceptance,
    WorkspaceProvisioningOutcome, WorkspaceReservation, WorkspaceReservationOriginal,
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use dial::connector::managed_profile_from_environment;
pub use dial::{
    LocalDaemon,
    connector::{default_socket_path, hello_for_socket},
};
pub use files::{
    CapturedFileDirectory, FileCreateOriginal, FileCreateOutcome, PreparedFileCreate, RemoteFiles,
};
pub use git::{GitCancellation, RemoteGit, RemoteGitOperation, RemoteGitResult};
pub use octarium_client_ipc::{Connection, ConnectionError, hello};
pub use octarium_ui_terminal::daemon::{PtyOpener, PtyOutput, PtySize, PtyStatus, RemotePty};
pub use remote::{
    CALL_TIMEOUT, Invalidation, InvalidationReason, LinkHealth, LinkHealthSnapshot,
    MAX_SUBSCRIPTION_EVENTS, RemoteClient, RemoteError, RemoteSubscription, SubscriptionFrame,
    session_detail::SessionDetail,
};
pub use workspace::{
    OwnerAdmissionToken, OwnerShutdownPoll, WorkspaceAcquirePoll, WorkspaceAcquireToken,
    WorkspaceBinding, WorkspaceClient,
};

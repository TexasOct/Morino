//! UI-independent daemon connection and typed backend adapters.
//!
//! Blocking calls belong on the caller's background executor; workspace tokens
//! and cancellation admission remain memory-only. This module never opens a
//! backend store or constructs an agent runtime.
pub mod backend;
mod connect;
mod control;
mod dial;
pub(crate) mod host_agents;
pub(crate) mod notifications;
pub mod remote;
pub(crate) mod surface;

pub use backend::{RemoteBackend, RemoteWorkspace};
pub use connect::{BusinessConnection, BusinessConnector};
pub use control::{
    ClientControl, PermissionLease, PreparedRegistryCommand, PreparedWorkspaceExecution,
    PreparedWorkspaceReservation, RegistryCommandObservation, WorkspaceExecutionOriginal,
    WorkspaceReservationOriginal,
};
pub(crate) use dial::DeviceRoutesStream;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) use dial::connect_local;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use dial::connect_local_at;
#[cfg(feature = "service-tests")]
pub use dial::pair_with_host_with_relay;
pub use dial::{
    CompletedPairing, DiscoveredHost, LocalDaemon, PairInput, default_device_name,
    discover_host_by_pin, discover_nearby_hosts, hello_for_socket, pair_with_host,
    pair_with_host_with_relays, parse_host_port_override,
};
pub use morino_ui_core::ipc::{Connection, ConnectionError, hello};
pub use remote::{
    CALL_TIMEOUT, Invalidation, InvalidationReason, LinkHealth, LinkHealthSnapshot,
    MAX_SUBSCRIPTION_EVENTS, RemoteClient, RemoteError, RemoteSubscription, SubscriptionFrame,
};

#[cfg(any(test, feature = "service-tests"))]
#[path = "../tests/support/ipc_fixtures.rs"]
pub(crate) mod fixtures;
#[cfg(test)]
mod tests;

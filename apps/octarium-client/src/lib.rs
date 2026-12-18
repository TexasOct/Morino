//! Client side of a remote Octarium backend.
//!
//! [`Connection`] is the framing boundary. [`RemoteClient`] owns the reader
//! thread, correlates interleaved results and performs typed operations.
//! [`RemoteWorkspace`] and [`RemoteBackend`] expose that client as the
//! production `octarium-api` backend for one acquired daemon workspace.
//!
//! Boundary rules:
//! - `Connection` never spawns; [`RemoteClient`] owns its single reader thread so interleaved
//!   responses reach the matching pending request.
//! - Frames are encoded and decoded with the *negotiated* limits, never with a local default, so a
//!   peer cannot widen its own bound after the handshake.
//! - Protocol values stay wire values: `octarium-api` types are mapped before they reach this crate
//!   and after they leave it.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "ios")),
    allow(dead_code, unused_imports)
)]
// Some host modules (GPUI native keyboard routing) are compiled twice: into
// this library and, through `#[path]`, into an integration harness. Only the
// crate's own name resolves in both, so it needs an in-crate alias.
extern crate self as octarium_client;

use octarium_ui_core::ipc::async_runtime;
mod composition;
pub mod daemon;
mod ipc;
mod logging;
mod management;
mod persistence;
/// Headless surface for the workspace service-level suites.
#[cfg(feature = "service-tests")]
#[path = "../tests/support/service_tests.rs"]
pub mod service_tests;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod updates;

pub mod nsh;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod runtime;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use nsh::App;

/// App-local components are also registered by NSH's generated native host.
#[cfg(all(target_os = "macos", feature = "appkit", not(feature = "gpui")))]
#[nsh_core::prelude::native_components(macos)]
pub fn app_components(components: &nsh_platform_macos::Components) {
    nsh::framework::appkit::register_components(components);
}

/// App-local components of the iOS hosts and runners (`#[native_components(ios)]`).
#[cfg(target_os = "ios")]
#[nsh_core::prelude::native_components(ios)]
pub fn app_components(components: &nsh_platform_ios::Components) {
    nsh::framework::ios::register_components(components);
}

/// The UI set an NSH host imports as `octarium-client/native`.
///
/// The app draws its own Rust root ([`App`]) and ships no TSX screens, so the
/// set is empty: its native components travel through [`app_components`] on
/// the platform `Components` registry instead. The entry exists so
/// `nsh`'s generated workspace (`nsh.json` `"rust"`) has the root entry it
/// calls.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[nsh_core::prelude::native_module("octarium-client/native")]
pub fn native(_registry: &mut nsh_core::element::Registry) {
    #[cfg(all(target_os = "macos", feature = "appkit", not(feature = "gpui")))]
    if let Some(code) = nsh::framework::appkit::init_for_runner() {
        let status = if code == std::process::ExitCode::SUCCESS {
            0
        } else {
            1
        };
        std::process::exit(status);
    }
}

// The legacy GPUI client shell and its reference sources have been removed;
// Git history retains them. Earlier `nsh-neutral-surfaces` snapshot provenance
// lives under `.archive/nsh-reference-cleanup/`.
// Public connection/backend types remain re-exported from the crate root for
// headless callers; neither app imports the other.
pub use daemon::default_socket_path;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use daemon::managed_profile_from_environment;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub use ipc::connect_local_at;
pub use ipc::{
    BusinessConnection, BusinessConnector, CALL_TIMEOUT, ClientControl, Connection,
    ConnectionError, Invalidation, InvalidationReason, LinkHealth, LinkHealthSnapshot, LocalDaemon,
    MAX_SUBSCRIPTION_EVENTS, PermissionLease, PreparedRegistryCommand, PreparedWorkspaceExecution,
    PreparedWorkspaceReservation, RegistryCommandObservation, RemoteBackend, RemoteClient,
    RemoteError, RemoteSubscription, RemoteWorkspace, SubscriptionFrame,
    WorkspaceExecutionOriginal, WorkspaceReservationOriginal, backend, hello, hello_for_socket,
    remote,
};

//! Client side of a remote Morino backend.
//!
//! [`Connection`] is the framing boundary. [`RemoteClient`] owns the reader
//! thread, correlates interleaved results and performs typed operations.
//! [`RemoteWorkspace`] and [`RemoteBackend`] expose that client as the
//! production `morino-api` backend for one acquired daemon workspace.
//!
//! Boundary rules:
//! - `Connection` never spawns; [`RemoteClient`] owns its single reader thread so interleaved
//!   responses reach the matching pending request.
//! - Frames are encoded and decoded with the *negotiated* limits, never with a local default, so a
//!   peer cannot widen its own bound after the handshake.
//! - Protocol values stay wire values: `morino-api` types are mapped before they reach this crate
//!   and after they leave it.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "ios")),
    allow(dead_code, unused_imports)
)]
// Some host modules (GPUI native keyboard routing) are compiled twice: into
// this library and, through `#[path]`, into an integration harness. Only the
// crate's own name resolves in both, so it needs an in-crate alias.
extern crate self as morino_client;

use morino_ui_core::ipc::async_runtime;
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

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod bridge;
pub mod core;
#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/support/nsh_harness.rs"]
pub(crate) mod harness;
// Unconditional: `platform::run` also answers on targets without a desktop
// host, so the binary always has one entry.
pub mod platform;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod runtime;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use platform::App;

/// App-local components are also registered by NSH's generated native host.
#[cfg(all(target_os = "macos", feature = "appkit", not(feature = "gpui")))]
#[nsh_core::prelude::native_components(macos)]
pub fn app_components(components: &nsh_platform_macos::Components) {
    platform::appkit::register_components(components);
}

/// App-local components of the iOS hosts and runners (`#[native_components(ios)]`).
#[cfg(target_os = "ios")]
#[nsh_core::prelude::native_components(ios)]
pub fn app_components(components: &nsh_platform_ios::Components) {
    platform::ios::register_components(components);
}

/// The UI set an NSH host imports as `morino-client/native`.
///
/// The app draws its own Rust root ([`App`]) by default and exports its bridge
/// modules for the opt-in TSX UI (`apps/morino-client/views`). Its native
/// components travel through [`app_components`] on the platform `Components`
/// registry instead.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[nsh_core::prelude::native_module("morino-client/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    bridge::register(registry);
}

// The legacy GPUI client shell and its reference sources have been removed;
// Git history retains them. Earlier `nsh-neutral-surfaces` snapshot provenance
// lives under `.archive/nsh-reference-cleanup/`.
// Public connection/backend types remain re-exported from the crate root for
// headless callers; neither app imports the other.
pub use daemon::default_socket_path;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use daemon::managed_profile_from_environment;
pub use ipc::{
    BusinessConnection, BusinessConnector, CALL_TIMEOUT, ClientControl, Connection,
    ConnectionError, Invalidation, InvalidationReason, LinkHealth, LinkHealthSnapshot, LocalDaemon,
    MAX_SUBSCRIPTION_EVENTS, PermissionLease, PreparedRegistryCommand, PreparedWorkspaceExecution,
    PreparedWorkspaceReservation, RegistryCommandObservation, RemoteBackend, RemoteClient,
    RemoteError, RemoteSubscription, RemoteWorkspace, SubscriptionFrame,
    WorkspaceExecutionOriginal, WorkspaceReservationOriginal, backend, hello, hello_for_socket,
    remote,
};

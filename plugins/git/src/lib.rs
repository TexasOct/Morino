//! The Git feature: the read-only reader over the injected lane, the lane seam
//! the client adapts, repository onboarding drafts, the surface plugin, and the
//! typed NSH native bridge (`morino-ui-git/native`) consumed by `views/`.

pub(crate) mod bridge;
pub(crate) mod changes;
pub(crate) mod graph;
pub mod hybrid;
pub mod i18n;
pub mod ipc;
pub mod local_summary;
pub mod overview;
pub mod pane;
pub(crate) mod patch;
pub mod plugin;
pub mod port;
pub mod reader;
pub mod runtime;
pub mod setup;
pub(crate) mod status;
pub mod surface;

pub use hybrid::rust_plugin;

/// Typed Git native bridge exported as `morino-ui-git/native`.
#[nsh_core::prelude::native_module("morino-ui-git/native")]
pub fn native(registry: &mut nsh_core::element::Registry) {
    bridge::register(registry);
}

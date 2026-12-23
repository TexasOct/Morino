//! L5 client composition layer: feature plugin catalog, trait adapters,
//! connection-scoped services, and generic daemon transport routing.

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod daemon_bridge;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod plugins;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod services;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod surface_sync;

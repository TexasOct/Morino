//! Shared client business core, headless surface state, preferences, updates,
//! process state, and launch parsing.

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod client;
#[cfg(target_os = "macos")]
pub(crate) mod install_exit;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod launch;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod preferences;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod process;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod surface;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod updates;

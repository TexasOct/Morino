//! Shared client business core, headless surface state, preferences, updates,
//! process state, and launch parsing.

pub(crate) mod client;
#[cfg(target_os = "macos")]
pub(crate) mod install_exit;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod launch;
pub(crate) mod preferences;
pub mod process;
pub(crate) mod surface;
pub(crate) mod updates;

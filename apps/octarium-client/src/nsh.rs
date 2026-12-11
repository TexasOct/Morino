//! The NSH app: one root, one window tree, two desktop hosts.
//!
//! Platform selection, native component registration and the launch/teardown
//! sequence live in [`framework`]; process-wide state lives in [`process`].
//! Everything else here is the app itself.

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod app;
// Unconditional: `framework::run` also answers on targets without a desktop
// host, so the binary always has one entry.
pub(crate) mod framework;
#[cfg(target_os = "macos")]
mod install_exit;
#[cfg(any(target_os = "macos", test))]
mod launch;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod plugins;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod process;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod ui;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod window;

/// Retained native views the desktop hosts mount, plus the seam the native
/// probes build directly. Feature crates supply the protocol these speak.
#[cfg(target_os = "macos")]
pub mod native {
    pub use super::framework::native::*;
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use app::App;
#[cfg(all(any(test, feature = "service-tests"), target_os = "macos"))]
pub(crate) use ui::shell::sidebar::assert_background_activity_row;

/// Runs the desktop client on the host selected by the crate features.
pub fn run() -> std::process::ExitCode {
    framework::run()
}

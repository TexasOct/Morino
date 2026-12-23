//! The NSH app: one root, one surface frame, two desktop hosts.
//!
//! Platform selection, native component registration and the launch/teardown
//! sequence live in [`framework`]; process-wide state lives in [`process`].
//! Everything else here is the app itself.

use std::process::ExitCode;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod app;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod app_host;
#[cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cef-browser"))]
mod chromium;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod hosts;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod preferences;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod projects;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod shell;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod sidebar;
// Unconditional: `framework::run` also answers on targets without a desktop
// host, so the binary always has one entry.
pub mod framework;
/// Retained native components shared by both desktop hosts and their probes.
#[cfg(target_os = "macos")]
pub use framework::native;
#[cfg(target_os = "macos")]
mod install_exit;
#[cfg(any(target_os = "macos", test))]
mod launch;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub mod process;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod updates;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use app::App;

/// Runs the desktop client on the host selected by the crate features.
pub fn run() -> ExitCode {
    framework::run()
}

#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/support/nsh_harness.rs"]
mod harness;

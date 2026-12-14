//! The NSH app: one root, one surface frame, two desktop hosts.
//!
//! Platform selection, native component registration and the launch/teardown
//! sequence live in [`framework`]; process-wide state lives in [`process`].
//! Everything else here is the app itself.

mod app;
mod app_host;
#[cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cef-browser"))]
mod chromium;
mod hosts;
mod preferences;
mod projects;
mod shell;
mod sidebar;
// Unconditional: `framework::run` also answers on targets without a desktop
// host, so the binary always has one entry.
pub mod framework;
/// Retained native components shared by both desktop hosts and their probes.
pub use framework::native;
mod install_exit;
mod launch;
pub mod process;
mod updates;
pub use app::App;

/// Runs the desktop client on the host selected by the crate features.
pub fn run() -> std::process::ExitCode {
    framework::run()
}

#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/support/nsh_harness.rs"]
mod harness;

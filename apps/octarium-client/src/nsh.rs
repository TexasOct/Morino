//! The NSH app: one root, one surface frame, two desktop hosts.
//!
//! Platform selection, native component registration and the launch/teardown
//! sequence live in [`framework`]; process-wide state lives in [`process`].
//! Everything else here is the app itself.

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod app;
mod app_host;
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
/// Retained native components shared by both desktop hosts and their probes.
#[cfg(target_os = "macos")]
pub use framework::native;
// Unconditional: `framework::run` also answers on targets without a desktop
// host, so the binary always has one entry.
pub(crate) mod framework;
#[cfg(target_os = "macos")]
mod install_exit;
#[cfg(any(target_os = "macos", test))]
mod launch;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) mod process;
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod updates;
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use app::App;

/// Service-test seam for the workspace activity projection.
///
/// The sidebar used to own this assertion. Activity now belongs to the
/// workspace snapshot consumed by surface plugins, so the check stays at the
/// composition boundary instead of reviving a shell module.
#[cfg(feature = "service-tests")]
pub(crate) fn assert_background_activity_row(
    snapshot: crate::runtime::snapshot::Snapshot,
    key: &octarium_api::WorkspaceKey,
) {
    let activity = snapshot
        .member_activity
        .get(key)
        .expect("background workspace in activity snapshot");
    assert!(
        activity.running > 0
            || activity.activity == octarium_api::observe::summary::Activity::Active,
        "a live turn keeps the workspace active whether it streams or waits"
    );
}

/// Runs the desktop client on the host selected by the crate features.
pub fn run() -> std::process::ExitCode {
    framework::run()
}

#[cfg(all(test, target_os = "macos"))]
mod harness;

//! Host quit bridge: the app asks, the running host ends the process.
//!
//! The NSH AppKit runner owns its event loop; GPUI runs AppKit's delegate
//! beside GPUI and answers `applicationShouldTerminate:`.

#[cfg(not(feature = "gpui"))]
use nsh_core::element::desktop;

use super::Host;

/// Flushes preferences and releases native desktop resources before exit.
///
/// Shared by app-initiated quits and update restarts so both hosts run the
/// same teardown before the native host ends.
pub(crate) fn teardown() {
    let _ = super::startup::finish_active(std::process::ExitCode::SUCCESS);
}

/// Restarts the app through the running host after an update swap.
///
/// Must be called on the NSH engine thread (active reactive runtime), not
/// inside `run_on_main_thread`.
pub(crate) fn restart(host: Host) -> Result<(), String> {
    match host {
        #[cfg(not(feature = "gpui"))]
        Host::AppKit => {
            desktop::restart();
            Ok(())
        }
        #[cfg(feature = "gpui")]
        Host::Gpui => {
            nsh_core::restart::spawn_after_exit().map_err(|error| error.to_string())?;
            nsh_core::element::spawn(async {
                end(Host::Gpui).await;
            });
            Ok(())
        }
    }
}

/// Ends the app through the running host.
///
/// Returns only when the host kept running after the handoff started: the app
/// then reports the failure and offers its retry.
#[cfg(feature = "gpui")]
pub(crate) async fn end(host: Host) {
    match host {
        Host::Gpui => super::gpui::quit::terminate().await,
    }
}

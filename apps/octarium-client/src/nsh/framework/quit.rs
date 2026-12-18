//! Host quit bridge: the app asks, the running host ends the process.
//!
//! The NSH AppKit runner owns its event loop; GPUI runs AppKit's delegate
//! beside GPUI and answers `applicationShouldTerminate:`.

#[cfg(not(feature = "gpui"))]
use nsh_core::element::desktop;

use super::Host;

/// Receives the host's own quit request (Cmd+Q, the Dock menu) before the host
/// terminates it. The app turns it into the same shutdown as its tray command.
pub(crate) fn bind(host: Host, request: impl Fn() -> bool + Send + 'static) {
    match host {
        #[cfg(not(feature = "gpui"))]
        Host::AppKit => drop(request),
        #[cfg(feature = "gpui")]
        Host::Gpui => drop(nsh_core::element::run_on_main_thread(move || {
            super::gpui::quit::bind(request);
        })),
    }
}

/// Withdraws a quit this app asked for and has not handed off yet.
pub(crate) fn cancel(host: Host) {
    match host {
        #[cfg(not(feature = "gpui"))]
        Host::AppKit => desktop::cancel_quit_request(),
        #[cfg(feature = "gpui")]
        Host::Gpui => drop(nsh_core::element::run_on_main_thread(
            super::gpui::quit::cancel,
        )),
    }
}

/// Restarts the app after an update has been swapped in on disk.
///
/// Must be called on the NSH engine thread (active reactive runtime), not
/// inside `run_on_main_thread`.
#[cfg(not(feature = "gpui"))]
pub(crate) fn restart_appkit() {
    desktop::restart();
}

/// Ends the app through the running host.
///
/// Returns only when the host kept running after the handoff started: the app
/// then reports the failure and offers its retry. The AppKit runner leaves this
/// future pending because its event loop owns the exit.
pub(crate) async fn end(host: Host) {
    match host {
        #[cfg(not(feature = "gpui"))]
        Host::AppKit => {
            desktop::quit();
            std::future::pending::<()>().await
        }
        #[cfg(feature = "gpui")]
        Host::Gpui => super::gpui::quit::terminate().await,
    }
}

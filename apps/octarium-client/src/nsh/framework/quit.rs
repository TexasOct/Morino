//! Host quit bridge: the app asks, the running host ends the process.
//!
//! The NSH AppKit runner owns its event loop, so its own quit is the last call.
//! The GPUI Fast host runs AppKit's delegate beside GPUI, where the process
//! exits only after `applicationShouldTerminate:` answers; that bridge hands
//! the request back to the app so the shutdown can finish first.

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

/// Stops AppKit's event loop on the main thread so a requested install can
/// finish the client's save barrier. Returns whether the stop was requested; a
/// stopped application or one showing a modal keeps running.
#[cfg(any(feature = "ota-preview", target_arch = "aarch64"))]
pub(crate) fn stop_event_loop() -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::NSPoint;

    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(main);
    if !app.isRunning() || app.modalWindow().is_some() {
        return false;
    }
    let Some(wake) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    ) else {
        return false;
    };
    app.stop(None);
    app.postEvent_atStart(&wake, true);
    true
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

//! Client-only handoff at the end of a native host run.
use std::{
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static CHECKPOINT_FAILED: AtomicBool = AtomicBool::new(false);

#[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
#[derive(Clone)]
pub(super) struct InstallAction(pub std::rc::Rc<dyn Fn(crate::updates::ReleaseId)>);

#[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
static INSTALLATION: std::sync::Mutex<Option<crate::updates::install::Installation>> =
    std::sync::Mutex::new(None);

#[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
pub(super) fn stop_for_install(installation: crate::updates::install::Installation) -> bool {
    let mut pending = INSTALLATION.lock().unwrap();
    if pending.is_some() || !stop_native_loop() {
        return false;
    }
    *pending = Some(installation);
    true
}

pub(super) fn record_checkpoint_failure() {
    if STOP_REQUESTED.load(Ordering::Acquire) {
        CHECKPOINT_FAILED.store(true, Ordering::Release);
    }
}

/// Both runners call this after native teardown, while the desktop lock is
/// still held. Only a requested install exit uses the terminal save barrier.
pub(super) fn finish(code: ExitCode) -> ExitCode {
    let for_install = STOP_REQUESTED.load(Ordering::Acquire);
    let saved = super::finish_preferences(for_install);
    if !for_install {
        return code;
    }
    if code != ExitCode::SUCCESS || !saved || CHECKPOINT_FAILED.load(Ordering::Acquire) {
        eprintln!("OTA client exit: unsuccessful shutdown or incomplete save");
        return ExitCode::FAILURE;
    }
    eprintln!("OTA client exit: state saved");
    code
}

pub(super) fn handoff(code: ExitCode) -> ExitCode {
    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    if code == ExitCode::SUCCESS
        && STOP_REQUESTED.load(Ordering::Acquire)
        && let Some(installation) = INSTALLATION.lock().unwrap().take()
        && let Err(error) = installation.exec_after_save()
    {
        eprintln!("OTA installer handoff: {error}");
        return ExitCode::FAILURE;
    }
    #[cfg(feature = "ota-preview")]
    if code == ExitCode::SUCCESS
        && STOP_REQUESTED.load(Ordering::Acquire)
        && let Err(error) = crate::updates::exit_probe::exec_after_save(
            PREVIEW_SOCKET.get().expect("preview socket configured"),
        )
    {
        eprintln!("OTA preview helper handoff: {error}");
        return ExitCode::FAILURE;
    }
    code
}

#[cfg(feature = "ota-preview")]
static PREVIEW_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "ota-preview")]
static PREVIEW_SOCKET: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

#[cfg(feature = "ota-preview")]
pub(super) fn configure_preview(socket: Option<&std::path::Path>) -> Result<(), &'static str> {
    if std::env::var_os("OCTARIUM_OTA_PREVIEW_EXIT").is_none_or(|value| value != "1") {
        return Ok(());
    }
    let socket = socket.ok_or("OTA exit preview requires an explicit --socket")?;
    if !std::env::var_os("OCTARIUM_CLIENT_DATA_DIR")
        .is_some_and(|dir| std::path::Path::new(&dir).is_absolute())
    {
        return Err(
            "OTA exit preview requires --socket and an explicit absolute OCTARIUM_CLIENT_DATA_DIR",
        );
    }
    PREVIEW_SOCKET
        .set(socket.to_owned())
        .map_err(|_| "OTA exit preview was already configured")?;
    PREVIEW_REQUESTED.store(true, Ordering::Release);
    Ok(())
}

#[cfg(feature = "ota-preview")]
pub(super) fn take_preview_request() -> bool {
    PREVIEW_REQUESTED.swap(false, Ordering::AcqRel)
}

/// The AppKit event loop must return to Rust. GPUI's ordinary terminate call
/// can exit the process inside AppKit before the persistence barrier runs.
#[cfg(any(feature = "ota-preview", target_arch = "aarch64"))]
pub(super) fn stop_native_loop() -> bool {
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
    STOP_REQUESTED.store(true, Ordering::Release);
    app.stop(None);
    app.postEvent_atStart(&wake, true);
    true
}

//! Client update commit and restart coordination via `nsh-updater` and `nsh_core::restart`.
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(super) struct InstallAction(pub std::rc::Rc<dyn Fn(crate::updates::ReleaseId)>);

static CHECKPOINT_FAILED: AtomicBool = AtomicBool::new(false);
static INSTALLING: AtomicBool = AtomicBool::new(false);

pub(super) fn record_checkpoint_failure() {
    if INSTALLING.load(Ordering::Acquire) {
        CHECKPOINT_FAILED.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "macos")]
pub(super) fn begin_install() {
    CHECKPOINT_FAILED.store(false, Ordering::Release);
    INSTALLING.store(true, Ordering::Release);
}

#[cfg(target_os = "macos")]
pub(super) fn reset_install_state() {
    CHECKPOINT_FAILED.store(false, Ordering::Release);
    INSTALLING.store(false, Ordering::Release);
}

/// Flushes preferences durably, captures the bundle path prior to swapping
/// `Contents`, and atomically commits `staged` into the running bundle.
#[cfg(target_os = "macos")]
pub(super) fn commit_staged_update(staged: nsh_updater::install::Staged) -> Result<(), String> {
    begin_install();
    let saved = super::process::finish_preferences(true);
    if !saved || CHECKPOINT_FAILED.load(Ordering::Acquire) {
        reset_install_state();
        return Err("client preferences checkpoint did not complete".into());
    }
    // Capture the bundle path before `staged.finish()` swaps `Contents`.
    nsh_core::restart::remember_program();
    if let Err(error) = staged.finish() {
        reset_install_state();
        return Err(error.to_string());
    }
    // Best-effort hot reload so the running daemon picks up the updated bundle
    // binary while `morino-supervisor` keeps live PTYs and agents alive.
    let state_dir = std::path::PathBuf::from(octarium_paths::UserPaths::discover().data())
        .join("manager/local");
    if let Err(error) = octarium_daemon_manager::reload_deployment(&state_dir)
        && error.kind() != octarium_daemon_manager::FailureKind::Unavailable
    {
        eprintln!("OTA daemon reload skipped: {error}");
    }
    Ok(())
}

//! Client update commit and restart coordination via `nsh-updater` and `nsh_core::restart`.
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
#[derive(Clone)]
pub(super) struct InstallAction(pub std::rc::Rc<dyn Fn(crate::updates::ReleaseId)>);

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallFailure {
    pub stage: &'static str,
    pub message: String,
}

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

#[cfg(target_os = "macos")]
fn commit_with(
    flush: impl FnOnce() -> Result<(), String>,
    finish: impl FnOnce() -> Result<(), String>,
    freeze: impl FnOnce(),
) -> Result<(), InstallFailure> {
    INSTALLING.store(true, Ordering::Release);
    if CHECKPOINT_FAILED.load(Ordering::Acquire) {
        reset_install_state();
        return Err(InstallFailure {
            stage: "checkpoint",
            message: "client checkpoint did not complete".into(),
        });
    }
    if let Err(message) = flush() {
        reset_install_state();
        return Err(InstallFailure {
            stage: "checkpoint",
            message,
        });
    }
    if CHECKPOINT_FAILED.load(Ordering::Acquire) {
        reset_install_state();
        return Err(InstallFailure {
            stage: "checkpoint",
            message: "client checkpoint did not complete".into(),
        });
    }
    if let Err(message) = finish() {
        reset_install_state();
        return Err(InstallFailure {
            stage: "swap",
            message,
        });
    }
    freeze();
    Ok(())
}

/// Flushes preferences durably, captures the bundle path prior to swapping
/// `Contents`, atomically commits `staged` into the running bundle, and then
/// freezes the presentation store before restart.
#[cfg(target_os = "macos")]
pub(super) fn commit_staged_update(
    staged: nsh_updater::install::Staged,
) -> Result<(), InstallFailure> {
    commit_with(
        super::process::flush_preferences_for_install,
        move || {
            // Capture the bundle path before `staged.finish()` swaps `Contents`.
            nsh_core::restart::remember_program();
            staged.finish().map(|_| ()).map_err(|e| e.to_string())
        },
        super::process::freeze_presentation_after_install,
    )?;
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::cell::RefCell;

    use super::*;

    static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn checkpoint_failure_recorded_before_commit_is_preserved() {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        begin_install();
        record_checkpoint_failure();
        let called = RefCell::new(Vec::new());
        let result = commit_with(
            || {
                called.borrow_mut().push("flush");
                Ok(())
            },
            || {
                called.borrow_mut().push("finish");
                Ok(())
            },
            || called.borrow_mut().push("freeze"),
        );
        assert_eq!(result.unwrap_err().stage, "checkpoint");
        assert!(called.borrow().is_empty());
        assert!(!INSTALLING.load(Ordering::Acquire));
        assert!(!CHECKPOINT_FAILED.load(Ordering::Acquire));
    }

    #[test]
    fn swap_failure_skips_freeze_and_allows_retry() {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_install_state();
        let calls = RefCell::new(Vec::new());
        let first = commit_with(
            || {
                calls.borrow_mut().push("flush");
                Ok(())
            },
            || {
                calls.borrow_mut().push("finish");
                Err("rename failed".into())
            },
            || calls.borrow_mut().push("freeze"),
        );
        assert_eq!(
            first,
            Err(InstallFailure {
                stage: "swap",
                message: "rename failed".into(),
            })
        );
        assert_eq!(*calls.borrow(), vec!["flush", "finish"]);
        assert!(!INSTALLING.load(Ordering::Acquire));

        calls.borrow_mut().clear();
        let second = commit_with(
            || {
                calls.borrow_mut().push("flush");
                Ok(())
            },
            || {
                calls.borrow_mut().push("finish");
                Ok(())
            },
            || calls.borrow_mut().push("freeze"),
        );
        assert_eq!(second, Ok(()));
        assert_eq!(*calls.borrow(), vec!["flush", "finish", "freeze"]);
        reset_install_state();
    }

    #[test]
    fn flush_failure_aborts_before_swap_and_freeze() {
        let _guard = STATE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        reset_install_state();
        let called = RefCell::new(Vec::new());
        let result = commit_with(
            || {
                called.borrow_mut().push("flush");
                Err("disk full".into())
            },
            || {
                called.borrow_mut().push("finish");
                Ok(())
            },
            || called.borrow_mut().push("freeze"),
        );
        assert_eq!(
            result,
            Err(InstallFailure {
                stage: "checkpoint",
                message: "disk full".into(),
            })
        );
        assert_eq!(*called.borrow(), vec!["flush"]);
        assert!(!INSTALLING.load(Ordering::Acquire));
    }
}

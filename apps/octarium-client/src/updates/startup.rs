//! Startup coordination for the packaged macOS desktop hosts.
use std::{io, path::Path};

use octarium_paths::private::{DeploymentLock, ensure_private_directory};

use super::journal::{BUNDLE, JOURNAL, Journal, WORKSPACE, identity};

const STARTUP_LOCK: &str = "desktop.lock";

/// Hold this through preference shutdown as well as the UI event loop. The
/// fence is per-user, not per profile: another window may use a different
/// daemon or client data root while still running the same application bundle.
pub(crate) fn enter() -> io::Result<DeploymentLock> {
    #[cfg(feature = "ota-preview")]
    if let Some(root) = super::exit_probe::preview_lock_root()? {
        let executable = std::env::current_exe()?.canonicalize()?;
        let guard = enter_in(&root)?;
        if let Err(error) = check_installed_bundle(&executable) {
            drop(guard);
            super::exit_probe::recover_on_startup(&executable, &root)?;
            return Err(error);
        }
        return Ok(guard);
    }
    let user = octarium_paths::UserPaths::discover();
    let guard = enter_in(user.root())?;
    let executable = std::env::current_exe()?.canonicalize()?;
    #[cfg(all(target_arch = "aarch64", not(feature = "ota-preview")))]
    if let Err(error) = check_installed_bundle(&executable) {
        drop(guard);
        super::install::recover_on_startup(&executable, user.root())?;
        return Err(error);
    }
    #[cfg(not(all(target_arch = "aarch64", not(feature = "ota-preview"))))]
    check_installed_bundle(&executable)?;
    Ok(guard)
}

/// An interrupted exchange must not let the candidate start on live data.
/// Only the canonical shipping bundle layout participates; CLI/dev binaries
/// outside a bundle do not consult adjacent updater state.
pub(super) fn check_installed_bundle(executable: &Path) -> io::Result<()> {
    if !executable.ends_with("Contents/MacOS/octarium") {
        return Ok(());
    }
    let Some(bundle) = executable.ancestors().nth(3) else {
        return Ok(());
    };
    if bundle.file_name().is_none_or(|name| name != BUNDLE) {
        return Ok(());
    }
    let Some(parent) = bundle.parent() else {
        return Ok(());
    };
    if parent
        .ancestors()
        .any(|path| path.file_name().is_some_and(|name| name == WORKSPACE))
    {
        return Err(io::Error::other(
            "a staged update cannot start on live data",
        ));
    }
    let workspace = parent.join(WORKSPACE);
    let meta = match workspace.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid takes no arguments.
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("unsafe bundle update workspace"));
    }
    if let Some(record) = Journal::read(&workspace.join(JOURNAL))? {
        let allowed = if record.accepted {
            record.candidate
        } else {
            record.old
        };
        if identity(bundle)? != allowed {
            return Err(io::Error::other(
                "bundle update requires recovery before startup",
            ));
        }
    }
    Ok(())
}

pub(super) fn enter_in(user_root: &Path) -> io::Result<DeploymentLock> {
    let directory = user_root.join("update-coordination");
    ensure_private_directory(&directory)?;
    DeploymentLock::acquire_shared(&directory.join(STARTUP_LOCK))
}

pub(super) struct StoppedDesktop {
    _lock: DeploymentLock,
}

impl StoppedDesktop {
    pub(super) fn reserve(user_root: &Path) -> io::Result<Self> {
        let directory = user_root.join("update-coordination");
        ensure_private_directory(&directory)?;
        let lock = DeploymentLock::acquire(&directory.join(STARTUP_LOCK))?;
        Ok(Self { _lock: lock })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_desktop_instances_and_exclusive_update_exclude_one_another() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let appkit = enter_in(&root).unwrap();
        let gpui = enter_in(&root).unwrap();
        assert!(
            matches!(StoppedDesktop::reserve(&root), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        drop(appkit);
        assert!(
            matches!(StoppedDesktop::reserve(&root), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
        );
        drop(gpui);
        let installer = StoppedDesktop::reserve(&root).unwrap();
        assert!(matches!(enter_in(&root), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        drop(installer);
        assert!(enter_in(&root).is_ok());
    }
}

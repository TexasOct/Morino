//! Same-volume copy preflight for the macOS installer. The staged bundle is
//! private, cannot start in normal desktop mode, and is removed on drop until
//! published at the transaction's input path.
use std::{
    ffi::CString,
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

use super::{
    handoff::Handoff,
    journal::{BUNDLE, Identity, JOURNAL, WORKSPACE, identity},
    publisher::run,
};

pub(super) struct StagedBundle {
    app: PathBuf,
    directory: tempfile::TempDir,
    old: Identity,
    candidate: Identity,
}

impl StagedBundle {
    pub(super) fn copy(
        installed: &Path,
        source: &Path,
        cancel: &AtomicBool,
        verify_copy: impl FnOnce(&Path) -> Result<(), ()>,
    ) -> Result<Self, ()> {
        let parent = installed.parent().ok_or(())?;
        if cancel.load(Ordering::Acquire) || installed.file_name().is_none_or(|name| name != BUNDLE)
        {
            return Err(());
        }
        let current = identity(installed).map_err(|_| ())?;
        identity(source).map_err(|_| ())?;
        let workspace = parent.join(WORKSPACE);
        octarium_paths::private::ensure_private_directory(&workspace).map_err(|_| ())?;
        let info = workspace.symlink_metadata().map_err(|_| ())?;
        if !info.is_dir() || info.mode() & 0o077 != 0 || info.dev() != current.device {
            return Err(());
        }
        let directory = tempfile::Builder::new()
            .prefix("candidate-")
            .tempdir_in(workspace)
            .map_err(|_| ())?;
        let app = directory.path().join(BUNDLE);
        run(
            Command::new("/usr/bin/ditto")
                .args(["--rsrc", "--extattr", "--acl"])
                .arg(source)
                .arg(&app),
            cancel,
        )?;
        let staged = identity(&app).map_err(|_| ())?;
        if staged.device != current.device || staged == current {
            return Err(());
        }
        verify_copy(&app)?;
        if cancel.load(Ordering::Acquire)
            || identity(&app).map_err(|_| ())? != staged
            || identity(installed).map_err(|_| ())? != current
        {
            return Err(());
        }
        Ok(Self {
            app,
            directory,
            old: current,
            candidate: staged,
        })
    }

    /// Transfer the verified copy to the helper's fixed input path. Never
    /// overwrite an existing candidate or the predecessor kept for recovery.
    pub(super) fn publish(self, cancel: &AtomicBool) -> io::Result<Handoff> {
        let workspace = self.directory.path().parent().expect("stage has a parent");
        let parent = workspace.parent().expect("workspace has a parent");
        if cancel.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "update cancelled",
            ));
        }
        if identity(&self.app)? != self.candidate || identity(&parent.join(BUNDLE))? != self.old {
            return Err(io::Error::other("verified bundle pair changed"));
        }
        match workspace.join(JOURNAL).symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "an existing update journal requires recovery",
                ));
            }
        }
        let source = CString::new(self.app.as_os_str().as_bytes())?;
        let destination = CString::new(workspace.join(BUNDLE).as_os_str().as_bytes())?;
        // SAFETY: both paths are NUL-terminated and remain live for the call.
        if unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) }
            != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Handoff::for_bundles(self.old, self.candidate))
    }

    #[cfg(test)]
    fn app(&self) -> &Path {
        &self.app
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::updates::startup::check_installed_bundle;

    #[test]
    fn copy_is_verified_on_the_destination_volume_and_discarded_on_rejection() -> io::Result<()> {
        let source = tempfile::tempdir()?;
        let target = tempfile::tempdir()?;
        let source = source.path().canonicalize()?.join(BUNDLE);
        let parent = target.path().canonicalize()?;
        let installed = parent.join(BUNDLE);
        fs::create_dir(&source)?;
        fs::write(source.join("release"), b"candidate")?;
        fs::create_dir(&installed)?;
        fs::write(installed.join("release"), b"current")?;
        let workspace = parent.join(WORKSPACE);
        let cancel = AtomicBool::new(true);
        assert!(StagedBundle::copy(&installed, &source, &cancel, |_| panic!("cancelled")).is_err());
        assert!(!workspace.exists());
        cancel.store(false, Ordering::Release);
        let result = StagedBundle::copy(&installed, &source, &cancel, |app| {
            assert_ne!(app, source);
            assert_eq!(fs::read(app.join("release")).unwrap(), b"candidate");
            Err(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(&workspace)?.count(), 0);
        assert_eq!(fs::read(installed.join("release"))?, b"current");

        let stage = StagedBundle::copy(&installed, &source, &cancel, |_| Ok(())).unwrap();
        assert_eq!(identity(stage.app())?.device, identity(&installed)?.device);
        assert!(check_installed_bundle(&stage.app().join("Contents/MacOS/octarium")).is_err());
        assert_eq!(fs::read(stage.app().join("release"))?, b"candidate");
        drop(stage);
        assert_eq!(fs::read_dir(&workspace)?.count(), 0);

        let cancelled = StagedBundle::copy(&installed, &source, &cancel, |_| Ok(())).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(
            matches!(cancelled.publish(&cancel), Err(e) if e.kind() == io::ErrorKind::Interrupted)
        );
        assert_eq!(fs::read_dir(&workspace)?.count(), 0);
        cancel.store(false, Ordering::Release);

        let blocked = StagedBundle::copy(&installed, &source, &cancel, |_| Ok(())).unwrap();
        let journal = workspace.join(JOURNAL);
        fs::write(&journal, b"interrupted transaction")?;
        assert!(
            matches!(blocked.publish(&cancel), Err(e) if e.kind() == io::ErrorKind::AlreadyExists)
        );
        assert!(!workspace.join(BUNDLE).exists());
        assert_eq!(fs::read(&journal)?, b"interrupted transaction");
        fs::remove_file(journal)?;

        let first = StagedBundle::copy(&installed, &source, &cancel, |_| Ok(())).unwrap();
        let duplicate = StagedBundle::copy(&installed, &source, &cancel, |_| Ok(())).unwrap();
        first.publish(&cancel)?;
        assert!(
            matches!(duplicate.publish(&cancel), Err(e) if e.kind() == io::ErrorKind::AlreadyExists)
        );
        assert_eq!(
            fs::read(workspace.join(BUNDLE).join("release"))?,
            b"candidate"
        );
        assert_eq!(fs::read_dir(workspace)?.count(), 1);
        Ok(())
    }
}

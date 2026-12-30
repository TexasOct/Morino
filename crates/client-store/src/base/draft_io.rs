//! Private local draft directories and stable process locks, shared by the two
//! otherwise independent draft formats. Never unlink a live lock inode.
use std::{
    fs,
    io::{Error, ErrorKind},
    path::Path,
};

use morino_api::{BackendError, ErrorCode};

pub fn private_directory(path: &Path) -> std::io::Result<()> {
    private_directory_with_sync(path, &mut sync_directory)?;
    verify_private_directory(path)
}

// Verify only the caller's dedicated draft directory, not shared ancestors
// such as /tmp or the user's home. Refuse a public root instead of silently
// chmod-ing an arbitrary caller-supplied existing directory.
pub fn verify_private_directory(path: &Path) -> std::io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "client draft root must be a private directory, not a symlink",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or memory/lifetime requirements.
        let owned = metadata.uid() == unsafe { libc::geteuid() };
        if !owned || metadata.mode() & 0o077 != 0 {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "client draft root must be owned by the current user with private permissions",
            ));
        }
    }
    Ok(())
}

pub fn private_directory_with_sync(
    path: &Path,
    sync: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let sandbox_root = morino_paths::private::ios_sandbox_root(path);
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let sandbox_root: Option<std::path::PathBuf> = None;
    private_directory_with_sandbox_and_sync(path, sandbox_root.as_deref(), sync)
}

pub fn private_directory_with_sandbox_and_sync(
    path: &Path,
    sandbox_root: Option<&Path>,
    sync: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let at_sandbox_root = sandbox_root == Some(path);
    let parent = (!at_sandbox_root)
        .then(|| {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
        })
        .flatten();
    if let Some(parent) = parent {
        private_directory_with_sandbox_and_sync(parent, sandbox_root, sync)?;
    }
    if !path.is_dir() {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists && path.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    // Existence is not evidence that an earlier directory fsync succeeded.
    sync(path)?;
    if let Some(parent) = parent {
        sync(parent)?;
    }
    Ok(())
}

pub fn sync_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(unix)]
pub fn lock_document(path: &Path) -> Result<fs::File, BackendError> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| {
            BackendError::new(
                ErrorCode::WriteFailed,
                format!("client draft lock: {error}"),
            )
        })?;
    // SAFETY: file owns the descriptor; its lifetime owns this stable inode lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = Error::last_os_error();
        return Err(BackendError::new(
            if error.kind() == ErrorKind::WouldBlock {
                ErrorCode::Busy
            } else {
                ErrorCode::WriteFailed
            },
            format!("client draft lock: {error}"),
        ));
    }
    Ok(file)
}
#[cfg(not(unix))]
pub fn lock_document(_path: &Path) -> Result<fs::File, BackendError> {
    Err(BackendError::new(
        ErrorCode::Unsupported,
        "durable composer locking is unavailable on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn ios_sandbox_root_stops_sync_and_creates_private_dirs_under_readonly_home() {
        let base = tempfile::tempdir().unwrap();
        let home = base.path().join("container");
        let app_support = home.join("Library").join("Application Support");
        fs::create_dir_all(&app_support).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o555)).unwrap();

        let sandbox_root = morino_paths::private::ios_sandbox_root_for(
            &app_support.join("Morino/client/client-presentation"),
            Some(&home),
        );
        assert_eq!(sandbox_root.as_deref(), Some(app_support.as_path()));

        for leaf in ["layout"] {
            let target = app_support.join("Morino").join("client").join(leaf);
            let mut synced = Vec::new();
            private_directory_with_sandbox_and_sync(
                &target,
                sandbox_root.as_deref(),
                &mut |path| {
                    synced.push(path.to_path_buf());
                    Ok(())
                },
            )
            .unwrap();
            assert!(
                synced.iter().all(|path| path.starts_with(&app_support)),
                "must never sync above sandbox root: {synced:?}"
            );
            assert!(
                !synced.contains(&home),
                "must never sync read-only HOME: {synced:?}"
            );
            verify_private_directory(&target).unwrap();
            for dir in [
                app_support.join("Morino"),
                app_support.join("Morino/client"),
                target,
            ] {
                let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "expected 0o700 on {}", dir.display());
            }
        }

        fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn android_sandbox_root_stops_sync_at_morino_home_without_syncing_files_ancestor() {
        let base = tempfile::tempdir().unwrap();
        let files = base.path().join("files");
        let morino_home = files.join("nsh/app.morino.client/morino");
        fs::create_dir_all(&morino_home).unwrap();
        fs::set_permissions(&files, fs::Permissions::from_mode(0o771)).unwrap();
        fs::set_permissions(&morino_home, fs::Permissions::from_mode(0o700)).unwrap();

        let target = morino_home.join("data/client/layout");
        let sandbox_root = morino_paths::private::android_sandbox_root_for(
            &target,
            Some(&morino_home),
            Some(Path::new("/")),
        );
        assert_eq!(sandbox_root.as_deref(), Some(morino_home.as_path()));

        let mut synced = Vec::new();
        private_directory_with_sandbox_and_sync(&target, sandbox_root.as_deref(), &mut |path| {
            synced.push(path.to_path_buf());
            Ok(())
        })
        .unwrap();

        assert!(
            synced.iter().all(|path| path.starts_with(&morino_home)),
            "must never sync above MORINO_HOME: {synced:?}"
        );
        assert!(
            !synced.contains(&files),
            "must never sync group-writable files ancestor: {synced:?}"
        );
        assert!(
            !synced.contains(&std::path::PathBuf::from("/")),
            "must never sync filesystem root: {synced:?}"
        );
        verify_private_directory(&target).unwrap();
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}

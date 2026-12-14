//! Private local draft directories and stable process locks, shared by the two
//! otherwise independent draft formats. Never unlink a live lock inode.
use std::{fs, path::Path};

use octarium_api::{BackendError, ErrorCode};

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
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "client draft root must be a private directory, not a symlink",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or memory/lifetime requirements.
        let owned = metadata.uid() == unsafe { libc::geteuid() };
        if !owned || metadata.mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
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
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        private_directory_with_sync(parent, sync)?;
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
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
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
        let error = std::io::Error::last_os_error();
        return Err(BackendError::new(
            if error.kind() == std::io::ErrorKind::WouldBlock {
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

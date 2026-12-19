//! Owner-only management files: the deployment lock and private directories.
//!
//! Both the client's registration documents and the desktop daemon manager keep
//! files under paths the user alone may modify. The rules are the same on every
//! platform that has them (macOS, Linux, iOS), so they live here instead of in
//! the process manager a mobile client does not link.
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

/// A stable, owner-only lock inode. Never unlink this file, including on drop.
pub struct DeploymentLock {
    _file: File,
}

impl DeploymentLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
        Self::acquire_with(path, libc::LOCK_EX)
    }

    /// Hold the same inode for a cooperating reader. An exclusive reservation
    /// cannot succeed until all shared holders have closed their handles.
    pub fn acquire_shared(path: &Path) -> io::Result<Self> {
        Self::acquire_with(path, libc::LOCK_SH)
    }

    fn acquire_with(path: &Path, operation: libc::c_int) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;
        validate_file(&metadata)?;
        // SAFETY: file owns a valid descriptor, with no borrowed pointers.
        if unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let named = fs::symlink_metadata(path)?;
        if named.dev() != metadata.dev() || named.ino() != metadata.ino() {
            return Err(io::Error::other("lock path changed during acquisition"));
        }
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(Self { _file: file })
    }
}

/// A management file is a regular, single-link, user-owned file others cannot write.
pub fn validate_file(metadata: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no arguments or side effects.
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "management file must be a regular, single-link, user-owned, non-writable-by-others file",
        ));
    }
    Ok(())
}

/// Verify each ancestor before creating a child. Only root/user-owned,
/// non-writable ancestors are accepted (root-owned sticky temp roots are safe).
/// Root-owned system aliases such as macOS /var are resolved; user symlinks
/// cannot redirect management files. No caller-supplied directory is deleted.
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    inspect_private_directory(path, true)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Apply the same ancestor safety policy without creating directories or
/// changing permissions. Missing ancestors return `NotFound`, not authority.
pub fn validate_private_directory(path: &Path) -> io::Result<()> {
    inspect_private_directory(path, false)
}

fn inspect_private_directory(path: &Path, create: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "private directory must be an absolute path without parent traversal",
        ));
    }
    // SAFETY: geteuid has no arguments or side effects.
    let uid = unsafe { libc::geteuid() };
    // On iOS (including iOS Simulator, where CoreSimulator creates the device
    // `data/` root with mode 0775), the OS sandbox owns every ancestor above
    // the app container (`HOME`). Enforce strict ownership and mode checks
    // starting at the app container root while still verifying every ancestor
    // resolves to a real directory.
    #[cfg(target_os = "ios")]
    let sandbox_root = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|home| path.starts_with(home));
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component);
        // On physical iOS devices, Seatbelt can deny `lstat` on container
        // ancestors above `HOME`; skip them until we reach the app container
        // root, then enforce strict ownership, mode, and symlink checks.
        #[cfg(target_os = "ios")]
        if sandbox_root
            .as_ref()
            .is_some_and(|root| root != &prefix && root.starts_with(&prefix))
        {
            continue;
        }
        let metadata = match fs::symlink_metadata(&prefix) {
            Ok(metadata) => metadata,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                match fs::DirBuilder::new().mode(0o700).create(&prefix) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                fs::symlink_metadata(&prefix)?
            }
            Err(error) => return Err(error),
        };
        let metadata = if metadata.file_type().is_symlink() && metadata.uid() == 0 && prefix != path
        {
            fs::metadata(&prefix)?
        } else {
            metadata
        };
        let sticky_root = metadata.uid() == 0 && metadata.mode() & 0o1000 != 0 && prefix != path;
        if !metadata.is_dir()
            || (metadata.uid() != uid && metadata.uid() != 0)
            || (metadata.mode() & 0o022 != 0 && !sticky_root)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("unsafe private-directory ancestor {}", prefix.display()),
            ));
        }
        if prefix == path && metadata.uid() != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "management directory is not user-owned",
            ));
        }
    }
    Ok(())
}

//! Self-contained owner-only Unix filesystem, lock, and JSON state guards.
#[cfg(feature = "host")]
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[cfg(not(feature = "host"))]
use std::{
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

#[cfg(feature = "host")]
use serde::Serialize;
use serde::de::DeserializeOwned;

const MAX_JSON_BYTES: u64 = 65_536;

/// Stable, owner-only exclusive lock inode. Never unlinked, including on drop.
#[cfg(feature = "host")]
pub struct StateLock {
    _file: File,
}

#[cfg(feature = "host")]
impl StateLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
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
        // SAFETY: `file` owns a valid descriptor with no borrowed pointers.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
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

/// Validates that `metadata` describes a regular, single-link, user-owned file
/// that is not writable by group or others.
pub fn validate_file(metadata: &fs::Metadata) -> io::Result<()> {
    // SAFETY: geteuid has no arguments or side effects.
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "state file must be a regular, single-link, user-owned, non-writable-by-others file",
        ));
    }
    Ok(())
}

/// Ensures `path` exists as an owner-only (`0o700`) directory with safe ancestors.
#[cfg(feature = "host")]
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "private directory must be an absolute path without parent traversal",
        ));
    }
    // SAFETY: geteuid has no arguments or side effects.
    let uid = unsafe { libc::geteuid() };
    let mut prefix = PathBuf::new();
    for component in path.components() {
        prefix.push(component);
        let metadata = match fs::symlink_metadata(&prefix) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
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
                "state directory is not user-owned",
            ));
        }
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Reads and validates a bounded JSON state document without following symlinks
/// or blocking on FIFOs.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    validate_file(&file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err(io::Error::other("state document exceeds 64 KiB"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

/// Atomically writes a bounded owner-only (`0o600`) JSON state document.
#[cfg(feature = "host")]
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_JSON_BYTES {
        return Err(io::Error::other("state document exceeds 64 KiB"));
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_extension(format!("{}-{stamp}.tmp", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        if let Some(parent) = path.parent() {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(temp);
    result
}

/// Returns true when a socket connect error means no live listener owns the path.
pub fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Ensures `path` is safe to bind as a private Unix socket: refuses non-sockets,
/// symlinks, foreign-UID entries, and live sockets; removes stale sockets only.
#[cfg(feature = "host")]
pub fn prepare_private_socket_path(path: &Path) -> io::Result<()> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        // SAFETY: geteuid has no arguments or side effects.
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe socket endpoint",
            ));
        }
        match UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "socket endpoint is live",
                ));
            }
            Err(error) if is_absent(&error) => fs::remove_file(path)?,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

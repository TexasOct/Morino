//! Portable and Unix atomic-write backends guarded by directory identity checks.

use std::io;
#[cfg(not(unix))]
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
};

#[cfg(not(unix))]
use super::snapshot::same_directory;
use octarium_domain::files::FileOperationError;

#[cfg(not(unix))]
pub(super) struct PortableGuard {
    path: PathBuf,
    parent_metadata: fs::Metadata,
    entry_metadata: Option<fs::Metadata>,
    armed: bool,
}

#[cfg(not(unix))]
impl Drop for PortableGuard {
    fn drop(&mut self) {
        if self.armed
            && self
                .path
                .parent()
                .and_then(|parent| fs::metadata(parent).ok())
                .is_some_and(|current| same_directory(&self.parent_metadata, &current))
            && self.entry_metadata.as_ref().is_none_or(|original| {
                fs::symlink_metadata(&self.path)
                    .ok()
                    .is_some_and(|entry| !entry.file_type().is_symlink())
                    && fs::metadata(&self.path)
                        .ok()
                        .is_some_and(|current| same_directory(original, &current))
            })
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(not(unix))]
impl PortableGuard {
    fn validate_entry(&self) -> Result<(), FileOperationError> {
        let original = self
            .entry_metadata
            .as_ref()
            .ok_or(FileOperationError::ChangedDuringOperation)?;
        let entry = fs::symlink_metadata(&self.path)
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if entry.file_type().is_symlink() {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        let current =
            fs::metadata(&self.path).map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if same_directory(original, &current) {
            Ok(())
        } else {
            Err(FileOperationError::ChangedDuringOperation)
        }
    }
}

#[cfg(any(test, not(unix)))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PortableDirectorySyncPolicy {
    Skip,
    Unsupported,
}

#[cfg(any(test, not(unix)))]
pub(super) const fn portable_directory_sync_policy(
    is_windows: bool,
) -> PortableDirectorySyncPolicy {
    if is_windows {
        PortableDirectorySyncPolicy::Skip
    } else {
        PortableDirectorySyncPolicy::Unsupported
    }
}

#[cfg(any(test, not(unix)))]
pub(super) fn run_portable_write<T>(
    policy: PortableDirectorySyncPolicy,
    operation: impl FnOnce() -> Result<T, FileOperationError>,
) -> Result<T, FileOperationError> {
    match policy {
        PortableDirectorySyncPolicy::Skip => operation(),
        PortableDirectorySyncPolicy::Unsupported => Err(unsupported_portable_write_error()),
    }
}

#[cfg(any(test, not(unix)))]
pub(super) fn unsupported_portable_write_error() -> FileOperationError {
    FileOperationError::WriteFailed(
        "containing-directory sync is unsupported on this platform".into(),
    )
}

#[cfg(windows)]
pub(super) fn sync_portable_directory(_parent: &Path) -> Result<(), FileOperationError> {
    // Rust's directory File::sync_all contract is not portable to Windows.
    // The staged or recreated file has already been synced by the caller.
    debug_assert_eq!(
        portable_directory_sync_policy(true),
        PortableDirectorySyncPolicy::Skip
    );
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn sync_portable_directory(_parent: &Path) -> Result<(), FileOperationError> {
    debug_assert_eq!(
        portable_directory_sync_policy(false),
        PortableDirectorySyncPolicy::Unsupported
    );
    Err(unsupported_portable_write_error())
}

#[cfg(not(unix))]
pub(super) fn portable_temporary(
    path: &Path,
) -> Result<(fs::File, PortableGuard), FileOperationError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    for _ in 0..32 {
        let name = format!(
            ".octarium-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let temp = path.with_file_name(name);
        let parent_metadata = fs::metadata(path.parent().ok_or(FileOperationError::Denied)?)
            .map_err(map_file_write_open_error)?;
        let guard = PortableGuard {
            path: temp.clone(),
            parent_metadata,
            entry_metadata: None,
            armed: false,
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
        {
            Ok(file) => {
                let mut guard = PortableGuard {
                    armed: true,
                    ..guard
                };
                guard.entry_metadata = Some(file.metadata().map_err(map_file_write_error)?);
                return Ok((file, guard));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(map_file_write_open_error(error)),
        }
    }
    Err(FileOperationError::WriteFailed(
        "temporary name exhausted".into(),
    ))
}

#[cfg(unix)]
pub(super) mod unix_file {
    use std::{
        ffi::{CString, OsStr, OsString},
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::{OsStrExt, OsStringExt},
        },
        path::Path,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(1);

    pub fn name(value: &OsStr) -> io::Result<CString> {
        CString::new(value.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in file name"))
    }

    pub fn open_root(path: &Path) -> io::Result<File> {
        use std::os::unix::ffi::OsStrExt;
        let path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    pub fn open_at(parent: &File, value: &OsStr, flags: libc::c_int) -> io::Result<File> {
        open_named(parent, &name(value)?, flags)
    }

    pub fn open_named(parent: &File, value: &CString, flags: libc::c_int) -> io::Result<File> {
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                value.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }

    pub fn directory_names(parent: &File) -> io::Result<Vec<OsString>> {
        let descriptor = open_named(
            parent,
            &name(OsStr::new("."))?,
            libc::O_RDONLY | libc::O_DIRECTORY,
        )?;
        use std::os::fd::IntoRawFd;
        let fd = descriptor.into_raw_fd();
        let dir = unsafe { libc::fdopendir(fd) };
        if dir.is_null() {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        struct Directory(*mut libc::DIR);
        impl Drop for Directory {
            fn drop(&mut self) {
                unsafe { libc::closedir(self.0) };
            }
        }
        let dir = Directory(dir);
        let mut names = Vec::new();
        loop {
            errno::set_errno(errno::Errno(0));
            let entry = unsafe { libc::readdir(dir.0) };
            if entry.is_null() {
                match readdir_null_result(errno::errno().0) {
                    Ok(()) => break,
                    Err(error) => return Err(error),
                }
            }
            let bytes = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if bytes != b"." && bytes != b".." {
                names.push(OsString::from_vec(bytes.to_vec()));
            }
        }
        Ok(names)
    }

    pub(in crate::files::service) fn readdir_null_result(error_code: i32) -> io::Result<()> {
        if error_code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(error_code))
        }
    }

    pub fn entry_stat(parent: &File, value: &OsStr) -> io::Result<libc::stat> {
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        let result = unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name(value)?.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { metadata.assume_init() })
        }
    }

    pub fn rename(parent: &File, old: &CString, new: &CString) -> io::Result<()> {
        let result = unsafe {
            libc::renameat(
                parent.as_raw_fd(),
                old.as_ptr(),
                parent.as_raw_fd(),
                new.as_ptr(),
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub struct CreatedGuard {
        parent: File,
        name: CString,
        identity: Option<(u64, u64)>,
        armed: bool,
    }

    impl CreatedGuard {
        pub fn prepare(parent: &File, name: CString) -> io::Result<Self> {
            Self::prepare_with(parent, name, || Ok(()))
        }

        pub fn prepare_with(
            parent: &File,
            name: CString,
            setup: impl FnOnce() -> io::Result<()>,
        ) -> io::Result<Self> {
            let parent = parent.try_clone()?;
            setup()?;
            Ok(Self {
                parent,
                name,
                identity: None,
                armed: false,
            })
        }
        pub fn arm(&mut self) {
            self.armed = true;
        }
        pub fn record_identity(&mut self, file: &File) -> io::Result<()> {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = file.metadata()?;
            self.identity = Some((metadata.dev(), metadata.ino()));
            Ok(())
        }
        pub fn name(&self) -> &CString {
            &self.name
        }
        pub fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for CreatedGuard {
        fn drop(&mut self) {
            if !self.armed {
                return;
            }
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            let result = unsafe {
                libc::fstatat(
                    self.parent.as_raw_fd(),
                    self.name.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if result == 0 {
                let stat = unsafe { stat.assume_init() };
                if self
                    .identity
                    .is_none_or(|identity| (stat.st_dev as u64, stat.st_ino) == identity)
                {
                    unsafe {
                        libc::unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0);
                    }
                }
            }
        }
    }

    pub fn temporary(parent: &File) -> io::Result<(File, CreatedGuard)> {
        temporary_with_setup(parent, || Ok(()))
    }

    pub fn temporary_with_setup(
        parent: &File,
        setup: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<(File, CreatedGuard)> {
        let mut setup = Some(setup);
        for _ in 0..32 {
            let name = CString::new(format!(
                ".octarium-{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))
            .expect("ASCII temporary name");
            let mut guard = CreatedGuard::prepare_with(parent, name, || {
                if let Some(setup) = setup.take() {
                    setup()?;
                }
                Ok(())
            })?;
            match open_named(
                parent,
                guard.name(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            ) {
                Ok(file) => {
                    guard.arm();
                    guard.record_identity(&file)?;
                    return Ok((file, guard));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "temporary name exhausted",
        ))
    }
}

pub(super) fn map_file_write_open_error(error: io::Error) -> FileOperationError {
    match error.kind() {
        io::ErrorKind::NotFound => FileOperationError::Missing,
        io::ErrorKind::PermissionDenied => FileOperationError::Denied,
        _ => FileOperationError::WriteFailed(error.to_string()),
    }
}

pub(super) fn map_file_write_error(error: io::Error) -> FileOperationError {
    FileOperationError::WriteFailed(error.to_string())
}

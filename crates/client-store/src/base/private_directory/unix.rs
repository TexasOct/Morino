//! Unix handle-relative journal IO. This protects the private journal namespace;
//! these handles are NOT grants for entries in the user's workspace.
use std::{
    ffi::CString,
    fs::{self, File},
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

use super::{BackendError, ErrorCode, storage};

#[derive(Debug)]
pub struct Directory(File);
impl Directory {
    pub fn open(path: &Path) -> Result<Self, BackendError> {
        super::super::draft_io::private_directory(path)
            .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| storage(ErrorCode::ReadFailed, error))?;
        if !metadata.is_dir() || !private(&metadata) {
            return Err(storage(
                ErrorCode::Denied,
                "journal root is not a private owned directory",
            ));
        }
        Ok(Self(file))
    }

    pub fn verify_path(&self, path: &Path) -> Result<(), BackendError> {
        let current = fs::symlink_metadata(path)
            .map_err(|error| storage(ErrorCode::ChangedDuringOperation, error))?;
        let pinned = self
            .0
            .metadata()
            .map_err(|error| storage(ErrorCode::ReadFailed, error))?;
        if !current.is_dir()
            || !private(&current)
            || current.dev() != pinned.dev()
            || current.ino() != pinned.ino()
        {
            return Err(storage(
                ErrorCode::ChangedDuringOperation,
                "private journal root was replaced",
            ));
        }
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn handle(&self) -> &File {
        &self.0
    }

    fn open_entry(&self, name: &CString, flags: libc::c_int) -> io::Result<File> {
        // SAFETY: directory owns a live descriptor and name is NUL-terminated;
        // mode is supplied for O_CREAT. A successful descriptor is adopted once.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn lock(&self, stem: &str, create: bool) -> Result<Option<File>, BackendError> {
        let name = CString::new(format!("{stem}.lock")).expect("hashed lock name");
        let file = match self
            .open_entry(&name, libc::O_RDWR | if create { libc::O_CREAT } else { 0 })
        {
            Ok(file) => file,
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage(ErrorCode::WriteFailed, error)),
        };
        verify_file(&file).map_err(|error| storage(ErrorCode::Denied, error))?;
        // SAFETY: the lease retains this descriptor through effects and receipt
        // publication. No code unlinks/replaces this stable lock inode.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = io::Error::last_os_error();
            return Err(storage(
                if error.kind() == io::ErrorKind::WouldBlock {
                    ErrorCode::Busy
                } else {
                    ErrorCode::WriteFailed
                },
                error,
            ));
        }
        file.sync_all()
            .and_then(|()| self.0.sync_all())
            .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        Ok(Some(file))
    }

    pub fn read(&self, stem: &str) -> Result<Option<File>, BackendError> {
        let name = CString::new(format!("{stem}.json")).expect("hashed document name");
        let file = match self.open_entry(&name, libc::O_RDONLY) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage(ErrorCode::ReadFailed, error)),
        };
        verify_file(&file).map_err(|error| storage(ErrorCode::Denied, error))?;
        Ok(Some(file))
    }

    pub fn sync(&self, file: &File) -> Result<(), BackendError> {
        file.sync_all()
            .and_then(|()| self.0.sync_all())
            .map_err(|error| storage(ErrorCode::WriteFailed, error))
    }

    /// Caller retains this stem's stable exclusive lock across the entire write.
    /// One fixed temporary bounds crash residue; it is never a receipt and can
    /// only be reclaimed after no previous writer can still own the lock.
    pub fn write(&self, stem: &str, bytes: &[u8]) -> Result<(), BackendError> {
        let destination = CString::new(format!("{stem}.json")).expect("hashed document name");
        let temporary = CString::new(format!(".{stem}.tmp")).expect("hashed temporary name");
        match self.open_entry(&temporary, libc::O_RDONLY) {
            Ok(stale) => {
                // Never follow links, truncate another inode or remove unsafe
                // entries. The private namespace and stable lock exclude another
                // valid writer while this exact reserved name is reclaimed.
                verify_file(&stale).map_err(|error| storage(ErrorCode::Denied, error))?;
                // SAFETY: removes only the verified reserved temporary name in
                // our pinned directory, never the document or stable lock.
                if unsafe { libc::unlinkat(self.0.as_raw_fd(), temporary.as_ptr(), 0) } != 0 {
                    return Err(storage(ErrorCode::WriteFailed, io::Error::last_os_error()));
                }
                self.0
                    .sync_all()
                    .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(storage(ErrorCode::Denied, error)),
        }
        let mut file = self
            .open_entry(&temporary, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
            .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        let result = (|| {
            file.write_all(bytes)?;
            file.flush()?;
            file.sync_all()?;
            // SAFETY: both names and the directory descriptor remain live. The
            // exclusive operation lock serializes replacement of this document.
            if unsafe {
                libc::renameat(
                    self.0.as_raw_fd(),
                    temporary.as_ptr(),
                    self.0.as_raw_fd(),
                    destination.as_ptr(),
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            self.0.sync_all()
        })();
        if result.is_err() {
            // SAFETY: removes only our exclusive temporary, never the stable
            // lock or the destination. A post-rename failure may be committed.
            unsafe { libc::unlinkat(self.0.as_raw_fd(), temporary.as_ptr(), 0) };
        }
        result.map_err(|error| storage(ErrorCode::WriteFailed, error))
    }
}

fn private(metadata: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no arguments or memory/lifetime requirements.
    metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0
}
fn verify_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 || !private(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "journal entry must be a private owned regular file with one link",
        ));
    }
    Ok(())
}

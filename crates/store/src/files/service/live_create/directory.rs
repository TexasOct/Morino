//! Publish the exact staged directory with an exclusive, handle-relative rename.
use std::{
    ffi::{CStr, CString, OsStr},
    fs::File,
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
};

use super::unix_file;

pub(super) struct StagedDirectory {
    root: File,
    name: CString,
    pub(super) directory: File,
    published: bool,
}

impl StagedDirectory {
    pub(super) fn new(root: File, name: &str, parent: &File) -> io::Result<Self> {
        if root.metadata()?.dev() != parent.metadata()?.dev() {
            return Err(io::Error::from_raw_os_error(libc::EXDEV));
        }
        let name = unix_file::name(OsStr::new(name))?;
        // SAFETY: the private journal FD and NUL-terminated single leaf are live.
        if unsafe { libc::mkdirat(root.as_raw_fd(), name.as_ptr(), 0o777) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let directory =
            match unix_file::open_named(&root, &name, libc::O_RDONLY | libc::O_DIRECTORY) {
                Ok(directory) => directory,
                Err(error) => {
                    remove(&root, &name);
                    return Err(error);
                }
            };
        Ok(Self {
            root,
            name,
            directory,
            published: false,
        })
    }

    pub(super) fn publish(&mut self, parent: &File, name: &CStr) -> io::Result<()> {
        // SAFETY: both pinned directory handles and names outlive the syscall.
        let result = unsafe {
            #[cfg(target_os = "macos")]
            {
                libc::renameatx_np(
                    self.root.as_raw_fd(),
                    self.name.as_ptr(),
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::RENAME_EXCL,
                )
            }
            #[cfg(target_os = "linux")]
            {
                libc::renameat2(
                    self.root.as_raw_fd(),
                    self.name.as_ptr(),
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            }
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        self.published = true;
        Ok(())
    }

    pub(super) fn sync_source(&self) -> io::Result<()> {
        self.root.sync_all()
    }
}

impl Drop for StagedDirectory {
    fn drop(&mut self) {
        if !self.published {
            remove(&self.root, &self.name);
        }
    }
}

fn remove(root: &File, name: &CStr) {
    // SAFETY: cleanup only addresses the owned stage inside the private journal.
    unsafe { libc::unlinkat(root.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) };
}

//! Contained workspace entry rename and delete over verified directory handles.
use std::{
    ffi::OsStr,
    fs, io,
    path::{Component, Path},
};

use octarium_domain::{files::valid_entry_name, workspace::WorkspaceFileId};

#[cfg(unix)]
use super::atomic_write::unix_file;
use super::{FileOperationError, WorkspaceError, WorkspaceService, map_io_error};

impl WorkspaceService {
    /// Renames an existing workspace-relative file, symlink, or directory within its verified parent directory.
    /// Never overwrites an existing entry or resolves symlinked parents outside the workspace root.
    pub fn rename_entry(
        &self,
        file: &WorkspaceFileId,
        new_name: &str,
    ) -> Result<WorkspaceFileId, FileOperationError> {
        if !valid_entry_name(new_name) {
            return Err(FileOperationError::Denied);
        }
        let (parent_rel, old_name) = validate_relative_entry(file)?;
        let parent_path = self
            .resolve_contained_directory(parent_rel)
            .map_err(FileOperationError::from)?;
        if old_name == OsStr::new(new_name) {
            let entry_rel = if parent_rel.as_os_str().is_empty() {
                Path::new(new_name).to_path_buf()
            } else {
                parent_rel.join(new_name)
            };
            return WorkspaceFileId::new(entry_rel).map_err(|_| FileOperationError::Denied);
        }

        #[cfg(unix)]
        {
            let (_path, parent) = self
                .verified_read_handle(parent_rel, true, || {})
                .map_err(FileOperationError::from)?;
            let _stat = unix_file::entry_stat(&parent, old_name).map_err(map_mutate_read_error)?;
            let old_c = unix_file::name(old_name).map_err(map_mutate_write_error)?;
            let new_c = unix_file::name(OsStr::new(new_name)).map_err(map_mutate_write_error)?;
            rename_noreplace_at(&parent, &old_c, &new_c).map_err(map_mutate_write_error)?;
            let _ = &parent_path;
        }
        #[cfg(not(unix))]
        {
            let old_path = parent_path.join(old_name);
            let new_path = parent_path.join(new_name);
            fs::symlink_metadata(&old_path).map_err(map_mutate_read_error)?;
            if fs::symlink_metadata(&new_path).is_ok() {
                return Err(FileOperationError::WriteFailed(
                    "Target already exists".into(),
                ));
            }
            fs::rename(&old_path, &new_path).map_err(map_mutate_write_error)?;
        }

        let canonical_parent = parent_path
            .strip_prefix(&self.root)
            .map_err(|_| FileOperationError::Denied)?;
        let next_relative = if canonical_parent.as_os_str().is_empty() {
            Path::new(new_name).to_path_buf()
        } else {
            canonical_parent.join(new_name)
        };
        WorkspaceFileId::new(next_relative).map_err(|_| FileOperationError::Denied)
    }

    /// Deletes a workspace-relative file, symlink entry, or directory recursively within its verified parent directory.
    pub fn delete_entry(&self, file: &WorkspaceFileId) -> Result<(), FileOperationError> {
        let (parent_rel, name) = validate_relative_entry(file)?;
        #[cfg(unix)]
        {
            let (_path, parent) = self
                .verified_read_handle(parent_rel, true, || {})
                .map_err(FileOperationError::from)?;
            let stat = unix_file::entry_stat(&parent, name).map_err(map_mutate_read_error)?;
            let is_dir = (stat.st_mode & libc::S_IFMT) == libc::S_IFDIR;
            let name_c = unix_file::name(name).map_err(map_mutate_write_error)?;
            if is_dir {
                remove_dir_recursive_at(&parent, &name_c).map_err(map_mutate_write_error)?;
            } else {
                unlink_at(&parent, &name_c, 0).map_err(map_mutate_write_error)?;
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let parent_path = self
                .resolve_contained_directory(parent_rel)
                .map_err(FileOperationError::from)?;
            let target = parent_path.join(name);
            let metadata = fs::symlink_metadata(&target).map_err(map_mutate_read_error)?;
            if metadata.file_type().is_dir() {
                fs::remove_dir_all(&target).map_err(map_mutate_write_error)
            } else {
                fs::remove_file(&target).map_err(map_mutate_write_error)
            }
        }
    }

    fn resolve_contained_directory(
        &self,
        relative: &Path,
    ) -> Result<std::path::PathBuf, WorkspaceError> {
        if relative.as_os_str().is_empty() {
            return Ok(self.root.clone());
        }
        let path = self.resolve_existing(relative)?;
        let metadata = fs::metadata(&path).map_err(map_io_error)?;
        if !metadata.is_dir() {
            return Err(WorkspaceError::Denied);
        }
        Ok(path)
    }
}

fn validate_relative_entry(file: &WorkspaceFileId) -> Result<(&Path, &OsStr), FileOperationError> {
    let path = file.as_path();
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(FileOperationError::Denied);
    }
    let name = path.file_name().ok_or(FileOperationError::Denied)?;
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    Ok((parent, name))
}

#[cfg(unix)]
fn rename_noreplace_at(
    parent: &fs::File,
    old: &std::ffi::CStr,
    new: &std::ffi::CStr,
) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renameatx_np(
                parent.as_raw_fd(),
                old.as_ptr(),
                parent.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_EXCL,
            )
        }
        #[cfg(target_os = "linux")]
        {
            libc::renameat2(
                parent.as_raw_fd(),
                old.as_ptr(),
                parent.as_raw_fd(),
                new.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            libc::renameat(
                parent.as_raw_fd(),
                old.as_ptr(),
                parent.as_raw_fd(),
                new.as_ptr(),
            )
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn unlink_at(parent: &fs::File, name: &std::ffi::CStr, flags: libc::c_int) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let result = unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn remove_dir_recursive_at(parent: &fs::File, name: &std::ffi::CString) -> io::Result<()> {
    let dir = unix_file::open_named(
        parent,
        name,
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
    )?;
    let children = unix_file::directory_names(&dir)?;
    for child in children {
        let stat = unix_file::entry_stat(&dir, &child)?;
        let child_c = unix_file::name(&child)?;
        if (stat.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            remove_dir_recursive_at(&dir, &child_c)?;
        } else {
            unlink_at(&dir, &child_c, 0)?;
        }
    }
    drop(dir);
    unlink_at(parent, name, libc::AT_REMOVEDIR)
}

fn map_mutate_read_error(error: io::Error) -> FileOperationError {
    match error.kind() {
        io::ErrorKind::NotFound => FileOperationError::Missing,
        io::ErrorKind::PermissionDenied => FileOperationError::Denied,
        _ => FileOperationError::ReadFailed(error.to_string()),
    }
}

fn map_mutate_write_error(error: io::Error) -> FileOperationError {
    match error.kind() {
        io::ErrorKind::NotFound => FileOperationError::Missing,
        io::ErrorKind::PermissionDenied => FileOperationError::Denied,
        io::ErrorKind::AlreadyExists => {
            FileOperationError::WriteFailed("Target already exists".into())
        }
        _ => FileOperationError::WriteFailed(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use octarium_domain::workspace::WorkspaceFileId;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn rename_and_delete_preserve_containment_and_no_overwrite() {
        let outside = tempdir().unwrap();
        let root = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "keep").unwrap();
        fs::write(root.path().join("alpha.txt"), "hello").unwrap();
        fs::write(root.path().join("taken.txt"), "existing").unwrap();
        fs::create_dir_all(root.path().join("dir/sub")).unwrap();
        fs::write(root.path().join("dir/sub/nested.txt"), "nested").unwrap();
        #[cfg(unix)]
        {
            symlink(
                outside.path().join("secret.txt"),
                root.path().join("link-file"),
            )
            .unwrap();
            symlink(outside.path(), root.path().join("link-dir")).unwrap();
        }

        let service = WorkspaceService::new(root.path()).unwrap();

        // Rename file cleanly within parent.
        let alpha = WorkspaceFileId::new("alpha.txt").unwrap();
        let beta = service.rename_entry(&alpha, "beta.txt").unwrap();
        assert_eq!(beta.as_path(), Path::new("beta.txt"));
        assert!(!root.path().join("alpha.txt").exists());
        assert_eq!(
            fs::read_to_string(root.path().join("beta.txt")).unwrap(),
            "hello"
        );

        // Refuse overwriting an existing target.
        assert!(matches!(
            service.rename_entry(&beta, "taken.txt"),
            Err(FileOperationError::WriteFailed(_))
        ));
        assert_eq!(
            fs::read_to_string(root.path().join("taken.txt")).unwrap(),
            "existing"
        );

        // Refuse invalid / escaping names and absolute paths.
        assert_eq!(
            service.rename_entry(&beta, "../escape"),
            Err(FileOperationError::Denied)
        );
        assert_eq!(
            service.rename_entry(&beta, "a/b"),
            Err(FileOperationError::Denied)
        );
        assert!(WorkspaceFileId::new("").is_err());
        let abs = WorkspaceFileId::from_absolute_path(root.path().join("beta.txt")).unwrap();
        assert_eq!(
            service.rename_entry(&abs, "x"),
            Err(FileOperationError::Denied)
        );
        assert_eq!(service.delete_entry(&abs), Err(FileOperationError::Denied));

        #[cfg(unix)]
        {
            // Deleting a symlink removes only the link, never the outside target.
            let link = WorkspaceFileId::new("link-file").unwrap();
            service.delete_entry(&link).unwrap();
            assert!(!root.path().join("link-file").exists());
            assert_eq!(
                fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
                "keep"
            );

            // Operating through a symlinked directory pointing outside workspace is refused.
            let outside_child = WorkspaceFileId::new("link-dir/secret.txt").unwrap();
            assert_eq!(
                service.delete_entry(&outside_child),
                Err(FileOperationError::Denied)
            );
            assert_eq!(
                service.rename_entry(&outside_child, "renamed.txt"),
                Err(FileOperationError::Denied)
            );
            assert!(outside.path().join("secret.txt").exists());
        }

        // Rename directory, then delete recursively.
        let dir = WorkspaceFileId::new("dir").unwrap();
        let dir2 = service.rename_entry(&dir, "dir2").unwrap();
        assert_eq!(dir2.as_path(), Path::new("dir2"));
        assert!(root.path().join("dir2/sub/nested.txt").exists());
        service.delete_entry(&dir2).unwrap();
        assert!(!root.path().join("dir2").exists());
        assert_eq!(
            service.delete_entry(&dir2),
            Err(FileOperationError::Missing)
        );
    }
}

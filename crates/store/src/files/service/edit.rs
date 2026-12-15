//! Editable text reads and atomic writes, including the platform backends.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::Result;
use octarium_domain::{
    files::{
        EditableText, FileFingerprint, FileOperationError, MAX_EDITABLE_BYTES, is_image_path,
        text::{validate_editable_bytes, validate_text_for_save},
    },
    workspace::{WorkspaceFileId, WorkspaceId},
};

#[cfg(unix)]
use super::atomic_write::unix_file;
#[cfg(not(unix))]
use super::atomic_write::{
    PortableGuard, portable_temporary, run_portable_write, sync_portable_directory,
};
#[cfg(not(unix))]
use super::snapshot::same_directory;
use super::{
    WorkspaceService,
    atomic_write::{map_file_write_error, map_file_write_open_error},
    read::map_file_read_error,
    snapshot::{fingerprint, missing_fingerprint, same_file, same_snapshot},
};

impl WorkspaceService {
    pub fn load_editable_text(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
    ) -> Result<EditableText, FileOperationError> {
        self.validate_workspace(workspace_id)?;
        if file_id.as_path().is_absolute() {
            let (service, relative) = self.external_file_service(file_id)?;
            let mut loaded = service.load_editable_text(workspace_id, &relative)?;
            loaded.file_id = file_id.clone();
            return Ok(loaded);
        }
        self.load_editable_text_with_pre_open(workspace_id, file_id, || {})
    }

    pub(super) fn load_editable_text_with_pre_open(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        before_open: impl FnOnce(),
    ) -> Result<EditableText, FileOperationError> {
        let file_id = self.resolve_file_operation(workspace_id, file_id)?;
        let (path, mut file) = self
            .verified_read_handle(file_id.as_path(), false, before_open)
            .map_err(FileOperationError::from)?;
        let metadata_before = file.metadata().map_err(map_file_read_error)?;
        if !metadata_before.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        if metadata_before.len() > MAX_EDITABLE_BYTES {
            return Err(FileOperationError::Oversized {
                size: metadata_before.len(),
                limit: MAX_EDITABLE_BYTES,
            });
        }

        let bytes = read_editable_bytes(&mut file).map_err(map_file_read_error)?;
        let metadata_after = file.metadata().map_err(map_file_read_error)?;
        self.revalidate_read_handle(file_id.as_path(), &path, &file)
            .map_err(FileOperationError::from)?;
        if bytes.len() as u64 > MAX_EDITABLE_BYTES || metadata_after.len() > MAX_EDITABLE_BYTES {
            return Err(FileOperationError::Oversized {
                size: metadata_after.len().max(bytes.len() as u64),
                limit: MAX_EDITABLE_BYTES,
            });
        }
        if !same_snapshot(&metadata_before, &metadata_after) {
            return Err(FileOperationError::conflict(
                fingerprint(&metadata_before, &bytes),
                fingerprint(&metadata_after, &bytes),
            ));
        }
        let fingerprint_after = fingerprint(&metadata_after, &bytes);
        let (text, logical_lines, line_ending) = validate_editable_bytes(&bytes)?;
        Ok(EditableText {
            file_id,
            text: text.to_owned(),
            fingerprint: fingerprint_after,
            line_ending,
            logical_lines,
        })
    }

    pub fn stat_file(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
    ) -> Result<FileFingerprint, FileOperationError> {
        self.validate_workspace(workspace_id)?;
        if file_id.as_path().is_absolute() {
            let (service, relative) = self.external_file_service(file_id)?;
            return service.stat_file(workspace_id, &relative);
        }
        if is_image_path(file_id.as_path()) {
            return self
                .load_image(workspace_id, file_id)
                .map(|image| image.fingerprint().clone());
        }
        self.stat_file_with_pre_open(workspace_id, file_id, || {})
    }

    pub(super) fn stat_file_with_pre_open(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        before_open: impl FnOnce(),
    ) -> Result<FileFingerprint, FileOperationError> {
        let file_id = self.resolve_file_operation(workspace_id, file_id)?;
        let (path, mut file) = self
            .verified_read_handle(file_id.as_path(), false, before_open)
            .map_err(FileOperationError::from)?;
        let metadata = file.metadata().map_err(map_file_read_error)?;
        if !metadata.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        if metadata.len() > MAX_EDITABLE_BYTES {
            return Err(FileOperationError::Oversized {
                size: metadata.len(),
                limit: MAX_EDITABLE_BYTES,
            });
        }
        let bytes = read_editable_bytes(&mut file).map_err(map_file_read_error)?;
        let after = file.metadata().map_err(map_file_read_error)?;
        self.revalidate_read_handle(file_id.as_path(), &path, &file)
            .map_err(FileOperationError::from)?;
        if bytes.len() as u64 > MAX_EDITABLE_BYTES || !same_snapshot(&metadata, &after) {
            return Err(FileOperationError::ReadFailed(
                "file changed during stat".into(),
            ));
        }
        Ok(fingerprint(&after, &bytes))
    }

    pub fn save_existing_file(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        expected: &FileFingerprint,
        text: &str,
    ) -> Result<FileFingerprint, FileOperationError> {
        self.validate_workspace(workspace_id)?;
        if file_id.as_path().is_absolute() {
            let (service, relative) = self.external_file_service(file_id)?;
            return service.save_existing_file(workspace_id, &relative, expected, text);
        }
        self.save_with_pre_replace(workspace_id, file_id, expected, text, || Ok(()))
    }

    pub(super) fn save_with_pre_replace(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        expected: &FileFingerprint,
        text: &str,
        before_replace: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        validate_text_for_save(text)?;
        let file_id = self.resolve_file_operation(workspace_id, file_id)?;
        let path = self
            .resolve_existing(file_id.as_path())
            .map_err(FileOperationError::from)?;
        #[cfg(unix)]
        return self.save_unix(&path, expected, text, before_replace);
        #[cfg(not(unix))]
        return run_portable_write(portable_directory_sync_policy(cfg!(windows)), || {
            self.save_portable(&path, expected, text, before_replace)
        });
    }

    pub fn recreate_missing_file_confirmed(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        text: &str,
    ) -> Result<FileFingerprint, FileOperationError> {
        self.validate_workspace(workspace_id)?;
        if file_id.as_path().is_absolute() {
            let (service, relative) = self.external_file_service(file_id)?;
            return service.recreate_missing_file_confirmed(workspace_id, &relative, text);
        }
        self.recreate_with_pre_write(workspace_id, file_id, text, || Ok(()))
    }

    pub(super) fn recreate_with_pre_write(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
        text: &str,
        before_write: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        validate_text_for_save(text)?;
        self.validate_workspace(workspace_id)?;
        let path = self
            .resolve_contained_or_missing(file_id.as_path())
            .map_err(FileOperationError::from)?;
        #[cfg(unix)]
        return self.recreate_unix(&path, text, before_write);
        #[cfg(not(unix))]
        return run_portable_write(portable_directory_sync_policy(cfg!(windows)), || {
            self.recreate_portable(&path, text, before_write)
        });
    }

    #[cfg(unix)]
    pub(super) fn parent_handle(
        &self,
        path: &Path,
    ) -> Result<(fs::File, std::ffi::CString, PathBuf), FileOperationError> {
        let parent_path = path.parent().ok_or(FileOperationError::Denied)?;
        let relative = parent_path
            .strip_prefix(&self.root)
            .map_err(|_| FileOperationError::Denied)?;
        let mut parent = self
            .root_handle
            .try_clone()
            .map_err(map_file_write_open_error)?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(FileOperationError::Denied);
            };
            parent = unix_file::open_at(&parent, name, libc::O_RDONLY | libc::O_DIRECTORY)
                .map_err(map_file_write_open_error)?;
        }
        let name = unix_file::name(path.file_name().ok_or(FileOperationError::Denied)?)
            .map_err(map_file_write_open_error)?;
        self.verify_parent(parent_path, &parent)?;
        Ok((parent, name, parent_path.to_owned()))
    }

    #[cfg(unix)]
    pub(super) fn verify_parent(
        &self,
        path: &Path,
        parent: &fs::File,
    ) -> Result<(), FileOperationError> {
        // The verified dirfd authorizes this directory object, not a permanent absolute path.
        // If another process moves it later, the handle's authority does not widen.
        let root_metadata = fs::symlink_metadata(&self.root).map_err(map_file_write_open_error)?;
        if !same_file(
            &root_metadata,
            &self
                .root_handle
                .metadata()
                .map_err(map_file_write_open_error)?,
        ) {
            return Err(FileOperationError::Denied);
        }
        let relative = path
            .strip_prefix(&self.root)
            .map_err(|_| FileOperationError::Denied)?;
        let mut current = self
            .root_handle
            .try_clone()
            .map_err(map_file_write_open_error)?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(FileOperationError::Denied);
            };
            current = unix_file::open_at(&current, name, libc::O_RDONLY | libc::O_DIRECTORY)
                .map_err(|_| FileOperationError::Denied)?;
        }
        if !same_file(
            &current.metadata().map_err(map_file_write_open_error)?,
            &parent.metadata().map_err(map_file_write_open_error)?,
        ) {
            return Err(FileOperationError::Denied);
        }
        Ok(())
    }

    #[cfg(unix)]
    fn checked_current(
        &self,
        parent: &fs::File,
        name: &std::ffi::CString,
        expected: &FileFingerprint,
    ) -> Result<(), FileOperationError> {
        let mut file = unix_file::open_named(parent, name, libc::O_RDONLY)
            .map_err(map_file_write_open_error)?;
        let metadata = file.metadata().map_err(map_file_read_error)?;
        if !metadata.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        if metadata.len() > MAX_EDITABLE_BYTES {
            return Err(FileOperationError::Oversized {
                size: metadata.len(),
                limit: MAX_EDITABLE_BYTES,
            });
        }
        let bytes = read_editable_bytes(&mut file).map_err(map_file_read_error)?;
        let after = file.metadata().map_err(map_file_read_error)?;
        let current = unix_file::open_named(parent, name, libc::O_RDONLY)
            .map_err(map_file_write_open_error)?;
        if bytes.len() as u64 > MAX_EDITABLE_BYTES || !same_snapshot(&metadata, &after) {
            return Err(FileOperationError::ReadFailed(
                "file changed while checking save".into(),
            ));
        }
        if !same_file(&after, &current.metadata().map_err(map_file_read_error)?) {
            return Err(FileOperationError::Denied);
        }
        let actual = fingerprint(&after, &bytes);
        if &actual != expected {
            return Err(FileOperationError::conflict(expected.clone(), actual));
        }
        Ok(())
    }

    #[cfg(unix)]
    fn save_unix(
        &self,
        path: &Path,
        expected: &FileFingerprint,
        text: &str,
        before_replace: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        let (parent, name, parent_path) = self.parent_handle(path)?;
        self.checked_current(&parent, &name, expected)?;
        let original = unix_file::open_named(&parent, &name, libc::O_RDONLY)
            .map_err(map_file_write_open_error)?;
        let permissions = original
            .metadata()
            .map_err(map_file_read_error)?
            .permissions();
        let (mut temporary, mut guard) =
            unix_file::temporary(&parent).map_err(map_file_write_open_error)?;
        temporary
            .set_permissions(permissions)
            .map_err(map_file_write_error)?;
        temporary
            .write_all(text.as_bytes())
            .map_err(map_file_write_error)?;
        temporary.flush().map_err(map_file_write_error)?;
        temporary.sync_all().map_err(map_file_write_error)?;
        let metadata = temporary.metadata().map_err(map_file_write_error)?;
        before_replace().map_err(map_file_write_error)?;
        self.verify_parent(&parent_path, &parent)?;
        self.checked_current(&parent, &name, expected)?;
        unix_file::rename(&parent, guard.name(), &name).map_err(map_file_write_error)?;
        guard.disarm();
        // A sync failure reports an error even though the replacement cannot be rolled back.
        parent.sync_all().map_err(map_file_write_error)?;
        Ok(fingerprint(&metadata, text.as_bytes()))
    }

    #[cfg(unix)]
    fn recreate_unix(
        &self,
        path: &Path,
        text: &str,
        before_write: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        let (parent, name, parent_path) = self.parent_handle(path)?;
        before_write().map_err(map_file_write_error)?;
        self.verify_parent(&parent_path, &parent)?;
        let mut guard =
            unix_file::CreatedGuard::prepare(&parent, name).map_err(map_file_write_error)?;
        let mut file = unix_file::open_named(
            &parent,
            guard.name(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                FileOperationError::conflict(missing_fingerprint(), missing_fingerprint())
            } else {
                map_file_write_open_error(error)
            }
        })?;
        guard.arm();
        guard.record_identity(&file).map_err(map_file_write_error)?;
        self.verify_parent(&parent_path, &parent)?;
        file.write_all(text.as_bytes())
            .map_err(map_file_write_error)?;
        file.flush().map_err(map_file_write_error)?;
        file.sync_all().map_err(map_file_write_error)?;
        let metadata = file.metadata().map_err(map_file_write_error)?;
        parent.sync_all().map_err(map_file_write_error)?;
        guard.disarm();
        Ok(fingerprint(&metadata, text.as_bytes()))
    }

    // Non-Unix paths are checked again after the callback and just before mutation.
    // Mutation after the final check is outside this fallback's threat boundary.
    #[cfg(not(unix))]
    fn save_portable(
        &self,
        path: &Path,
        expected: &FileFingerprint,
        text: &str,
        before_replace: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        let mut original = fs::File::open(path).map_err(map_file_read_error)?;
        let metadata = original.metadata().map_err(map_file_read_error)?;
        if !metadata.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        let current = read_editable_bytes(&mut original).map_err(map_file_read_error)?;
        if current.len() as u64 > MAX_EDITABLE_BYTES {
            return Err(FileOperationError::Oversized {
                size: current.len() as u64,
                limit: MAX_EDITABLE_BYTES,
            });
        }
        let actual = fingerprint(&metadata, &current);
        if &actual != expected {
            return Err(FileOperationError::conflict(expected.clone(), actual));
        }
        let (mut temporary, mut guard) = portable_temporary(path)?;
        temporary
            .set_permissions(metadata.permissions())
            .map_err(map_file_write_error)?;
        temporary
            .write_all(text.as_bytes())
            .map_err(map_file_write_error)?;
        temporary.flush().map_err(map_file_write_error)?;
        temporary.sync_all().map_err(map_file_write_error)?;
        let after = temporary.metadata().map_err(map_file_write_error)?;
        let parent = path.parent().ok_or(FileOperationError::Denied)?;
        let parent_metadata = fs::metadata(parent).map_err(map_file_write_open_error)?;
        before_replace().map_err(map_file_write_error)?;
        self.portable_validate_parent(path, &parent_metadata)?;
        self.portable_validate_destination(path, &metadata)?;
        let mut latest =
            fs::File::open(path).map_err(|_| FileOperationError::ChangedDuringOperation)?;
        let latest_metadata = latest
            .metadata()
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        let bytes = read_editable_bytes(&mut latest)
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        self.portable_validate_parent(path, &parent_metadata)?;
        self.portable_validate_destination(path, &metadata)?;
        if !same_file(
            &latest_metadata,
            &latest
                .metadata()
                .map_err(|_| FileOperationError::ChangedDuringOperation)?,
        ) || bytes.len() as u64 > MAX_EDITABLE_BYTES
        {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        let actual = fingerprint(&latest_metadata, &bytes);
        if &actual != expected {
            return Err(FileOperationError::conflict(expected.clone(), actual));
        }
        self.portable_validate_parent(path, &parent_metadata)?;
        self.portable_validate_destination(path, &metadata)?;
        guard.validate_entry()?;
        fs::rename(&guard.path, path).map_err(map_file_write_error)?;
        guard.armed = false;
        sync_portable_directory(parent)?;
        Ok(fingerprint(&after, text.as_bytes()))
    }

    #[cfg(not(unix))]
    fn recreate_portable(
        &self,
        path: &Path,
        text: &str,
        before_write: impl FnOnce() -> io::Result<()>,
    ) -> Result<FileFingerprint, FileOperationError> {
        let parent = path.parent().ok_or(FileOperationError::Denied)?;
        let parent_metadata = fs::metadata(parent).map_err(map_file_write_open_error)?;
        let guard = PortableGuard {
            path: path.to_owned(),
            parent_metadata: parent_metadata.clone(),
            entry_metadata: None,
            armed: false,
        };
        before_write().map_err(map_file_write_error)?;
        self.portable_validate_parent(path, &parent_metadata)?;
        self.portable_validate_missing(path)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(map_file_write_open_error)?;
        let mut guard = guard;
        guard.armed = true;
        guard.entry_metadata = Some(file.metadata().map_err(map_file_write_error)?);
        file.write_all(text.as_bytes())
            .map_err(map_file_write_error)?;
        file.flush().map_err(map_file_write_error)?;
        file.sync_all().map_err(map_file_write_error)?;
        let metadata = file.metadata().map_err(map_file_write_error)?;
        sync_portable_directory(parent)?;
        guard.armed = false;
        Ok(fingerprint(&metadata, text.as_bytes()))
    }

    #[cfg(not(unix))]
    fn portable_validate_parent(
        &self,
        path: &Path,
        original: &fs::Metadata,
    ) -> Result<(), FileOperationError> {
        let root = self
            .root
            .canonicalize()
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if root != self.root
            || !same_directory(
                &self.root_metadata,
                &fs::metadata(&root).map_err(|_| FileOperationError::ChangedDuringOperation)?,
            )
        {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        let parent = path.parent().ok_or(FileOperationError::Denied)?;
        let canonical = parent
            .canonicalize()
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if !canonical.starts_with(&root) {
            return Err(FileOperationError::Denied);
        }
        if canonical != parent
            || !same_directory(
                original,
                &fs::metadata(parent).map_err(|_| FileOperationError::ChangedDuringOperation)?,
            )
        {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn portable_validate_destination(
        &self,
        path: &Path,
        original: &fs::Metadata,
    ) -> Result<(), FileOperationError> {
        let canonical = path
            .canonicalize()
            .map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if !canonical.starts_with(&self.root) {
            return Err(FileOperationError::Denied);
        }
        let entry =
            fs::symlink_metadata(path).map_err(|_| FileOperationError::ChangedDuringOperation)?;
        if entry.file_type().is_symlink() {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        if canonical != path
            || !same_directory(
                original,
                &fs::metadata(path).map_err(|_| FileOperationError::ChangedDuringOperation)?,
            )
        {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn portable_validate_missing(&self, path: &Path) -> Result<(), FileOperationError> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(FileOperationError::ChangedDuringOperation),
        }
    }
}

pub(super) fn read_editable_bytes(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(64 * 1024);
    reader
        .by_ref()
        .take(MAX_EDITABLE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

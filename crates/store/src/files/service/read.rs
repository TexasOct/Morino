//! Directory listing and preview reads through verified workspace handles.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::Result;
use octarium_domain::files::{FileFingerprint, FileOperationError, MAX_PREVIEW_BYTES};

#[cfg(unix)]
use super::atomic_write::unix_file;
#[cfg(not(unix))]
use super::snapshot::same_directory;
use super::{
    PreviewState, WorkspaceError, WorkspaceNode, WorkspaceService, map_io_error,
    snapshot::{fingerprint, same_file, same_snapshot},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PreviewRead {
    Complete(Vec<u8>),
    Oversized,
}

impl WorkspaceService {
    pub fn list_dir(
        &self,
        relative: impl AsRef<Path>,
    ) -> Result<Vec<WorkspaceNode>, WorkspaceError> {
        self.list_dir_with(relative.as_ref(), || {})
    }

    pub(super) fn list_dir_with(
        &self,
        relative: &Path,
        before_open: impl FnOnce(),
    ) -> Result<Vec<WorkspaceNode>, WorkspaceError> {
        #[cfg(unix)]
        let (directory, handle) = self.verified_read_handle(relative, true, before_open)?;
        #[cfg(not(unix))]
        let (directory, original) = {
            let path = self.resolve_existing(relative)?;
            let original = fs::metadata(&path).map_err(map_io_error)?;
            before_open();
            self.portable_validate_read_path(relative, &path, &original)?;
            if !original.is_dir() {
                return Err(WorkspaceError::Unreadable(
                    "workspace path is not a directory".into(),
                ));
            }
            (path, original)
        };
        #[cfg(unix)]
        let entries = unix_file::directory_names(&handle).map_err(map_io_error)?;
        #[cfg(not(unix))]
        let entries = fs::read_dir(&directory)
            .map_err(map_io_error)?
            .map(|entry| entry.map(|entry| entry.file_name()).map_err(map_io_error))
            .collect::<Result<Vec<_>, _>>()?;
        let mut nodes = Vec::new();
        for entry in entries {
            #[cfg(unix)]
            let (is_symlink, metadata) = {
                let stat = unix_file::entry_stat(&handle, &entry).map_err(map_io_error)?;
                let is_symlink = (stat.st_mode & libc::S_IFMT) == libc::S_IFLNK;
                let metadata = if is_symlink {
                    self.verified_read_handle(&relative.join(&entry), false, || {})
                        .or_else(|_| self.verified_read_handle(&relative.join(&entry), true, || {}))
                        .ok()
                        .and_then(|(_, file)| file.metadata().ok())
                } else {
                    unix_file::open_at(&handle, &entry, libc::O_RDONLY | libc::O_NONBLOCK)
                        .ok()
                        .and_then(|file| file.metadata().ok())
                };
                (is_symlink, metadata)
            };
            #[cfg(not(unix))]
            let (is_symlink, metadata) = {
                let entry_path = directory.join(&entry);
                let is_symlink = fs::symlink_metadata(&entry_path)
                    .map_err(map_io_error)?
                    .file_type()
                    .is_symlink();
                let relative_entry = relative.join(&entry);
                let metadata = self
                    .resolve_existing(&relative_entry)
                    .ok()
                    .and_then(|path| {
                        let metadata = fs::metadata(&path).ok()?;
                        self.portable_validate_read_path(&relative_entry, &path, &metadata)
                            .ok()?;
                        Some(metadata)
                    });
                (is_symlink, metadata)
            };
            nodes.push(WorkspaceNode {
                name: entry.to_string_lossy().into_owned(),
                relative_path: relative.join(&entry),
                is_directory: metadata.as_ref().is_some_and(fs::Metadata::is_dir),
                is_symlink,
                size: metadata
                    .as_ref()
                    .filter(|value| value.is_file())
                    .map(fs::Metadata::len),
                modified: metadata
                    .and_then(|value| value.modified().ok())
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs()),
            });
        }
        nodes.sort_by(|left, right| {
            right
                .is_directory
                .cmp(&left.is_directory)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then_with(|| left.name.cmp(&right.name))
        });
        #[cfg(unix)]
        self.revalidate_read_handle(relative, &directory, &handle)?;
        #[cfg(not(unix))]
        self.portable_validate_read_path(relative, &directory, &original)?;
        Ok(nodes)
    }

    /// Captures opaque history bytes through the verified root/handle policy.
    /// Decoding must consume these bytes, never reopen the returned path.
    pub fn capture_history_preview(
        &self,
        relative: &Path,
        limit: u64,
    ) -> Result<(PathBuf, Vec<u8>, FileFingerprint), FileOperationError> {
        let (path, mut file) = self
            .verified_read_handle(relative, false, || {})
            .map_err(FileOperationError::from)?;
        let before = file.metadata().map_err(map_file_read_error)?;
        if !before.is_file() {
            return Err(FileOperationError::NotRegularFile);
        }
        if before.len() > limit {
            return Err(FileOperationError::Oversized {
                size: before.len(),
                limit,
            });
        }
        let sentinel = limit.checked_add(1).ok_or_else(|| {
            FileOperationError::ReadFailed("history preview budget is exhausted".into())
        })?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(sentinel)
            .read_to_end(&mut bytes)
            .map_err(map_file_read_error)?;
        let after = file.metadata().map_err(map_file_read_error)?;
        self.revalidate_read_handle(relative, &path, &file)
            .map_err(FileOperationError::from)?;
        if !same_snapshot(&before, &after) || !same_file(&before, &after) {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        if bytes.len() as u64 > limit || after.len() > limit {
            return Err(FileOperationError::Oversized {
                size: after.len().max(bytes.len() as u64),
                limit,
            });
        }
        let identity = fingerprint(&after, &bytes);
        Ok((path, bytes, identity))
    }

    pub fn preview(&self, relative: impl AsRef<Path>) -> PreviewState {
        self.preview_with(relative.as_ref(), || {})
    }

    pub(super) fn preview_with(&self, relative: &Path, before_open: impl FnOnce()) -> PreviewState {
        let relative = relative.to_path_buf();
        let (path, mut file) = match self.verified_read_handle(&relative, false, before_open) {
            Ok(opened) => opened,
            Err(WorkspaceError::Denied) => {
                return PreviewState::Denied {
                    relative_path: relative,
                };
            }
            Err(WorkspaceError::Missing) => {
                return PreviewState::Missing {
                    relative_path: relative,
                };
            }
            Err(WorkspaceError::Unreadable(reason)) => {
                return PreviewState::Unreadable {
                    relative_path: relative,
                    reason,
                };
            }
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(error) => return preview_error(relative, error),
        };
        if !metadata.is_file() {
            return PreviewState::Unreadable {
                relative_path: relative,
                reason: "the selected path is not a regular file".into(),
            };
        }
        let size = metadata.len();
        if size > MAX_PREVIEW_BYTES {
            return PreviewState::Oversized {
                relative_path: relative,
                size,
                limit: MAX_PREVIEW_BYTES,
            };
        }
        let read = match read_preview_bytes(&mut file) {
            Ok(read) => read,
            Err(error) => return preview_error(relative, error),
        };
        if let Err(error) = self.revalidate_read_handle(&relative, &path, &file) {
            return preview_workspace_error(relative, error);
        }
        let metadata = file.metadata().unwrap_or(metadata);
        let size = metadata.len();
        let bytes = match read {
            PreviewRead::Complete(bytes) if size <= MAX_PREVIEW_BYTES => bytes,
            PreviewRead::Complete(_) | PreviewRead::Oversized => {
                return PreviewState::Oversized {
                    relative_path: relative,
                    size: size.max(MAX_PREVIEW_BYTES + 1),
                    limit: MAX_PREVIEW_BYTES,
                };
            }
        };
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => {
                return PreviewState::Binary {
                    relative_path: relative,
                    size,
                };
            }
        };
        PreviewState::Text {
            relative_path: relative,
            content,
            size,
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs()),
        }
    }

    pub(super) fn verified_read_handle(
        &self,
        relative: &Path,
        directory: bool,
        before_open: impl FnOnce(),
    ) -> Result<(PathBuf, fs::File), WorkspaceError> {
        let path = self.resolve_existing(relative)?;
        before_open();
        #[cfg(unix)]
        let file = if path == self.root {
            self.root_handle.try_clone().map_err(map_io_error)?
        } else {
            let (parent, name, _) = self
                .parent_handle(&path)
                .map_err(|_| WorkspaceError::Denied)?;
            unix_file::open_named(
                &parent,
                &name,
                libc::O_RDONLY
                    | if directory {
                        libc::O_DIRECTORY
                    } else {
                        libc::O_NONBLOCK
                    },
            )
            .map_err(map_io_error)?
        };
        #[cfg(not(unix))]
        let file = fs::File::open(&path).map_err(map_io_error)?;
        if directory && !file.metadata().map_err(map_io_error)?.is_dir() {
            return Err(WorkspaceError::Unreadable(
                "workspace path is not a directory".into(),
            ));
        }
        self.revalidate_read_handle(relative, &path, &file)?;
        Ok((path, file))
    }

    pub(super) fn revalidate_read_handle(
        &self,
        relative: &Path,
        path: &Path,
        file: &fs::File,
    ) -> Result<(), WorkspaceError> {
        if self.resolve_existing(relative)? != path {
            return Err(WorkspaceError::Denied);
        }
        #[cfg(unix)]
        {
            if path == self.root {
                if !same_file(
                    &fs::symlink_metadata(&self.root).map_err(map_io_error)?,
                    &file.metadata().map_err(map_io_error)?,
                ) {
                    return Err(WorkspaceError::Denied);
                }
            } else {
                let parent_path = path.parent().ok_or(WorkspaceError::Denied)?;
                let (parent, name, _) = self
                    .parent_handle(path)
                    .map_err(|_| WorkspaceError::Denied)?;
                self.verify_parent(parent_path, &parent)
                    .map_err(|_| WorkspaceError::Denied)?;
                let current =
                    unix_file::open_named(&parent, &name, libc::O_RDONLY | libc::O_NONBLOCK)
                        .map_err(map_io_error)?;
                if !same_file(
                    &file.metadata().map_err(map_io_error)?,
                    &current.metadata().map_err(map_io_error)?,
                ) {
                    return Err(WorkspaceError::Denied);
                }
            }
        }
        #[cfg(not(unix))]
        {
            self.portable_validate_read_path(
                relative,
                path,
                &file.metadata().map_err(map_io_error)?,
            )?;
        }
        Ok(())
    }

    #[cfg(not(unix))]
    fn portable_validate_read_path(
        &self,
        relative: &Path,
        path: &Path,
        original: &fs::Metadata,
    ) -> Result<(), WorkspaceError> {
        let root = self.root.canonicalize().map_err(map_io_error)?;
        if root != self.root
            || self.resolve_existing(relative)? != path
            || !same_directory(
                &self.root_metadata,
                &fs::metadata(&root).map_err(map_io_error)?,
            )
        {
            return Err(WorkspaceError::Denied);
        }
        let parent = path.parent().ok_or(WorkspaceError::Denied)?;
        if path != self.root && parent.canonicalize().map_err(map_io_error)? != parent {
            return Err(WorkspaceError::Denied);
        }
        if !same_directory(original, &fs::metadata(path).map_err(map_io_error)?) {
            return Err(WorkspaceError::Denied);
        }
        Ok(())
    }
}

pub(super) fn map_file_read_error(error: io::Error) -> FileOperationError {
    match error.kind() {
        io::ErrorKind::NotFound => FileOperationError::Missing,
        io::ErrorKind::PermissionDenied => FileOperationError::Denied,
        _ => FileOperationError::ReadFailed(error.to_string()),
    }
}

pub(super) fn read_preview_bytes(mut reader: impl Read) -> io::Result<PreviewRead> {
    let mut bytes = Vec::with_capacity(64 * 1024);
    reader
        .by_ref()
        .take(MAX_PREVIEW_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
        Ok(PreviewRead::Oversized)
    } else {
        Ok(PreviewRead::Complete(bytes))
    }
}

fn preview_error(relative_path: PathBuf, error: std::io::Error) -> PreviewState {
    preview_workspace_error(relative_path, map_io_error(error))
}

fn preview_workspace_error(relative_path: PathBuf, error: WorkspaceError) -> PreviewState {
    match error {
        WorkspaceError::Denied => PreviewState::Denied { relative_path },
        WorkspaceError::Missing => PreviewState::Missing { relative_path },
        WorkspaceError::Unreadable(reason) => PreviewState::Unreadable {
            relative_path,
            reason,
        },
    }
}

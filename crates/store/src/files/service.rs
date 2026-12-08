#[cfg(unix)]
use std::sync::Arc;
use std::{
    fs::{self},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context as _, Result, anyhow};
#[cfg(unix)]
use atomic_write::unix_file;
use octarium_domain::workspace::{
    IdentityError, RestorePathError, RestoredPathStatus, WorkspaceFileId, WorkspaceId,
    WorkspaceRestoreResolver,
};
use sha2::{Digest, Sha256};

mod atomic_write;
mod edit;
mod image;
mod mutate;
mod read;
mod snapshot;
mod text;

pub use image::FileImageSnapshotExt;
pub(crate) use image::{FileImage, MAX_IMAGE_BYTES, is_image_path};
pub(crate) use mutate::valid_entry_name;
#[cfg(unix)]
use snapshot::same_file;
pub(crate) use text::encode_line_endings;
#[cfg(unix)]
mod live_create;
#[cfg(unix)]
pub use live_create::FileCreateGrant;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceError {
    Denied,
    Missing,
    Unreadable(String),
}

#[cfg(test)]
pub use octarium_domain::files::MAX_EDITABLE_LOGICAL_LINES;
pub(crate) use octarium_domain::files::{
    DEFAULT_HISTORY_PREVIEW_BYTES, EditableText, FileConflict, FileFingerprint, FileOperationError,
    LineEnding, MAX_EDITABLE_BYTES, MAX_PREVIEW_BYTES,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceNode {
    pub name: String,
    pub relative_path: PathBuf,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewState {
    NoSelection,
    Loading {
        relative_path: PathBuf,
    },
    Text {
        relative_path: PathBuf,
        content: String,
        size: u64,
        modified: Option<u64>,
    },
    Binary {
        relative_path: PathBuf,
        size: u64,
    },
    Oversized {
        relative_path: PathBuf,
        size: u64,
        limit: u64,
    },
    Missing {
        relative_path: PathBuf,
    },
    Denied {
        relative_path: PathBuf,
    },
    Unreadable {
        relative_path: PathBuf,
        reason: String,
    },
}

#[derive(Clone, Debug)]
pub struct WorkspaceService {
    pub(super) logger: Option<octarium_logging::Logger>,
    root: PathBuf,
    workspace_id: WorkspaceId,
    #[cfg(unix)]
    root_handle: Arc<fs::File>,
    #[cfg(not(unix))]
    root_metadata: fs::Metadata,
}

impl WorkspaceService {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        Self::for_workspace(root, WorkspaceId::new())
    }

    pub fn for_workspace(root: impl AsRef<Path>, workspace_id: WorkspaceId) -> Result<Self> {
        let root = root
            .as_ref()
            .canonicalize()
            .with_context(|| format!("workspace {} is unavailable", root.as_ref().display()))?;
        if !root.is_dir() {
            return Err(anyhow!("workspace root is not a directory"));
        }
        octarium_domain::workspace::ProjectId::from_persisted_path(&root)?;
        #[cfg(unix)]
        let root_handle = {
            let before = fs::metadata(&root)?;
            let handle = unix_file::open_root(&root)?;
            if !same_file(&before, &handle.metadata()?) {
                return Err(anyhow!("workspace root changed while opening"));
            }
            Arc::new(handle)
        };
        #[cfg(not(unix))]
        let root_metadata = fs::metadata(&root)?;
        Ok(Self {
            logger: None,
            root,
            workspace_id,
            #[cfg(unix)]
            root_handle,
            #[cfg(not(unix))]
            root_metadata,
        })
    }

    pub fn with_logger(mut self, logger: Option<octarium_logging::Logger>) -> Self {
        self.logger = logger;
        self
    }
    pub fn logger(&self) -> Option<&octarium_logging::Logger> {
        self.logger.as_ref()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn same_watch_root(&self, other: &Self) -> bool {
        if self.root != other.root {
            return false;
        }
        #[cfg(unix)]
        {
            self.root_handle
                .metadata()
                .ok()
                .zip(other.root_handle.metadata().ok())
                .is_some_and(|(left, right)| same_file(&left, &right))
        }
        #[cfg(not(unix))]
        {
            same_file(&self.root_metadata, &other.root_metadata)
        }
    }

    pub fn workspace_id(&self) -> Result<WorkspaceId, IdentityError> {
        Ok(self.workspace_id.clone())
    }

    pub fn file_id(&self, relative: impl AsRef<Path>) -> Result<WorkspaceFileId, WorkspaceError> {
        let file_id = WorkspaceFileId::new(relative).map_err(|_| WorkspaceError::Denied)?;
        match self.classify_path(&file_id)? {
            RestoredPathStatus::File | RestoredPathStatus::Missing => {
                let path = self.resolve_contained_or_missing(file_id.as_path())?;
                WorkspaceFileId::new(
                    path.strip_prefix(&self.root)
                        .map_err(|_| WorkspaceError::Denied)?,
                )
                .map_err(|_| WorkspaceError::Denied)
            }
            RestoredPathStatus::Directory => Err(WorkspaceError::Unreadable(
                "workspace file path points to a directory".into(),
            )),
        }
    }

    /// Resolves an explicit editor target. Absolute targets can belong outside
    /// the workspace; navigator resolution through `file_id` stays contained.
    pub fn editor_file_id(
        &self,
        target: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, WorkspaceError> {
        let path = target.as_path();
        if !path.is_absolute() {
            return self.file_id(path);
        }
        let canonical = canonical_or_missing(path)?;
        if let Ok(relative) = canonical.strip_prefix(&self.root) {
            return self.file_id(relative);
        }
        let external =
            WorkspaceFileId::from_absolute_path(canonical).map_err(|_| WorkspaceError::Denied)?;
        match self.external_file_service(&external) {
            Ok((service, relative)) => {
                service.file_id(relative.as_path())?;
            }
            Err(WorkspaceError::Missing) => {}
            Err(error) => return Err(error),
        }
        Ok(external)
    }

    /// Reuse the contained file operations against the explicit file's parent.
    /// Reject parent substitution rather than following a later symlink to a
    /// different directory. This does not add an external tree to the workspace.
    fn external_file_service(
        &self,
        file: &WorkspaceFileId,
    ) -> Result<(Self, WorkspaceFileId), WorkspaceError> {
        let path = file.as_path();
        if !path.is_absolute() {
            return Err(WorkspaceError::Denied);
        }
        let parent = path.parent().ok_or(WorkspaceError::Denied)?;
        let name = path.file_name().ok_or(WorkspaceError::Denied)?;
        // Callers pass the requested absolute path verbatim, which may run
        // through symlinked ancestors (`/tmp` and `/var` on macOS). Resolve the
        // parent first so the root-identity check below compares two canonical
        // paths instead of rejecting every link-mediated directory.
        let parent = parent.canonicalize().map_err(map_io_error)?;
        let service = Self::for_workspace(&parent, self.workspace_id.clone())
            .map_err(|error| WorkspaceError::Unreadable(error.to_string()))?;
        if service.root() != parent {
            return Err(WorkspaceError::Denied);
        }
        let relative = WorkspaceFileId::new(Path::new(name)).map_err(|_| WorkspaceError::Denied)?;
        Ok((service, relative))
    }

    /// Classifies a workspace-relative path against the live filesystem.
    ///
    /// [`WorkspaceRestoreResolver::restored_path_status`] is the trait view of
    /// this check, with the workspace-state error contract.
    pub(crate) fn classify_path(
        &self,
        relative: &WorkspaceFileId,
    ) -> Result<RestoredPathStatus, WorkspaceError> {
        let joined = self.root.join(relative.as_path());
        match joined.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&self.root) {
                    return Err(WorkspaceError::Denied);
                }
                let metadata = fs::metadata(canonical).map_err(map_io_error)?;
                if metadata.is_file() {
                    Ok(RestoredPathStatus::File)
                } else if metadata.is_dir() {
                    Ok(RestoredPathStatus::Directory)
                } else {
                    Err(WorkspaceError::Unreadable(
                        "workspace path is not a regular file or directory".into(),
                    ))
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.resolve_contained_or_missing(relative.as_path())?;
                Ok(RestoredPathStatus::Missing)
            }
            Err(error) => Err(map_io_error(error)),
        }
    }

    fn validate_workspace(&self, workspace_id: &WorkspaceId) -> Result<(), FileOperationError> {
        if workspace_id == &self.workspace_id {
            Ok(())
        } else {
            Err(FileOperationError::Denied)
        }
    }

    fn resolve_file_operation(
        &self,
        workspace_id: &WorkspaceId,
        file_id: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, FileOperationError> {
        self.validate_workspace(workspace_id)?;
        self.file_id(file_id.as_path())
            .map_err(FileOperationError::from)
    }

    fn resolve_existing(&self, relative: &Path) -> Result<PathBuf, WorkspaceError> {
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)))
        {
            return Err(WorkspaceError::Denied);
        }
        let joined = self.root.join(relative);
        let canonical = joined.canonicalize().map_err(map_io_error)?;
        if !canonical.starts_with(&self.root) {
            return Err(WorkspaceError::Denied);
        }
        Ok(canonical)
    }

    fn resolve_contained_or_missing(&self, relative: &Path) -> Result<PathBuf, WorkspaceError> {
        let canonical = canonical_or_missing(&self.root.join(relative))?;
        if canonical.starts_with(&self.root) {
            Ok(canonical)
        } else {
            Err(WorkspaceError::Denied)
        }
    }
}

fn canonical_or_missing(path: &Path) -> Result<PathBuf, WorkspaceError> {
    let mut ancestor = Some(path);
    let mut suffix = Vec::new();
    while let Some(candidate) = ancestor {
        match candidate.canonicalize() {
            Ok(canonical) => {
                return Ok(suffix
                    .iter()
                    .rev()
                    .fold(canonical, |path, part| path.join(part)));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(name) = candidate.file_name() {
                    suffix.push(name.to_os_string());
                }
                ancestor = candidate.parent();
            }
            Err(error) => return Err(map_io_error(error)),
        }
    }
    Err(WorkspaceError::Denied)
}

impl From<WorkspaceError> for FileOperationError {
    fn from(error: WorkspaceError) -> Self {
        match error {
            WorkspaceError::Denied => Self::Denied,
            WorkspaceError::Missing => Self::Missing,
            WorkspaceError::Unreadable(reason) => Self::ReadFailed(reason),
        }
    }
}

/// The workspace restore contract, implemented by the file service.
///
/// `domain::workspace` owns the pure identity and resolver contract;
/// `workspaces::dock` owns the wire layout. Filesystem resolution stays here.
impl WorkspaceRestoreResolver for WorkspaceService {
    fn workspace_root(&self) -> &Path {
        &self.root
    }

    fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
        WorkspaceService::workspace_id(self)
    }

    fn canonical_file_identity(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, RestorePathError> {
        self.editor_file_id(path).map_err(restore_path_error)
    }

    fn restored_path_status(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<RestoredPathStatus, RestorePathError> {
        if path.as_path().is_absolute() {
            return match self.external_file_service(path) {
                Ok((service, relative)) => {
                    service.classify_path(&relative).map_err(restore_path_error)
                }
                Err(WorkspaceError::Missing) => Ok(RestoredPathStatus::Missing),
                Err(error) => Err(restore_path_error(error)),
            };
        }
        WorkspaceService::classify_path(self, path).map_err(restore_path_error)
    }
}

/// Narrows a service error to the workspace-state restore contract.
///
/// A missing path is [`RestorePathError::Denied`] here because every resolver
/// caller first asks for the path status; only a path that cannot exist inside
/// the root reaches this mapping as missing.
fn restore_path_error(error: WorkspaceError) -> RestorePathError {
    match error {
        WorkspaceError::Denied | WorkspaceError::Missing => RestorePathError::Denied,
        WorkspaceError::Unreadable(reason) => RestorePathError::Unreadable(reason),
    }
}

fn map_io_error(error: std::io::Error) -> WorkspaceError {
    match error.kind() {
        std::io::ErrorKind::NotFound => WorkspaceError::Missing,
        std::io::ErrorKind::PermissionDenied => WorkspaceError::Denied,
        _ => WorkspaceError::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
mod tests;

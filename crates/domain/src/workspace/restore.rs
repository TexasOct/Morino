use std::{error::Error, fmt, path::Path};

use super::identity::{IdentityError, WorkspaceFileId, WorkspaceId};

/// Restore-time classification of one stored workspace-relative path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoredPathStatus {
    File,
    Directory,
    Missing,
}

/// Why a stored workspace-relative path could not be resolved.
///
/// This is the restore contract's own error type. It deliberately does not name
/// a filesystem-layer error, so layout and tab identity stay independent of the
/// file implementation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RestorePathError {
    /// The path escapes the workspace root or was rejected by containment.
    Denied,
    /// The path is inside the workspace but cannot be a file identity.
    Unreadable(String),
}

impl fmt::Display for RestorePathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied => formatter.write_str("workspace path was denied"),
            Self::Unreadable(reason) => {
                write!(formatter, "workspace path is unreadable: {reason}")
            }
        }
    }
}

impl Error for RestorePathError {}

/// Resolves stored workspace identities against the live filesystem.
///
/// The files service implements this port. The domain does no filesystem I/O.
pub trait WorkspaceRestoreResolver: fmt::Debug {
    /// Canonical workspace root.
    fn workspace_root(&self) -> &Path;

    /// Stable identity of the mounted workset.
    fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError>;

    /// Canonical workspace-relative identity for a possibly aliasing path.
    ///
    /// A path that names a directory is [`RestorePathError::Unreadable`], which
    /// lets a caller keep the identity it stored.
    fn canonical_file_identity(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, RestorePathError>;

    /// Classifies a stored path against the live workspace.
    fn restored_path_status(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<RestoredPathStatus, RestorePathError>;
}

impl<T> WorkspaceRestoreResolver for &T
where
    T: WorkspaceRestoreResolver + ?Sized,
{
    fn workspace_root(&self) -> &Path {
        (*self).workspace_root()
    }

    fn workspace_identity(&self) -> Result<WorkspaceId, IdentityError> {
        (*self).workspace_identity()
    }

    fn canonical_file_identity(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, RestorePathError> {
        (*self).canonical_file_identity(path)
    }

    fn restored_path_status(
        &self,
        path: &WorkspaceFileId,
    ) -> Result<RestoredPathStatus, RestorePathError> {
        (*self).restored_path_status(path)
    }
}

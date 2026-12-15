//! Files and Git observations, separate from editor and Git content queries.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use octarium_domain::workspace::WorkspaceFileId;

use super::{GitScope, ObservationError, validate_relative_file};
use crate::{
    files::DirectoryEntry,
    git::{GitRepository, GitStatus, GitTool, GitUnusable},
    identity::{FileKey, WorkspaceKey},
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Directory {
    pub entries: Vec<DirectoryEntry>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryPatch {
    pub upserts: Vec<DirectoryEntry>,
    pub removals: Vec<FileKey>,
}

fn check_child(
    workspace: &WorkspaceKey,
    directory: Option<&WorkspaceFileId>,
    file: &FileKey,
) -> Result<(), ObservationError> {
    if *workspace != file.workspace {
        return Err(ObservationError::IdentityMismatch);
    }
    validate_relative_file(&file.file)?;
    let parent = directory.map_or(Path::new(""), WorkspaceFileId::as_path);
    if file.file.as_path().parent() != Some(parent) {
        return Err(ObservationError::InvalidPayload);
    }
    Ok(())
}

fn check_entry(
    workspace: &WorkspaceKey,
    directory: Option<&WorkspaceFileId>,
    entry: &DirectoryEntry,
) -> Result<(), ObservationError> {
    check_child(workspace, directory, &entry.file)?;
    if entry
        .file
        .file
        .as_path()
        .file_name()
        .and_then(|name| name.to_str())
        != Some(&entry.name)
    {
        return Err(ObservationError::InvalidPayload);
    }
    Ok(())
}

impl Directory {
    pub fn validate(
        &self,
        workspace: &WorkspaceKey,
        directory: Option<&WorkspaceFileId>,
    ) -> Result<(), ObservationError> {
        let mut seen = HashSet::new();
        for entry in &self.entries {
            check_entry(workspace, directory, entry)?;
            if !seen.insert(&entry.file) {
                return Err(ObservationError::InvalidPayload);
            }
        }
        Ok(())
    }

    pub fn apply(
        &self,
        workspace: &WorkspaceKey,
        directory: Option<&WorkspaceFileId>,
        patch: DirectoryPatch,
    ) -> Result<Self, ObservationError> {
        let mut next = self.entries.clone();
        let mut touched = HashSet::new();
        for removed in patch.removals {
            check_child(workspace, directory, &removed)?;
            let index = next
                .iter()
                .position(|entry| entry.file == removed)
                .ok_or(ObservationError::InvalidPayload)?;
            touched.insert(removed);
            next.remove(index);
        }
        for entry in patch.upserts {
            check_entry(workspace, directory, &entry)?;
            if !touched.insert(entry.file.clone()) {
                return Err(ObservationError::InvalidPayload);
            }
            if let Some(old) = next.iter_mut().find(|value| value.file == entry.file) {
                *old = entry;
            } else {
                next.push(entry);
            }
        }
        Ok(Self { entries: next })
    }
}

/// No commit lists, blobs or diffs. A workspace without a repository is a
/// first-class observation: hosts render guidance instead of an error. The
/// resolved repository includes the linked worktree's own git directory and
/// root, not just the common gitdir.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GitOverview {
    Repository {
        repository: GitRepository,
        status: GitStatus,
    },
    Absent {
        root: PathBuf,
    },
    Unusable {
        root: PathBuf,
        reason: GitUnusable,
    },
    Unavailable {
        tool: GitTool,
    },
}

impl GitOverview {
    pub fn repository(&self) -> Option<&GitRepository> {
        match self {
            Self::Repository { repository, .. } => Some(repository),
            Self::Absent { .. } | Self::Unusable { .. } | Self::Unavailable { .. } => None,
        }
    }

    pub fn status(&self) -> Option<&GitStatus> {
        match self {
            Self::Repository { status, .. } => Some(status),
            Self::Absent { .. } | Self::Unusable { .. } | Self::Unavailable { .. } => None,
        }
    }

    /// The workspace root that answered for a non-repository state. A change
    /// that alters either the resolved repository or this root must reopen the
    /// observation instead of patching a different subject.
    pub fn root(&self) -> Option<&Path> {
        match self {
            Self::Absent { root } | Self::Unusable { root, .. } => Some(root),
            Self::Repository { .. } | Self::Unavailable { .. } => None,
        }
    }

    pub fn validate(&self) -> Result<(), ObservationError> {
        let root = match self {
            Self::Repository { repository, status } => {
                let repo = repository;
                if [
                    &repo.common_directory,
                    &repo.git_directory,
                    &repo.worktree_root,
                    &repo.workspace_root,
                ]
                .iter()
                .any(|path| {
                    !path.is_absolute()
                        || path
                            .components()
                            .any(|part| matches!(part, std::path::Component::ParentDir))
                }) || !repo.workspace_root.starts_with(&repo.worktree_root)
                {
                    return Err(ObservationError::InvalidPayload);
                }
                let mut paths = HashSet::new();
                if status
                    .paths
                    .iter()
                    .any(|entry| !paths.insert(entry.path.as_bytes()))
                {
                    return Err(ObservationError::InvalidPayload);
                }
                return Ok(());
            }
            Self::Absent { root } | Self::Unusable { root, .. } => root,
            Self::Unavailable { .. } => return Ok(()),
        };
        if !root.is_absolute()
            || root
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(ObservationError::InvalidPayload);
        }
        Ok(())
    }

    pub fn validate_scope(&self, scope: GitScope) -> Result<(), ObservationError> {
        self.validate()?;
        let Self::Repository { repository, status } = self else {
            // No paths exist outside a repository, so every scope is valid.
            return Ok(());
        };
        if scope == GitScope::Repository {
            return Ok(());
        }
        let prefix = repository
            .workspace_root
            .strip_prefix(&repository.worktree_root)
            .map_err(|_| ObservationError::InvalidPayload)?;
        let inside = |path: &crate::git::GitPath| {
            let mut parts = path.as_bytes().split(|&byte| byte == b'/');
            prefix
                .components()
                .all(|component| parts.next() == Some(component.as_os_str().as_encoded_bytes()))
        };
        // A rename crossing the workspace boundary remains relevant when
        // either endpoint is inside, as in the canonical Git projection.
        if status
            .paths
            .iter()
            .any(|entry| !inside(&entry.path) && !entry.original_path.as_ref().is_some_and(inside))
        {
            return Err(ObservationError::InvalidPayload);
        }
        Ok(())
    }
}

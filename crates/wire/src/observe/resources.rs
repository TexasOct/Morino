use morino_api::{
    FileKey,
    files::DirectoryEntry,
    observe::resources::{Directory, DirectoryPatch, GitOverview},
};
use morino_domain::workspace::WorkspaceFileId;
use serde::{Deserialize, Serialize};

use super::invalid;
use crate::{
    error::WireBackendError,
    git::{WireGitRepository, WireGitStatus, WireGitTool, WireGitUnusable},
    ids::{WireFileKey, WirePath, WireWorkspaceFileId},
};

pub(super) fn relative_file(
    value: &WireWorkspaceFileId,
) -> Result<WorkspaceFileId, WireBackendError> {
    let path = value.to_api()?;
    if path.as_path().to_str() != Some(value.as_str()) {
        return Err(WireBackendError::invalid(
            "non-canonical directory or entry path",
        ));
    }
    Ok(path)
}

fn file_key(value: &WireFileKey) -> Result<FileKey, WireBackendError> {
    Ok(FileKey {
        workspace: value.workspace.to_api()?,
        file: relative_file(&value.file)?,
    })
}

fn wire_file(value: &FileKey) -> Result<WireFileKey, WireBackendError> {
    morino_api::observe::validate_relative_file(&value.file).map_err(invalid)?;
    Ok(WireFileKey {
        workspace: (&value.workspace).into(),
        file: WireWorkspaceFileId::from_api(&value.file)?,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDirectoryEntry {
    pub name: String,
    pub file: WireFileKey,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

impl TryFrom<&DirectoryEntry> for WireDirectoryEntry {
    type Error = WireBackendError;
    fn try_from(value: &DirectoryEntry) -> Result<Self, Self::Error> {
        Ok(Self {
            name: value.name.clone(),
            file: wire_file(&value.file)?,
            is_directory: value.is_directory,
            is_symlink: value.is_symlink,
            size: value.size,
            modified: value.modified,
        })
    }
}

impl WireDirectoryEntry {
    fn to_api(&self) -> Result<DirectoryEntry, WireBackendError> {
        Ok(DirectoryEntry {
            name: self.name.clone(),
            file: file_key(&self.file)?,
            is_directory: self.is_directory,
            is_symlink: self.is_symlink,
            size: self.size,
            modified: self.modified,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDirectory {
    pub entries: Vec<WireDirectoryEntry>,
}

impl TryFrom<&Directory> for WireDirectory {
    type Error = WireBackendError;
    fn try_from(value: &Directory) -> Result<Self, Self::Error> {
        Ok(Self {
            entries: value
                .entries
                .iter()
                .map(WireDirectoryEntry::try_from)
                .collect::<Result<_, _>>()?,
        })
    }
}

impl WireDirectory {
    pub(super) fn to_api(&self) -> Result<Directory, WireBackendError> {
        Ok(Directory {
            entries: self
                .entries
                .iter()
                .map(WireDirectoryEntry::to_api)
                .collect::<Result<_, _>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireDirectoryPatch {
    pub upserts: Vec<WireDirectoryEntry>,
    pub removals: Vec<WireFileKey>,
}

impl TryFrom<&DirectoryPatch> for WireDirectoryPatch {
    type Error = WireBackendError;
    fn try_from(value: &DirectoryPatch) -> Result<Self, Self::Error> {
        Ok(Self {
            upserts: value
                .upserts
                .iter()
                .map(WireDirectoryEntry::try_from)
                .collect::<Result<_, _>>()?,
            removals: value
                .removals
                .iter()
                .map(wire_file)
                .collect::<Result<_, _>>()?,
        })
    }
}

impl WireDirectoryPatch {
    pub(super) fn to_api(&self) -> Result<DirectoryPatch, WireBackendError> {
        Ok(DirectoryPatch {
            upserts: self
                .upserts
                .iter()
                .map(WireDirectoryEntry::to_api)
                .collect::<Result<_, _>>()?,
            removals: self
                .removals
                .iter()
                .map(file_key)
                .collect::<Result<_, _>>()?,
        })
    }
}

/// Presence travels with the observation: absence is a rendered state, so the
/// host never turns an ordinary project folder into an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireGitOverview {
    Repository {
        repository: WireGitRepository,
        status: WireGitStatus,
    },
    Absent {
        root: WirePath,
    },
    Unusable {
        root: WirePath,
        reason: WireGitUnusable,
    },
    Unavailable {
        tool: WireGitTool,
    },
}

impl TryFrom<&GitOverview> for WireGitOverview {
    type Error = WireBackendError;
    fn try_from(value: &GitOverview) -> Result<Self, Self::Error> {
        value.validate().map_err(invalid)?;
        Ok(match value {
            GitOverview::Repository { repository, status } => Self::Repository {
                repository: repository.try_into()?,
                status: status.try_into()?,
            },
            GitOverview::Absent { root } => Self::Absent {
                root: WirePath::from_path(root)?,
            },
            GitOverview::Unusable { root, reason } => Self::Unusable {
                root: WirePath::from_path(root)?,
                reason: reason.try_into()?,
            },
            GitOverview::Unavailable { tool } => Self::Unavailable {
                tool: tool.try_into()?,
            },
        })
    }
}

impl TryFrom<WireGitOverview> for GitOverview {
    type Error = WireBackendError;
    fn try_from(value: WireGitOverview) -> Result<Self, Self::Error> {
        let value = match value {
            WireGitOverview::Repository { repository, status } => Self::Repository {
                repository: repository.try_into()?,
                status: status.try_into()?,
            },
            WireGitOverview::Absent { root } => Self::Absent {
                root: root.to_path_buf(),
            },
            WireGitOverview::Unusable { root, reason } => Self::Unusable {
                root: root.to_path_buf(),
                reason: reason.try_into()?,
            },
            WireGitOverview::Unavailable { tool } => Self::Unavailable {
                tool: tool.try_into()?,
            },
        };
        value.validate().map_err(invalid)?;
        Ok(value)
    }
}

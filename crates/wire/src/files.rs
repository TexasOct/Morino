//! File vocabulary: read, preview and the conflict-checked save contract.

use octarium_api as api;
use octarium_api::files::{
    DirectoryEntry, EditableText, Preview, SaveTarget, WorkspaceFileMatch,
};
use octarium_domain::files::FileFingerprint as DomainFingerprint;
use octarium_domain::files::{FileFingerprint, LineEnding};

use crate::{error::WireBackendError, ids::WireFileKey};

mod access;
pub mod create;
mod tree_stream;
pub use access::{
    FILE_IMAGE_CHUNK_BYTES, MAX_FILE_WATCH_DIRECTORIES, OPERATION_FILE_ACCESS,
    WireDirectoryChanges, WireFileAccess, WireFileFailure, WireFileNode, WireFileOperation,
    WireFileReply, WireFileValue,
};
pub use tree_stream::{
    FEATURE_FILES_TREE_DELTA, FEATURE_FILES_TREE_STREAM, MAX_FILES_DELTA_BASE_BYTES,
    OPERATION_FILES_TREE, WireDirectoryChange, WireDirectoryInterest, WireFileDirectoryUpdate,
    WireFilesTreeAction, WireFilesTreeRequest, file_delta_weight,
};

/// JSON numbers stop at `u64`; a nanosecond timestamp crosses as text so the
/// full `u128` value survives.
pub(crate) mod optional_u128_text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(
        value: &Option<u128>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(nanos) => serializer.serialize_some(&nanos.to_string()),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<u128>, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            Some(text) => text
                .parse()
                .map(Some)
                .map_err(|error| D::Error::custom(format!("file timestamp: {error}"))),
            None => Ok(None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireLineEnding {
    None,
    Lf,
    CrLf,
    Cr,
    Mixed,
}

impl From<LineEnding> for WireLineEnding {
    fn from(value: LineEnding) -> Self {
        match value {
            LineEnding::None => Self::None,
            LineEnding::Lf => Self::Lf,
            LineEnding::CrLf => Self::CrLf,
            LineEnding::Cr => Self::Cr,
            LineEnding::Mixed => Self::Mixed,
        }
    }
}

impl From<WireLineEnding> for LineEnding {
    fn from(value: WireLineEnding) -> Self {
        match value {
            WireLineEnding::None => Self::None,
            WireLineEnding::Lf => Self::Lf,
            WireLineEnding::CrLf => Self::CrLf,
            WireLineEnding::Cr => Self::Cr,
            WireLineEnding::Mixed => Self::Mixed,
        }
    }
}

/// The exact on-disk state a save must match.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireFileFingerprint {
    pub size: u64,
    #[serde(with = "optional_u128_text")]
    pub modified_nanos: Option<u128>,
    pub identity: Option<(u64, u64)>,
    pub content_digest: [u8; 32],
}

impl From<&DomainFingerprint> for WireFileFingerprint {
    fn from(value: &DomainFingerprint) -> Self {
        Self {
            size: value.size,
            modified_nanos: value.modified_nanos,
            identity: value.identity,
            content_digest: value.content_digest,
        }
    }
}

impl From<&WireFileFingerprint> for DomainFingerprint {
    fn from(value: &WireFileFingerprint) -> Self {
        Self {
            size: value.size,
            modified_nanos: value.modified_nanos,
            identity: value.identity,
            content_digest: value.content_digest,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireFileConflict {
    pub expected: WireFileFingerprint,
    pub actual: WireFileFingerprint,
}

impl From<&api::error::FileConflict> for WireFileConflict {
    fn from(value: &api::error::FileConflict) -> Self {
        Self {
            expected: WireFileFingerprint::from(&value.expected),
            actual: WireFileFingerprint::from(&value.actual),
        }
    }
}

impl WireFileConflict {
    pub fn to_api(&self) -> api::error::FileConflict {
        api::error::FileConflict {
            expected: DomainFingerprint::from(&self.expected),
            actual: DomainFingerprint::from(&self.actual),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WirePreview {
    Text {
        content: String,
        size: u64,
        modified: Option<u64>,
    },
    Binary {
        size: u64,
    },
    Oversized {
        size: u64,
        limit: u64,
    },
}

impl From<&Preview> for WirePreview {
    fn from(value: &Preview) -> Self {
        match value {
            Preview::Text {
                content,
                size,
                modified,
            } => Self::Text {
                content: content.clone(),
                size: *size,
                modified: *modified,
            },
            Preview::Binary { size } => Self::Binary { size: *size },
            Preview::Oversized { size, limit } => Self::Oversized {
                size: *size,
                limit: *limit,
            },
        }
    }
}

impl From<&WirePreview> for Preview {
    fn from(value: &WirePreview) -> Self {
        match value {
            WirePreview::Text {
                content,
                size,
                modified,
            } => Preview::Text {
                content: content.clone(),
                size: *size,
                modified: *modified,
            },
            WirePreview::Binary { size } => Preview::Binary { size: *size },
            WirePreview::Oversized { size, limit } => Preview::Oversized {
                size: *size,
                limit: *limit,
            },
        }
    }
}

/// How a save may proceed. `RecreateConfirmed` is only sent after the user
/// confirmed the file was deleted, never inferred by a client retry.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSaveTarget {
    Existing { expected: WireFileFingerprint },
    RecreateConfirmed,
}

impl From<&SaveTarget> for WireSaveTarget {
    fn from(value: &SaveTarget) -> Self {
        match value {
            SaveTarget::Existing { expected } => Self::Existing {
                expected: WireFileFingerprint::from(expected),
            },
            SaveTarget::RecreateConfirmed => Self::RecreateConfirmed,
        }
    }
}

impl WireSaveTarget {
    pub fn to_api(&self) -> SaveTarget {
        match self {
            Self::Existing { expected } => SaveTarget::Existing {
                expected: DomainFingerprint::from(expected),
            },
            Self::RecreateConfirmed => SaveTarget::RecreateConfirmed,
        }
    }
}

/// Workspace file search match. `relative_path` is a validated workspace-relative path.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceFileMatch {
    pub relative_path: String,
    pub name: String,
    pub is_directory: bool,
}

impl From<&WorkspaceFileMatch> for WireWorkspaceFileMatch {
    fn from(value: &WorkspaceFileMatch) -> Self {
        Self {
            relative_path: value.relative_path.clone(),
            name: value.name.clone(),
            is_directory: value.is_directory,
        }
    }
}

impl WireWorkspaceFileMatch {
    pub fn to_api(&self) -> Result<WorkspaceFileMatch, WireBackendError> {
        let normalized = octarium_domain::workspace::WorkspaceFileId::new(&self.relative_path)
            .map_err(|error| WireBackendError::invalid(format!("relative_path: {error}")))?;
        let relative_path = normalized
            .as_path()
            .to_str()
            .ok_or_else(|| WireBackendError::invalid("relative_path is not UTF-8"))?
            .to_owned();
        Ok(WorkspaceFileMatch {
            relative_path,
            name: self.name.clone(),
            is_directory: self.is_directory,
        })
    }
}

/// Directory listing row. `file` is workspace-relative.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireDirectoryEntry {
    pub name: String,
    pub file: WireFileKey,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}

impl From<&DirectoryEntry> for WireDirectoryEntry {
    fn from(value: &DirectoryEntry) -> Self {
        Self {
            name: value.name.clone(),
            file: WireFileKey::from(&value.file),
            is_directory: value.is_directory,
            is_symlink: value.is_symlink,
            size: value.size,
            modified: value.modified,
        }
    }
}

impl WireDirectoryEntry {
    pub fn to_api(&self) -> Result<DirectoryEntry, WireBackendError> {
        Ok(DirectoryEntry {
            name: self.name.clone(),
            file: self.file.to_api()?,
            is_directory: self.is_directory,
            is_symlink: self.is_symlink,
            size: self.size,
            modified: self.modified,
        })
    }
}

/// Loaded editor text plus the fingerprint the next save must match.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireFileLoaded {
    pub generation: u64,
    pub file: WireFileKey,
    pub text: String,
    pub fingerprint: WireFileFingerprint,
    pub line_ending: WireLineEnding,
    pub logical_lines: usize,
}

impl WireFileLoaded {
    pub fn from_api(generation: u64, text: &EditableText) -> Self {
        Self {
            generation,
            file: WireFileKey::from(&text.file),
            text: text.text.clone(),
            fingerprint: WireFileFingerprint::from(&text.fingerprint),
            line_ending: text.line_ending.into(),
            logical_lines: text.logical_lines,
        }
    }
}

/// Current fingerprint for a file generation, used for save conflicts.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireFileStat {
    pub file: WireFileKey,
    pub generation: u64,
    pub fingerprint: WireFileFingerprint,
}

impl WireFileStat {
    pub fn from_api(file: &api::FileKey, generation: u64, fingerprint: &FileFingerprint) -> Self {
        Self {
            file: WireFileKey::from(file),
            generation,
            fingerprint: WireFileFingerprint::from(fingerprint),
        }
    }
}

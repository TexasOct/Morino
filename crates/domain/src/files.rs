//! Neutral disk revision, file operation, draft, and resource state values.
use std::{path::Path, sync::Arc};

use crate::{
    session::identity::SessionId,
    workspace::{WorkspaceFileId, WorkspaceId},
};

pub mod resource;
pub mod text;

pub use resource::{
    BatchApproval, CloseDecision, CloseRequest, ConflictDecision, FileLoadRequest, FileResource,
    FileResourceActionError, FileResourceCommand, FileResourceOperation, FileResourceState,
    FileSaveRequest, FileSaveTarget, FileStatRequest, RecreateDecision, SavedBaseline,
};
pub use text::{
    collapse_to_logical_newlines, detect_line_ending, encode_line_endings, logical_line_count,
    validate_editable_bytes, validate_text_for_save,
};

pub const MAX_PREVIEW_BYTES: u64 = 1024 * 1024;
pub const MAX_EDITABLE_BYTES: u64 = 1024 * 1024;
pub const MAX_EDITABLE_LOGICAL_LINES: usize = 50_000;
pub const DEFAULT_HISTORY_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileFingerprint {
    pub size: u64,
    #[serde(default, deserialize_with = "deserialize_opt_u128")]
    pub modified_nanos: Option<u128>,
    pub identity: Option<(u64, u64)>,
    pub content_digest: [u8; 32],
}

fn deserialize_opt_u128<'de, D>(deserializer: D) -> Result<Option<u128>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OptU128Visitor;

    impl<'de> serde::de::Visitor<'de> for OptU128Visitor {
        type Value = Option<u128>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("null or a non-negative timestamp integer")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Self::Value, D2::Error> {
            deserializer.deserialize_any(self)
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(u128::from(v)))
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            u128::try_from(v)
                .map(Some)
                .map_err(|_| E::custom("negative modified_nanos"))
        }

        fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
            Ok(Some(v))
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            v.parse::<u128>()
                .map(Some)
                .map_err(|_| E::custom("invalid modified_nanos string"))
        }
    }

    deserializer.deserialize_any(OptU128Visitor)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LineEnding {
    None,
    Lf,
    CrLf,
    Cr,
    Mixed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditableText {
    pub file_id: WorkspaceFileId,
    pub text: String,
    pub fingerprint: FileFingerprint,
    pub line_ending: LineEnding,
    pub logical_lines: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileConflict {
    pub expected: FileFingerprint,
    pub actual: FileFingerprint,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileOperationError {
    Denied,
    Missing,
    NotRegularFile,
    UnsupportedEncoding,
    Binary,
    Oversized {
        size: u64,
        limit: u64,
    },
    TooManyLines {
        lines: usize,
        limit: usize,
    },
    /// The on-disk file no longer matches the expected fingerprint.
    ///
    /// Boxed so a `Result<_, FileOperationError>` stays small enough for the
    /// compiler to pass by value without a heap-allocated error path.
    Conflict(Box<FileConflict>),
    ChangedDuringOperation,
    ReadFailed(String),
    WriteFailed(String),
}

impl FileOperationError {
    /// Builds a [`Self::Conflict`] from the expected and observed fingerprints.
    pub fn conflict(expected: FileFingerprint, actual: FileFingerprint) -> Self {
        Self::Conflict(Box::new(FileConflict { expected, actual }))
    }
}

impl std::fmt::Display for FileOperationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied => formatter.write_str("workspace file access was denied"),
            Self::Missing => formatter.write_str("workspace file is missing"),
            Self::NotRegularFile => formatter.write_str("workspace path is not a regular file"),
            Self::UnsupportedEncoding => formatter.write_str("workspace file is not UTF-8"),
            Self::Binary => formatter.write_str("workspace file contains binary data"),
            Self::Oversized { size, limit } => {
                write!(
                    formatter,
                    "workspace file is {size} bytes; limit is {limit}"
                )
            }
            Self::TooManyLines { lines, limit } => {
                write!(
                    formatter,
                    "workspace file has {lines} lines; limit is {limit}"
                )
            }
            Self::Conflict(_) => formatter.write_str("workspace file changed on disk"),
            Self::ChangedDuringOperation => {
                formatter.write_str("workspace path changed during operation")
            }
            Self::ReadFailed(reason) => write!(formatter, "workspace file read failed: {reason}"),
            Self::WriteFailed(reason) => write!(formatter, "workspace file write failed: {reason}"),
        }
    }
}

impl std::error::Error for FileOperationError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileImage {
    file_id: WorkspaceFileId,
    bytes: Arc<[u8]>,
    fingerprint: FileFingerprint,
}

impl FileImage {
    /// Constructs a `FileImage` from already-verified local file bytes and fingerprint.
    pub fn from_verified(
        file_id: WorkspaceFileId,
        bytes: Arc<[u8]>,
        fingerprint: FileFingerprint,
    ) -> Self {
        Self {
            file_id,
            bytes,
            fingerprint,
        }
    }

    pub fn with_file_id(mut self, file_id: WorkspaceFileId) -> Self {
        self.file_id = file_id;
        self
    }

    /// Reconstructs an immutable image snapshot once the caller supplies a
    /// SHA-256 digest function for verifying `fingerprint.content_digest`.
    pub fn from_snapshot_with_digest(
        file_id: WorkspaceFileId,
        bytes: Arc<[u8]>,
        fingerprint: FileFingerprint,
        digest: impl FnOnce(&[u8]) -> [u8; 32],
    ) -> Result<Self, FileOperationError> {
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(FileOperationError::Oversized {
                size: bytes.len() as u64,
                limit: MAX_IMAGE_BYTES,
            });
        }
        if fingerprint.size != bytes.len() as u64 || fingerprint.content_digest != digest(&bytes) {
            return Err(FileOperationError::ChangedDuringOperation);
        }
        Ok(Self {
            file_id,
            bytes,
            fingerprint,
        })
    }

    pub fn file_id(&self) -> &WorkspaceFileId {
        &self.file_id
    }

    pub fn bytes(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }

    pub fn fingerprint(&self) -> &FileFingerprint {
        &self.fingerprint
    }
}

pub fn valid_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 255
        && !name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
}

pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"]
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DraftAdapterError {
    WrongBackend,
    WrongWorkspace,
    IdentityMismatch,
    Storage(String),
}

impl std::fmt::Display for DraftAdapterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(detail) => write!(formatter, "draft storage failed: {detail}"),
            other => write!(formatter, "{other:?}"),
        }
    }
}

impl std::error::Error for DraftAdapterError {}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftSourceState {
    Dirty,
    Restored,
    Conflict { actual: FileFingerprint },
    Deleted,
    Failed,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileDraft {
    pub workspace_id: WorkspaceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub file_id: WorkspaceFileId,
    pub revision: u64,
    pub text: String,
    pub baseline_text: Option<String>,
    pub baseline_fingerprint: Option<FileFingerprint>,
    pub line_ending: LineEnding,
    pub source_state: DraftSourceState,
}

impl FileDraft {
    pub fn validate(&self, workspace: &WorkspaceId) -> Result<(), String> {
        if &self.workspace_id != workspace {
            return Err("draft belongs to a different workspace".into());
        }
        validate_text_for_save(&self.text)
            .map_err(|error| format!("draft text exceeds editor limits: {error}"))?;
        if let Some(text) = &self.baseline_text {
            validate_text_for_save(text)
                .map_err(|error| format!("draft baseline exceeds editor limits: {error}"))?;
        }
        if self.baseline_text.is_some() != self.baseline_fingerprint.is_some() {
            return Err("draft baseline is incomplete".into());
        }
        Ok(())
    }

    pub fn validate_in_session(
        &self,
        workspace: &WorkspaceId,
        session: Option<&SessionId>,
    ) -> Result<(), String> {
        self.validate(workspace)?;
        if let Some(expected) = session
            && self.session_id.as_ref() != Some(expected)
        {
            return Err("draft belongs to a different session".into());
        }
        Ok(())
    }
}

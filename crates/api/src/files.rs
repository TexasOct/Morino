//! Contained file results. Live identity resolution remains a backend operation.
pub use octarium_domain::files::{
    DraftAdapterError, DraftSourceState, FileDraft, FileFingerprint, FileOperationError, LineEnding,
};
use serde::{Deserialize, Serialize};

use crate::{WorkspaceKey, identity::FileKey};

/// Synchronous, client-local file-draft persistence contract.
///
/// Callers run these storage operations off the foreground thread. The scoped
/// adapter exposes neither a server document nor arbitrary filesystem paths to
/// a feature. Composer payloads and import receipts use the separate
/// [`crate::SessionDraftPersistence`] port.
pub trait FilesClientPersistence: Send + Sync {
    /// Enumerate retained drafts in the exact captured workspace. Invalid
    /// records are reported independently so one corrupt file cannot hide the
    /// remaining recoverable buffers. Older adapters must opt into restoration.
    fn load_workspace(
        &self,
        _workspace: &WorkspaceKey,
    ) -> Result<(Vec<FileDraft>, Vec<String>), DraftAdapterError> {
        Err(DraftAdapterError::Storage(
            "Workspace draft restoration is unavailable".into(),
        ))
    }

    /// Owning session identity when drafts are bound to `(backend, workspace, session, file)`.
    fn draft_session(&self) -> Option<octarium_domain::SessionId> {
        None
    }

    /// Load one scoped file draft, if the client namespace has one.
    fn load_file(&self, key: &FileKey) -> Result<Option<FileDraft>, DraftAdapterError>;
    /// Store one scoped file draft. Returns the persisted revision.
    fn store_file(&self, key: &FileKey, draft: FileDraft) -> Result<u64, DraftAdapterError>;
    /// Remove one scoped file draft through a revision bound.
    fn remove_file(&self, key: &FileKey, revision: u64) -> Result<(), DraftAdapterError>;
}

mod epoch;
pub mod operations;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditableText {
    pub file: FileKey,
    pub text: String,
    pub fingerprint: FileFingerprint,
    pub line_ending: LineEnding,
    pub logical_lines: usize,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub file: FileKey,
    pub is_directory: bool,
    pub is_symlink: bool,
    pub size: Option<u64>,
    pub modified: Option<u64>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Preview {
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SaveTarget {
    Existing { expected: FileFingerprint },
    RecreateConfirmed,
}

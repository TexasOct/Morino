//! Private client-local composer documents. Payload and import receipts are
//! replaced together; no Backend registry or runtime data is written here.
use std::{fs, io::Read, path::PathBuf, sync::Arc};

use octarium_api::{
    BackendError, DraftScope, ErrorCode, QueueRecoveryKey, RequestHandle, SessionDraft,
    SessionDraftPersistence, SessionKey, workspace::drafts::WorkspaceDraftHandoff,
};
use octarium_domain::{
    ConversationDrafts,
    session::{PromptFile, PromptImage},
};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use {octarium_ui_core::store::private::private_directory_with_sync, std::path::Path};

mod worker;

use octarium_ui_core::store::private::{
    hex_digest, lock_document, private_directory, sync_directory,
};

const PAYLOAD_VERSION: u32 = 1;
const HANDOFF_VERSION: u32 = 2;
const MAX_DOCUMENT_BYTES: u64 = 64 * 1024 * 1024;

/// One client namespace. Independent clients do not share or synchronize drafts.
#[derive(Clone, Debug)]
pub struct SessionDraftStore {
    root: PathBuf,
    scope: DraftScope,
}

impl SessionDraftStore {
    pub fn new(root: impl Into<PathBuf>, scope: DraftScope) -> Self {
        Self {
            root: root.into(),
            scope,
        }
    }

    /// Standalone adapter. The app injects its shared runtime instead.
    pub fn start(self) -> Result<Arc<dyn SessionDraftPersistence>, BackendError> {
        self.start_on(worker::standalone_runtime()?)
    }

    /// Submit to bounded per-document queues on the host's background runtime.
    /// Construction performs no filesystem I/O.
    pub fn start_on(
        self,
        runtime: &tokio::runtime::Handle,
    ) -> Result<Arc<dyn SessionDraftPersistence>, BackendError> {
        worker::start(self, runtime)
    }

    pub fn load(&self, key: &SessionKey) -> Result<SessionDraft, BackendError> {
        Ok(self
            .load_document(key)?
            .map_or_else(SessionDraft::default, |document| document.into_draft()))
    }

    fn load_document(&self, key: &SessionKey) -> Result<Option<Document>, BackendError> {
        self.validate_key(key)?;
        let path = self.document_path(key);
        // Missing documents are empty; malformed/unreadable documents are never
        // replaced with empty drafts, since that could discard an import proof.
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(storage(
                    ErrorCode::ReadFailed,
                    "expected a regular draft file",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage(ErrorCode::ReadFailed, error)),
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage(ErrorCode::ReadFailed, error)),
        };
        if !file
            .metadata()
            .map_err(|error| storage(ErrorCode::ReadFailed, error))?
            .is_file()
        {
            return Err(storage(
                ErrorCode::ReadFailed,
                "expected a regular draft file",
            ));
        }
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MAX_DOCUMENT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| storage(ErrorCode::ReadFailed, error))?;
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "session draft document is too large",
            ));
        }
        let document: Document = serde_json::from_slice(&bytes)
            .map_err(|error| storage(ErrorCode::ReadFailed, error))?;
        let valid_version = matches!(
            (document.version, document.handoff.is_some()),
            (PAYLOAD_VERSION, false) | (HANDOFF_VERSION, true)
        );
        if !valid_version || document.key != *key {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid session draft document identity or version",
            ));
        }
        validate_receipts(key, &document.imported)?;
        validate_receipts(key, &document.receipt_imported)?;
        validate_receipts(key, &document.claimed_imported)?;
        if let Some(handoff) = &document.handoff {
            handoff.validate_for(key)?;
        }
        if document.revision == 0 && (document.handoff.is_none() || !document.is_empty_payload()) {
            return Err(storage(
                ErrorCode::InvalidInput,
                "invalid empty session draft revision",
            ));
        }
        Ok(Some(document))
    }

    /// Revision-fenced transaction. A repeated identical write is idempotent,
    /// including an uncertain directory fsync after rename. Receipts are never
    /// removed by ordinary payload updates or sending/clearing a draft.
    pub fn commit(
        &self,
        key: &SessionKey,
        expected_revision: u64,
        drafts: ConversationDrafts,
        imported: Vec<QueueRecoveryKey>,
    ) -> Result<SessionDraft, BackendError> {
        self.commit_document(key, SessionDraft::new(expected_revision, drafts, imported))
    }

    pub fn commit_document(
        &self,
        key: &SessionKey,
        document: SessionDraft,
    ) -> Result<SessionDraft, BackendError> {
        let expected_revision = document.revision();
        let drafts = document.drafts().clone();
        let imported = document.imported().to_vec();
        self.validate_key(key)?;
        validate_receipts(key, &imported)?;
        validate_receipts(key, document.receipt_imported())?;
        validate_receipts(key, document.claimed_imported())?;
        let path = self.document_path(key);
        let directory = path.parent().expect("session namespace");
        private_directory(directory).map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        let _lock = lock_document(&path.with_extension("lock"))?;
        let (previous, handoff) = self.load_document(key)?.map_or_else(
            || (SessionDraft::default(), None),
            |mut document| {
                let handoff = document.handoff.take();
                (document.into_draft(), handoff)
            },
        );
        let mut receipts = previous.imported().to_vec();
        for receipt in imported {
            if !receipts.contains(&receipt) {
                receipts.push(receipt);
            }
        }
        let mut receipt_imported = previous.receipt_imported().to_vec();
        for receipt in document.receipt_imported() {
            if !receipt_imported.contains(receipt) {
                receipt_imported.push(receipt.clone());
            }
        }
        let mut claimed_imported = previous.claimed_imported().to_vec();
        for receipt in document.claimed_imported() {
            if !claimed_imported.contains(receipt) {
                claimed_imported.push(receipt.clone());
            }
        }
        if previous.revision() != 0
            && previous.drafts() == &drafts
            && previous.imported() == receipts
            && previous.receipt_imported() == receipt_imported
            && previous.claimed_imported() == claimed_imported
        {
            // A previous rename may have committed while its directory fsync
            // failed. Confirm directory durability before exposing success.
            sync_directory(directory).map_err(|error| storage(ErrorCode::WriteFailed, error))?;
            return Ok(previous);
        }
        if previous.revision() != expected_revision {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "session draft changed in another owner",
            ));
        }
        let revision = expected_revision.checked_add(1).ok_or_else(|| {
            BackendError::new(ErrorCode::Closed, "session draft revision exhausted")
        })?;
        let document = Document {
            version: if handoff.is_some() {
                HANDOFF_VERSION
            } else {
                PAYLOAD_VERSION
            },
            key: key.clone(),
            revision,
            drafts: Drafts::from(drafts.clone()),
            imported: receipts.clone(),
            receipt_imported: receipt_imported.clone(),
            claimed_imported: claimed_imported.clone(),
            handoff,
        };
        document.write(&path)?;
        Ok(document.into_draft())
    }

    /// Blocking client-local I/O. Publish first-prompt evidence under the same
    /// lock as composer commits. The composer revision owns editable fields
    /// and queue imports, so a handoff cannot invalidate an admitted edit.
    pub fn retain_workspace_handoff(
        &self,
        handoff: &WorkspaceDraftHandoff,
    ) -> Result<(), BackendError> {
        let key = handoff.destination();
        self.validate_key(key)?;
        handoff.validate_for(key)?;
        let path = self.document_path(key);
        let directory = path.parent().expect("session namespace");
        private_directory(directory).map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        let _lock = lock_document(&path.with_extension("lock"))?;
        let mut document = self.load_document(key)?.unwrap_or_else(|| Document {
            version: HANDOFF_VERSION,
            key: key.clone(),
            revision: 0,
            drafts: Drafts::from(ConversationDrafts::default()),
            imported: Vec::new(),
            receipt_imported: Vec::new(),
            claimed_imported: Vec::new(),
            handoff: None,
        });
        if let Some(retained) = &document.handoff {
            if retained != handoff {
                return Err(storage(
                    ErrorCode::Conflict,
                    "session draft has a different workspace handoff",
                ));
            }
            return sync_directory(directory)
                .map_err(|error| storage(ErrorCode::WriteFailed, error));
        }
        document.version = HANDOFF_VERSION;
        document.handoff = Some(handoff.clone());
        document.write(&path)
    }

    fn validate_key(&self, key: &SessionKey) -> Result<(), BackendError> {
        self.scope
            .validate_session_key(key)
            .map_err(|error| storage(ErrorCode::InvalidInput, error))
    }
    fn document_path(&self, key: &SessionKey) -> PathBuf {
        self.root
            .join(hex_digest(key.workspace.backend.as_str().as_bytes()))
            .join(hex_digest(key.workspace.workspace.as_str().as_bytes()))
            .join(format!("{}.json", hex_digest(key.session.0.as_bytes())))
    }
}

fn validate_receipts(key: &SessionKey, receipts: &[QueueRecoveryKey]) -> Result<(), BackendError> {
    for receipt in receipts {
        if receipt.lease.session != *key
            || receipt.operation.service != receipt.lease.service
            || receipt.lease.service.backend != key.workspace.backend
            || receipt.lease.service.epoch == 0
            || receipt.operation.sequence == 0
            || receipt.lease.generation == 0
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid session draft import receipt",
            ));
        }
    }
    Ok(())
}

enum Operation {
    Load(SessionKey),
    Commit(SessionKey, Box<SessionDraft>),
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    key: SessionKey,
    revision: u64,
    drafts: Drafts,
    imported: Vec<QueueRecoveryKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    receipt_imported: Vec<QueueRecoveryKey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    claimed_imported: Vec<QueueRecoveryKey>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_handoff"
    )]
    handoff: Option<WorkspaceDraftHandoff>,
}
fn present_handoff<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<WorkspaceDraftHandoff>, D::Error> {
    WorkspaceDraftHandoff::deserialize(deserializer).map(Some)
}
impl Document {
    fn is_empty_payload(&self) -> bool {
        self.imported.is_empty()
            && self.receipt_imported.is_empty()
            && self.claimed_imported.is_empty()
            && self.drafts == Drafts::from(ConversationDrafts::default())
    }

    fn into_draft(self) -> SessionDraft {
        SessionDraft::new(self.revision, self.drafts.into(), self.imported)
            .with_receipt_imports(self.receipt_imported)
            .with_claimed_imports(self.claimed_imported)
    }

    fn write(&self, path: &std::path::Path) -> Result<(), BackendError> {
        let bytes =
            serde_json::to_vec(self).map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(storage(
                ErrorCode::Oversized,
                "session draft document is too large",
            ));
        }
        octarium_ui_core::store::private::write_atomic_private(path, &bytes)
            .map_err(|error| storage(ErrorCode::WriteFailed, error))
    }
}
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Drafts {
    prompt: String,
    steer: String,
    follow_up: String,
    prompt_images: Vec<Image>,
    steer_images: Vec<Image>,
    follow_up_images: Vec<Image>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prompt_files: Vec<TextFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    steer_files: Vec<TextFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    follow_up_files: Vec<TextFile>,
}
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TextFile {
    name: String,
    text: String,
}
impl From<PromptFile> for TextFile {
    fn from(file: PromptFile) -> Self {
        Self {
            name: file.name,
            text: file.text.to_string(),
        }
    }
}
impl From<TextFile> for PromptFile {
    fn from(file: TextFile) -> Self {
        Self {
            name: file.name,
            text: file.text.into(),
        }
    }
}
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    mime_type: String,
    data: String,
    display_name: Option<String>,
}
impl From<PromptImage> for Image {
    fn from(image: PromptImage) -> Self {
        Self {
            mime_type: image.mime_type,
            data: image.data.to_string(),
            display_name: image.display_name,
        }
    }
}
impl From<Image> for PromptImage {
    fn from(image: Image) -> Self {
        Self {
            mime_type: image.mime_type,
            data: image.data.into(),
            display_name: image.display_name,
        }
    }
}
impl From<ConversationDrafts> for Drafts {
    fn from(d: ConversationDrafts) -> Self {
        Self {
            prompt: d.prompt,
            steer: d.steer,
            follow_up: d.follow_up,
            prompt_images: d.prompt_images.into_iter().map(Into::into).collect(),
            steer_images: d.steer_images.into_iter().map(Into::into).collect(),
            follow_up_images: d.follow_up_images.into_iter().map(Into::into).collect(),
            prompt_files: d.prompt_files.into_iter().map(Into::into).collect(),
            steer_files: d.steer_files.into_iter().map(Into::into).collect(),
            follow_up_files: d.follow_up_files.into_iter().map(Into::into).collect(),
        }
    }
}
impl From<Drafts> for ConversationDrafts {
    fn from(d: Drafts) -> Self {
        Self {
            prompt: d.prompt,
            steer: d.steer,
            follow_up: d.follow_up,
            prompt_images: d.prompt_images.into_iter().map(Into::into).collect(),
            steer_images: d.steer_images.into_iter().map(Into::into).collect(),
            follow_up_images: d.follow_up_images.into_iter().map(Into::into).collect(),
            prompt_files: d.prompt_files.into_iter().map(Into::into).collect(),
            steer_files: d.steer_files.into_iter().map(Into::into).collect(),
            follow_up_files: d.follow_up_files.into_iter().map(Into::into).collect(),
        }
    }
}
fn storage(code: ErrorCode, error: impl std::fmt::Display) -> BackendError {
    BackendError::new(code, format!("session draft storage: {error}"))
}

#[cfg(test)]
mod tests;

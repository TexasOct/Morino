//! Client-local composer persistence. Never sent to Backend or a wire peer.
use octarium_domain::session::conversation::ConversationDrafts;

use crate::{
    commands::QueueRecoveryKey,
    error::{BackendError, ErrorCode},
    identity::SessionKey,
    requests::RequestHandle,
};

/// One atomic draft document. Import receipts survive clearing/sending payloads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionDraft {
    revision: u64,
    drafts: ConversationDrafts,
    imported: Vec<QueueRecoveryKey>,
    receipt_imported: Vec<QueueRecoveryKey>,
    claimed_imported: Vec<QueueRecoveryKey>,
}

impl SessionDraft {
    pub fn new(revision: u64, drafts: ConversationDrafts, imported: Vec<QueueRecoveryKey>) -> Self {
        Self {
            revision,
            drafts,
            imported,
            receipt_imported: Vec::new(),
            claimed_imported: Vec::new(),
        }
    }
    /// Canonical direct QueueItemReceipt imports, independent of late claim batches.
    pub fn with_receipt_imports(mut self, receipts: Vec<QueueRecoveryKey>) -> Self {
        self.receipt_imported = receipts;
        self
    }
    /// Explicit claim-origin proof; legacy `imported` alone is ambiguous.
    pub fn with_claimed_imports(mut self, receipts: Vec<QueueRecoveryKey>) -> Self {
        self.claimed_imported = receipts;
        self
    }
    pub fn claimed_imported(&self) -> &[QueueRecoveryKey] {
        &self.claimed_imported
    }
    pub fn receipt_imported(&self) -> &[QueueRecoveryKey] {
        &self.receipt_imported
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn drafts(&self) -> &ConversationDrafts {
        &self.drafts
    }
    pub fn imported(&self) -> &[QueueRecoveryKey] {
        &self.imported
    }
}

/// Injected by the client shell, not obtained from the execution Backend.
/// Admission, polling and observer drop must not perform or wait for disk IO.
/// Accepted writes outlive observers. Implementations serialize revision-fenced
/// payload+receipt replacement and retain receipts when payloads are cleared.
pub trait SessionDraftPersistence: Send + Sync {
    /// Commit the complete document. Older/custom ports fail closed rather than
    /// silently dropping the independently owned direct-receipt proof.
    fn commit_document(
        &self,
        key: SessionKey,
        document: SessionDraft,
    ) -> Result<RequestHandle<SessionDraft>, BackendError> {
        if !document.receipt_imported().is_empty() || !document.claimed_imported().is_empty() {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "draft persistence does not support queue receipt imports",
            ));
        }
        self.commit(key, document.revision, document.drafts, document.imported)
    }
    fn load(&self, key: SessionKey) -> Result<RequestHandle<SessionDraft>, BackendError>;
    fn commit(
        &self,
        key: SessionKey,
        expected_revision: u64,
        drafts: ConversationDrafts,
        imported: Vec<QueueRecoveryKey>,
    ) -> Result<RequestHandle<SessionDraft>, BackendError>;
}

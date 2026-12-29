//! Session draft custody: retained native-input drafts, local IO, Open and
//! Send originals, plus the existing-attachment occurrence model.
//!
//! The state machine lives in [`crate::controller::custody::Custody`]; renderer adapters
//! reach it only through the weak [`SessionHandle`].
use std::sync::Arc;

use morino_api::{
    BackendError, BackendHandle, ErrorCode, QueueRecoveryKey, ServiceId, SessionDraftPersistence,
    SessionKey, commands::QueuePayload, snapshots::SessionSnapshot,
};
use morino_domain::session::DraftMode;

use crate::composer::edits::EditAck;
use crate::controller::custody::SessionHandle;

mod attachment_draft;
pub(crate) mod composer;
pub mod outbox;
mod store;
pub use attachment_draft::{
    AttachmentContent, AttachmentSource, AttachmentView, ImportAttachments,
    MAX_COMPOSER_ATTACHMENTS, RemoveAttachment, load_workspace_attachment,
};
pub use composer::{ComposerView, ConfirmedSend, SendIntent};
pub use outbox::{
    LocalDeliveryState, LocalMessageView, PendingLocalQueueItem, next_client_message_id,
};
pub use store::SessionDraftStore;

type PersistenceFactory =
    dyn Fn(&SessionKey) -> Result<Arc<dyn SessionDraftPersistence>, BackendError> + Send;

/// Captured storage policy, unopened until the first real controller owns it.
/// Sending the factory to the worker does not create a resource or observation.
pub struct DraftFactory {
    pub(crate) open: Box<PersistenceFactory>,
}
impl DraftFactory {
    pub fn new(
        open: impl Fn(&SessionKey) -> Result<Arc<dyn SessionDraftPersistence>, BackendError>
        + Send
        + 'static,
    ) -> Self {
        Self {
            open: Box::new(open),
        }
    }
}

/// Draft operations. Each one borrows only the composer custody.
impl SessionHandle {
    fn with_composers<R>(
        &self,
        operation: impl FnOnce(&mut composer::Composers) -> R,
    ) -> Result<R, String> {
        self.with(|owner| operation(&mut owner.composers))
    }

    pub fn observe(&mut self, key: &SessionKey) -> Result<(), BackendError> {
        self.with_composers(|owner| owner.observe(key))
            .map_err(|detail| BackendError::new(ErrorCode::Busy, detail))?
    }

    /// Apply one captured native edit and return its exact proof. Only this
    /// returned `EditAck` lets the composer retire the edit; admission alone
    /// never does. A refusal keeps the edit with its caller for retry.
    pub fn apply_edit(&mut self, ack: EditAck, text: String) -> Result<EditAck, String> {
        self.with_composers(|owner| {
            owner.edit(
                &ack.key,
                ack.slot,
                ack.binding,
                ack.restoration,
                text,
                ack.version,
            )
        })??;
        Ok(ack)
    }

    pub fn fence_context(
        &mut self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
    ) -> bool {
        self.with_composers(|owner| owner.fence_context(snapshot, service))
            .unwrap_or(false)
    }

    pub fn acknowledge_binding(&mut self, key: &SessionKey, binding: u64, restoration: u64) {
        let _ = self.with_composers(|owner| owner.acknowledge_binding(key, binding, restoration));
    }

    pub fn reconcile(
        &mut self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
        pinned: bool,
    ) -> bool {
        self.with_composers(|owner| owner.reconcile(snapshot, service, pinned))
            .unwrap_or(false)
    }

    pub fn import_recovery(
        &mut self,
        key: &QueueRecoveryKey,
        payloads: &[QueuePayload],
        snapshot: &SessionSnapshot,
        late: bool,
    ) -> bool {
        self.with_composers(|owner| owner.import_recovery(key, payloads, snapshot, late))
            .unwrap_or(false)
    }

    pub fn recovery_durable(&self, key: &QueueRecoveryKey) -> bool {
        self.with_composers(|owner| owner.recovery_durable(key))
            .unwrap_or(false)
    }

    pub fn focus(&mut self, backend: &BackendHandle, key: &SessionKey) -> Result<(), String> {
        self.with_composers(|owner| owner.focus(backend, key))?
    }

    pub fn focus_observed(&mut self, service: ServiceId, key: &SessionKey) -> Result<(), String> {
        self.with_composers(|owner| owner.focus_observed(service, key))?
    }

    pub fn composer_view(
        &self,
        snapshot: &SessionSnapshot,
        service: Option<&ServiceId>,
    ) -> ComposerView {
        // The default is explicitly loading, noneditable and nonsendable, not
        // fabricated resource or native adoption authority.
        self.with_composers(|owner| owner.view(snapshot, service))
            .unwrap_or_default()
    }

    pub fn import_attachments(
        &mut self,
        intent: ImportAttachments,
        snapshot: Option<&SessionSnapshot>,
        service: Option<&ServiceId>,
    ) -> Result<(), String> {
        self.with_composers(|owner| owner.import_attachments(intent, snapshot, service))?
    }

    pub fn remove_attachment(&mut self, intent: RemoveAttachment) -> Result<(), String> {
        self.with_composers(|owner| owner.remove_attachment(intent))?
    }

    pub fn send(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        intent: SendIntent,
    ) -> Result<(), String> {
        self.with_composers(|owner| owner.send(backend, snapshot, intent))?
    }

    pub fn select_queue_mode(&mut self, key: &SessionKey, mode: DraftMode) -> Result<(), String> {
        self.with_composers(|owner| owner.select_queue_mode(key, mode))?
    }

    pub fn acknowledge_submission(&mut self, key: &SessionKey, submission: u64) {
        let _ = self.with_composers(|owner| owner.acknowledge_submission(key, submission));
    }

    pub fn feedback(&mut self, key: &SessionKey, message: String) {
        let _ = self.with_composers(|owner| owner.feedback(key, message));
    }

    pub fn local_messages(&self, key: &SessionKey) -> Vec<LocalMessageView> {
        self.with_composers(|owner| owner.local_messages(key))
            .unwrap_or_default()
    }

    pub fn in_flight_follow_up(&self, key: &SessionKey) -> Option<PendingLocalQueueItem> {
        self.with_composers(|owner| owner.in_flight_follow_up(key))
            .ok()
            .flatten()
    }

    pub fn confirm_local_messages(&self, key: &SessionKey, confirmed_ids: &[String]) -> bool {
        self.with_composers(|owner| owner.confirm_local_messages(key, confirmed_ids))
            .unwrap_or(false)
    }

    pub fn retry_local_message(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
        key: &SessionKey,
        local_id: &str,
    ) -> Result<(), String> {
        self.with_composers(|owner| owner.retry_local_message(backend, snapshot, key, local_id))?
    }

    pub fn edit_local_message(&mut self, key: &SessionKey, local_id: &str) -> Result<(), String> {
        self.with_composers(|owner| owner.edit_local_message(key, local_id))?
    }

    pub fn dismiss_local_message(
        &mut self,
        key: &SessionKey,
        local_id: &str,
    ) -> Result<(), String> {
        self.with_composers(|owner| owner.dismiss_local_message(key, local_id))?
    }

    pub fn advance_queued_outbox(
        &mut self,
        backend: &BackendHandle,
        snapshot: &SessionSnapshot,
    ) -> bool {
        self.with_composers(|owner| owner.advance_queued_outbox(backend, snapshot))
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seed_local_message(
        &mut self,
        key: &SessionKey,
        service: ServiceId,
        client_message_id: String,
        text: String,
        images: Vec<morino_domain::session::PromptImage>,
        handle: morino_api::RequestHandle<morino_api::CommandResult>,
        receipt: crate::controller::lifecycle::creation::FirstPromptReceipt,
    ) -> Result<(), String> {
        self.with_composers(|owner| {
            owner.seed_local_message(
                key,
                service,
                client_message_id,
                text,
                images,
                handle,
                receipt,
            )
        })?
    }
}

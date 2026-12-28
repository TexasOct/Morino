//! Per-session optimistic local-message outbox for direct prompts (`PromptMode::Prompt`).
//!
//! Direct prompts leave the composer immediately on submit and enter the
//! transcript as a `LocalMessage` whose `id` never changes across manual retries.
//! `Failed` and `UnknownOutcome` stay attached to the individual message bubble
//! instead of locking the entire session composer; `UnknownOutcome` is never
//! retried automatically.

use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

use morino_api::{CommandResult, RequestHandle, ServiceId, SessionKey};
use morino_domain::session::{PromptFile, PromptImage};
use morino_plugin_sdk::i18n::message::UiText;

use crate::controller::lifecycle::creation::FirstPromptReceipt;

static NEXT_LOCAL_SEQ: AtomicU64 = AtomicU64::new(1);
static PROCESS_NONCE: OnceLock<u128> = OnceLock::new();

/// Allocate a collision-free correlation identifier for an optimistic local message.
pub fn next_client_message_id() -> String {
    let nonce = *PROCESS_NONCE.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    });
    let seq = NEXT_LOCAL_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("local-{nonce:x}-{seq}")
}

/// Current Unix epoch time in milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// Lifecycle state of one optimistic local user message.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalDeliveryState {
    /// Held locally behind an earlier in-flight direct prompt so the daemon's
    /// single unsent prompt slot cannot supersede the predecessor.
    QueuedBehindActive,
    /// Dispatched to the daemon and awaiting `DeliveryReceipt`.
    Sending,
    /// Daemon returned `DeliveryReceipt`; kept visible until the echoed user
    /// message arrives so Pi/Codex never flash blank between receipt and echo.
    DeliveredAwaitingEcho,
    /// Definitive refusal; safe for manual retry, edit, or dismiss.
    Failed(UiText),
    /// Ambiguous outcome or disconnect; never auto-retried. User may explicitly
    /// resend (with a rotated wire correlation ID) or dismiss.
    UnknownOutcome(UiText),
}

impl LocalDeliveryState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::QueuedBehindActive | Self::Sending)
    }

    pub fn is_sending_like(&self) -> bool {
        matches!(
            self,
            Self::QueuedBehindActive | Self::Sending | Self::DeliveredAwaitingEcho
        )
    }

    pub fn is_error_terminal(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::UnknownOutcome(_))
    }

    pub fn error_text(&self) -> Option<&UiText> {
        match self {
            Self::Failed(text) | Self::UnknownOutcome(text) => Some(text),
            _ => None,
        }
    }
}

/// Immutable read projection of one unconfirmed local user message.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalMessageView {
    /// Stable local identity — reused across manual retries so `RowId` never changes.
    pub id: String,
    /// Correlation ID sent on the wire (`Command::PromptWithImages.client_message_id`).
    /// Matches `id` on initial send and `Failed` retry; rotated on `UnknownOutcome` resend.
    pub wire_client_message_id: String,
    pub key: SessionKey,
    pub service: ServiceId,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub files: Vec<PromptFile>,
    pub created_at_ms: u64,
    pub state: LocalDeliveryState,
    /// Count of visible user timeline entries observed when the message was created.
    /// Used only as a legacy fallback when the daemon does not echo `client_message_id`.
    pub baseline_user_count: usize,
}

/// Immutable preview of a local prompt waiting to enter the daemon queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLocalQueueItem {
    pub id: String,
    pub text: String,
    pub image_count: usize,
}

/// Worker-owned mutable outbox entry retaining the original RPC handle.
pub(crate) struct OutboxEntry {
    pub(crate) id: String,
    pub(crate) wire_client_message_id: String,
    pub(crate) key: SessionKey,
    pub(crate) service: ServiceId,
    pub(crate) generation: Option<u64>,
    pub(crate) text: String,
    pub(crate) images: Vec<PromptImage>,
    pub(crate) files: Vec<PromptFile>,
    pub(crate) created_at_ms: u64,
    pub(crate) state: LocalDeliveryState,
    pub(crate) queue_as_follow_up: bool,
    pub(crate) baseline_user_count: usize,
    pub(crate) handle: Option<RequestHandle<CommandResult>>,
    pub(crate) first_prompt_receipt: Option<FirstPromptReceipt>,
}

impl OutboxEntry {
    pub(crate) fn view(&self) -> LocalMessageView {
        LocalMessageView {
            id: self.id.clone(),
            wire_client_message_id: self.wire_client_message_id.clone(),
            key: self.key.clone(),
            service: self.service.clone(),
            text: self.text.clone(),
            images: self.images.clone(),
            files: self.files.clone(),
            created_at_ms: self.created_at_ms,
            state: self.state.clone(),
            baseline_user_count: self.baseline_user_count,
        }
    }
}

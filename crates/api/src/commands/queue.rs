//! Queue recovery, control and item-command payloads.
use octarium_domain::session::prompt::PromptImage;
use serde::{Deserialize, Serialize};

use super::session::PromptMode;
use crate::{
    error::BackendError,
    identity::{QueueItemId, RequestId, RuntimeLease},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueueRecoveryKey {
    pub operation: RequestId,
    pub lease: RuntimeLease,
}

#[derive(Clone, Debug)]
pub struct QueueRecoverySnapshot {
    pub key: QueueRecoveryKey,
    pub payloads: Vec<QueuePayload>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueControlKind {
    ClearQueue,
    StopWork,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QueueItemAction {
    Edit,
    ReplaceText {
        text: String,
    },
    Delete,
    Priority,
    MoveUp,
    MoveDown,
    /// Promote this exact item to the head of the pending queue and dispatch
    /// at the next available boundary: at the next steering boundary for
    /// steering-capable agents while a turn is active, otherwise at the next
    /// settled turn (immediately when idle). Explicitly resumes a paused queue
    /// only under confirmed settings. Never interrupts active work.
    SendNow,
    /// Rebuild the unchanged queue and explicitly authorize known-unsent items
    /// under the current confirmed settings. The target must be its head.
    Resume,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueItemDisposition {
    Applied,
    Recovered,
    Stopped,
}

/// An exact original, including whitespace and duplicate image multiplicity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueuePayload {
    pub text: String,
    pub images: Vec<PromptImage>,
    pub mode: PromptMode,
}

/// Terminal item-operation evidence, retained nondestructively by RequestOutcome.
/// Apply `recovery` once per operation/lease, independently of observer reads.
/// A StopWork takeover shares the operation with its QueueControlReceipt. In
/// that case this item receipt is the canonical recovery batch; do not also
/// restore the Stop receipt's clear payload. A stopped disposition describes
/// takeover, not successful abort: inspect `error` as well.
#[derive(Clone, Debug)]
pub struct QueueItemReceipt {
    pub request: RequestId,
    pub operation: RequestId,
    pub lease: RuntimeLease,
    pub item: QueueItemId,
    pub action: QueueItemAction,
    pub disposition: QueueItemDisposition,
    pub recovery: Vec<QueuePayload>,
    /// Clear/rebuild/lifecycle/abort failure, if any. Refusal before admission
    /// instead completes the command with an ordinary outer BackendError.
    pub error: Option<BackendError>,
}

/// Original queued strings in Pi order; clients own draft restoration.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QueuedText {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
    pub steering_images: Vec<PromptImage>,
    pub follow_up_images: Vec<PromptImage>,
}

/// Which original receipt owns client draft recovery. Observer request IDs can
/// differ from the stable operation even without a queue-item takeover.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueControlRecovery {
    /// `clear` is the control operation's recoverable batch. Import once per
    /// operation/full lease, independently of an abort error.
    ControlClear,
    /// The original QueueItemReceipt owns the canonical batch, including any
    /// never-sent work. Stop observers must not also import their clear payload.
    QueueItem,
}

/// Terminal operation evidence. Inspect each phase: this result can contain errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QueueControlReceipt {
    pub kind: QueueControlKind,
    pub recovery: QueueControlRecovery,
    pub lease: RuntimeLease,
    pub request: RequestId,
    /// First admitted original request, shared by coalesced observers.
    pub operation: RequestId,
    pub clear: Result<QueuedText, BackendError>,
    /// None means no abort was issued or intended. See kind and clear outcome.
    pub abort: Option<Result<(), BackendError>>,
}

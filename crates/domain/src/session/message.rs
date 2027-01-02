use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut, Range},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    activity::{ActivityState, DetachedActivitySnapshot, ToolActivityProjection},
    history::HistoryRaw,
    tool::ToolPresentation,
};

mod coverage;
mod wire_serde;
pub use coverage::PayloadCoverage;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionNotificationLevel {
    Info,
    Warning,
    Error,
    Unknown(String),
}

impl ExtensionNotificationLevel {
    pub fn from_notify_type(value: Option<String>) -> Self {
        let Some(value) = value else {
            return Self::Info;
        };
        if value.eq_ignore_ascii_case("info") {
            Self::Info
        } else if value.eq_ignore_ascii_case("warning") {
            Self::Warning
        } else if value.eq_ignore_ascii_case("error") {
            Self::Error
        } else {
            Self::Unknown(value)
        }
    }
}

/// Adapter-validated informational request facts, not a reply capability or
/// evidence that a historical request is still pending. No operation outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupervisorNotice {
    pub reason: SupervisorNoticeReason,
    pub expects_reply: Option<bool>,
    pub agent: String,
    pub request_body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupervisorNoticeReason {
    Decision,
    Interview,
    Progress,
}

/// Optional, adapter-supplied information for a quiet transcript disclosure.
/// Independent of producer schemas: plain messages need no notice metadata.
/// These are delivered facts, never live execution state or control authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageNotice {
    pub kind: MessageNoticeKind,
    pub summary: Vec<MessageNoticeFact>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageNoticeKind {
    Info,
    Attention,
    LongRunning,
    Result,
    DeliveryFailed,
    DeliveryPartial,
    DeliveryRecovered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageNoticeFact {
    Text(String),
    Duration(std::time::Duration),
    Outcome {
        subject: String,
        outcome: MessageNoticeOutcome,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageNoticeOutcome {
    Completed,
    Failed,
    Paused,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtensionRequest {
    pub id: String,
    pub method: ExtensionMethod,
    pub title: Option<String>,
    pub message: Option<String>,
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub prefill: Option<String>,
    pub timeout_ms: Option<u64>,
    pub raw: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionMethod {
    Select,
    Confirm,
    Input,
    Editor,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MessageDelta {
    /// Adapter annotations accompany the original delta in source order.
    Batch(Vec<MessageDelta>),
    ToolPresentations(BTreeMap<String, ToolPresentation>),
    Text {
        index: usize,
        delta: String,
    },
    Thinking {
        index: usize,
        delta: String,
    },
    TextEnd {
        index: usize,
        content: String,
    },
    ThinkingEnd {
        index: usize,
        content: String,
    },
    ToolStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolArguments {
        index: usize,
        delta: String,
    },
    ToolEnd {
        index: usize,
        block: ContentBlock,
    },
    Unknown {
        /// Source-assigned slot, if validated by the adapter. Otherwise append
        /// after the current highest slot without inspecting opaque evidence.
        index: Option<usize>,
        raw: Value,
    },
}

impl MessageDelta {
    /// Retained payload bytes for admission and bounded pending-event accounting.
    /// Presentation-only metadata is counted by entry, not decoded heap.
    pub fn payload_bytes(&self) -> usize {
        match self {
            Self::Batch(deltas) => deltas
                .iter()
                .map(Self::payload_bytes)
                .fold(0, usize::saturating_add),
            Self::ToolPresentations(presentations) => presentations.len().saturating_mul(64),
            Self::Text { delta, .. }
            | Self::Thinking { delta, .. }
            | Self::ToolArguments { delta, .. } => delta.len(),
            Self::TextEnd { content, .. } | Self::ThinkingEnd { content, .. } => content.len(),
            Self::ToolStart { id, name, .. } => id.len().saturating_add(name.len()),
            Self::ToolEnd { block, .. } => block.payload_bytes(),
            Self::Unknown { raw, .. } => raw.to_string().len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageVisibility {
    Visible,
    Hidden,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageRole {
    System,
    User,
    Assistant,
    ToolResult,
    BashExecution,
    Custom(String),
    BranchSummary,
    CompactionSummary,
    Unknown(String),
}

impl MessageRole {
    pub fn label(&self) -> &str {
        match self {
            Self::System => "System",
            Self::User => "You",
            Self::Assistant => "Pi",
            Self::ToolResult => "Tool result",
            Self::BashExecution => "Bash",
            Self::Custom(name) => name,
            Self::BranchSummary => "Branch summary",
            Self::CompactionSummary => "Compaction summary",
            Self::Unknown(name) => name,
        }
    }
}

pub type ContentBlock = MessageBlock<String>;

/// Block shape shared by canonical messages and sparse streaming drafts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MessageBlock<T = String> {
    Text(T),
    Thinking(T),
    ToolCall {
        id: String,
        name: String,
        arguments: HistoryRaw,
        argument_buffer: T,
    },
    Image {
        mime_type: Option<String>,
        /// The base64 payload exactly as Pi sent it. Presentation decodes it
        /// once per source revision while preparing the row; the domain keeps
        /// the wire value so a malformed payload stays distinguishable from an
        /// absent one.
        data: Option<String>,
    },
    Unknown(HistoryRaw),
}

impl ContentBlock {
    /// Retained payload bytes for admission and bounded pending-event accounting.
    pub fn payload_bytes(&self) -> usize {
        self.payload_bytes_with(String::len)
    }
}

impl<T> MessageBlock<T> {
    pub(super) fn payload_bytes_with(&self, text_len: impl Fn(&T) -> usize) -> usize {
        match self {
            Self::Text(text) | Self::Thinking(text) => text_len(text),
            Self::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            } => id
                .len()
                .saturating_add(name.len())
                .saturating_add(arguments.json_len())
                .saturating_add(text_len(argument_buffer)),
            Self::Image { mime_type, data } => data
                .as_ref()
                .map_or(0, String::len)
                .saturating_add(mime_type.as_ref().map_or(0, String::len)),
            Self::Unknown(value) => value.json_len(),
        }
    }

    pub fn map_text<U>(self, map: impl FnOnce(T) -> U) -> MessageBlock<U> {
        match self {
            Self::Text(text) => MessageBlock::Text(map(text)),
            Self::Thinking(text) => MessageBlock::Thinking(map(text)),
            Self::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            } => MessageBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer: map(argument_buffer),
            },
            Self::Image { mime_type, data } => MessageBlock::Image { mime_type, data },
            Self::Unknown(value) => MessageBlock::Unknown(value),
        }
    }
}

/// Producer-reported wall-clock instant at which the message was created,
/// Unix epoch milliseconds. Distinct from local observation order and from the
/// saved entry's append timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MessageTimestamp(u64);

impl MessageTimestamp {
    pub const fn from_millis(milliseconds: u64) -> Self {
        Self(milliseconds)
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }
}

/// Producer-reported monotonic elapsed time for one operation, never an
/// interval inferred from message timestamps or a whole-turn duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageDuration {
    ToolExecution(std::time::Duration),
    Response(std::time::Duration),
}

/// Source-validated boundary of the context being compacted. Equal summary
/// prose alone cannot identify an operation across live/history observations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionBoundary {
    pub first_kept_entry_id: String,
    pub tokens_before: u64,
}

/// How a saved message may replace a live projection. Native record tags are
/// interpreted by the source adapter, never by the generic conversation reducer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryReconciliation {
    /// Ordinary messages require complete original-source equality.
    #[default]
    ExactSource,
    /// The adapter proved that a saved wrapper changes the original envelope;
    /// the reducer may compare the existing normalized semantic fields instead.
    NormalizedContent,
}

/// An immutable message version shared by history, snapshots and presentation.
/// Mutating a cloned message isolates that version through copy-on-write.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NormalizedMessage(Arc<MessageData>);

impl PartialEq for NormalizedMessage {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MessageData {
    /// Stable committed source entry identity, assigned by the source adapter.
    pub source_entry_id: Option<String>,
    /// Opaque adapter identity shared by previews and the final message. This
    /// identifies a producer message, not its mutable content or committed row.
    /// It must be scoped to the source conversation/item, never reused for a
    /// different message across runtime attachments of the same conversation.
    pub producer_message_id: Option<String>,
    /// First local observation, shared with hook and tool starts. Display-only;
    /// never a producer timestamp or canonical history position.
    pub observation_sequence: Option<u64>,
    /// First appearance of sparse content slots within this message.
    #[serde(with = "crate::numeric_map")]
    pub block_sequences: BTreeMap<usize, u64>,
    pub model_identity: Option<(String, Option<String>)>,
    /// Source-reported creation instant; absent when the producer omitted it or
    /// sent a value that is not a nonnegative safe integer.
    #[serde(rename = "reported_at_ms")]
    pub reported_at: Option<MessageTimestamp>,
    pub reported_duration: Option<MessageDuration>,
    /// Adapter-normalized prompt context occupancy from this message's usage.
    pub context_tokens: Option<u64>,
    pub compaction_boundary: Option<CompactionBoundary>,
    pub role: MessageRole,
    /// Source-reported lifecycle; absence is unknown, never inferred from role.
    pub state: Option<ActivityState>,
    /// Source-declared context/annotation, not a conversational action boundary.
    pub annotation: bool,
    /// Whether normalized text represents real user content eligible for a
    /// first-turn title, rather than an adapter's summary/fallback projection.
    pub title_eligible: bool,
    pub history_reconciliation: HistoryReconciliation,
    pub visibility: MessageVisibility,
    pub blocks: Vec<ContentBlock>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    pub tool_presentations: BTreeMap<String, ToolPresentation>,
    pub result_presentation: Option<ToolPresentation>,
    /// Adapter-validated original text-block offsets, never execution receipts.
    #[serde(with = "wire_serde::execution_ranges")]
    pub execution_ranges: BTreeMap<usize, Vec<Range<usize>>>,
    pub is_error: bool,
    /// Explicit terminal failure marker for an adapter that cannot recover
    /// its body. Kept local to the reducer; this is not a canonical receipt.
    #[serde(skip)]
    pub terminal_body_unavailable: bool,
    pub stop_reason: Option<String>,
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_notice: Option<SupervisorNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<MessageNotice>,
    pub custom_type: Option<String>,
    pub details: Option<HistoryRaw>,
    pub raw: HistoryRaw,
    /// Client-owned display command that produced this prompt, e.g. `/compact`.
    /// Presentation keeps it as ordinary message text; provider content and
    /// `raw` never include it.
    pub command: Option<String>,
    /// Client-assigned correlation identifier for optimistic local messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_message_id: Option<String>,
    /// Source-adapter proof; opaque JSON is never reinterpreted by consumers.
    pub coverage: PayloadCoverage,
    pub detached_tool: Option<ToolActivityProjection>,
    pub detached_custom: Option<Vec<DetachedActivitySnapshot>>,
}

impl Deref for NormalizedMessage {
    type Target = MessageData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for NormalizedMessage {
    fn deref_mut(&mut self) -> &mut Self::Target {
        #[cfg(test)]
        if Arc::strong_count(&self.0) > 1 {
            MESSAGE_BODY_COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Arc::make_mut(&mut self.0)
    }
}

/// Test-only count of payload copies forced by a write through a shared handle.
#[cfg(test)]
static MESSAGE_BODY_COPIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Copies observed so far; ordering is not part of the contract.
#[cfg(test)]
pub(crate) fn message_body_copies() -> usize {
    MESSAGE_BODY_COPIES.load(std::sync::atomic::Ordering::Relaxed)
}

impl NormalizedMessage {
    /// Shared hold count of the payload. Used by ordering tests to prove an
    /// unchanged order never copies a body that a snapshot also holds.
    #[cfg(test)]
    pub(crate) fn payload_refs(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Whether both handles address the same payload allocation.
    #[cfg(test)]
    pub(crate) fn shares_payload_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Retained payload bytes across the normalized blocks.
    pub fn payload_bytes(&self) -> usize {
        self.blocks
            .iter()
            .map(ContentBlock::payload_bytes)
            .fold(0, usize::saturating_add)
    }

    /// Estimated resident bytes including normalized blocks and retained raw/details.
    pub fn retained_bytes(&self) -> usize {
        self.payload_bytes()
            .saturating_add(self.raw.resident_bytes())
            .saturating_add(self.details.as_ref().map_or(0, HistoryRaw::resident_bytes))
    }

    pub fn new(role: MessageRole, blocks: Vec<ContentBlock>, raw: Value) -> Self {
        Self(Arc::new(MessageData {
            source_entry_id: None,
            producer_message_id: None,
            observation_sequence: None,
            block_sequences: Default::default(),
            model_identity: None,
            reported_at: None,
            reported_duration: None,
            context_tokens: None,
            compaction_boundary: None,
            // Typed callers supply actual content; adapters opt out for fallback
            // text that did not originate in the source's user-content channel.
            title_eligible: role == MessageRole::User,
            history_reconciliation: HistoryReconciliation::ExactSource,
            role,
            state: None,
            annotation: false,
            visibility: MessageVisibility::Visible,
            blocks,
            tool_call_id: None,
            tool_name: None,
            tool_presentations: Default::default(),
            result_presentation: None,
            execution_ranges: Default::default(),
            is_error: false,
            terminal_body_unavailable: false,
            stop_reason: None,
            error_message: None,
            supervisor_notice: None,
            notice: None,
            custom_type: None,
            details: None,
            raw: raw.into(),
            command: None,
            client_message_id: None,
            coverage: PayloadCoverage::default(),
            detached_tool: None,
            detached_custom: None,
        }))
    }

    pub fn content_blocks(&self) -> &[ContentBlock] {
        &self.blocks
    }

    pub fn was_aborted(&self) -> bool {
        self.stop_reason.as_deref() == Some("aborted")
    }

    pub fn failure_message(&self) -> Option<&str> {
        self.error_message
            .as_deref()
            .filter(|message| !message.trim().is_empty())
    }

    pub fn was_failed(&self) -> bool {
        !self.was_aborted()
            && (self.is_error
                || self.stop_reason.as_deref() == Some("error")
                || self.failure_message().is_some())
    }

    pub fn plain_text(&self) -> String {
        let mut parts = Vec::new();
        for block in &self.blocks {
            match block {
                ContentBlock::Text(text) => parts.push(text.clone()),
                ContentBlock::Thinking(text) => parts.push(format!("Thinking: {text}")),
                ContentBlock::ToolCall { name, .. } => parts.push(format!("Tool: {name}")),
                ContentBlock::Image { .. } => parts.push("[image]".into()),
                ContentBlock::Unknown(_) => parts.push("[unknown content]".into()),
            }
        }
        parts.join("\n")
    }
}

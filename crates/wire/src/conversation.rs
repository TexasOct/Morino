//! Owned mirrors for conversation, transcript, history and activity payloads.
//!
//! These types define the wire vocabulary independently of the domain. Raw
//! producer JSON stays a [`serde_json::Value`], while clocks are represented as
//! bounded elapsed/remaining milliseconds relative to the encoding instant.

use std::{collections::BTreeMap, time::Instant};

use octarium_domain::session::{
    activity as domain_activity, conversation as domain_conversation, history as domain_history,
};
use serde::{Deserialize, Serialize};

use self::subagents::{WireRetainedObservation, WireSessionLiveness, WireSubagentSnapshot};
use crate::{
    clock::{WireElapsedMs, WireRemainingMs},
    error::WireBackendError,
};

mod history_page;
pub(crate) use history_page::BorrowedSessionHistoryPage;
pub use history_page::{FEATURE_HISTORY_PAGE_STRICT_ANCHOR, WireSessionHistoryPage};
mod history_preview;
pub use history_preview::{
    WireRecordedHistorySelection, WireSessionHistoryPreview, WireSessionHistoryPreviewSource,
};
mod patch;
pub mod subagents;
pub use patch::{
    WireConversationFieldUpdate, WireConversationFieldsUpdate, WireConversationPatch,
    WireTimelineAnchor, WireTimelineAppend, WireTimelineAppendEntry, WireTimelineEntryIdentity,
    WireTimelinePatch, WireTimelineSnapshot,
};

/// An image attached to a prompt, steer or follow-up draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePromptImage {
    pub mime_type: String,
    /// Base64 payload exactly as the client supplied it.
    pub data: String,
    pub display_name: Option<String>,
}

impl From<&octarium_domain::session::PromptImage> for WirePromptImage {
    fn from(value: &octarium_domain::session::PromptImage) -> Self {
        Self {
            mime_type: value.mime_type.clone(),
            data: value.data.to_string(),
            display_name: value.display_name.clone(),
        }
    }
}

impl From<WirePromptImage> for octarium_domain::session::PromptImage {
    fn from(value: WirePromptImage) -> Self {
        Self {
            mime_type: value.mime_type,
            data: value.data.into(),
            display_name: value.display_name,
        }
    }
}

pub(crate) use octarium_domain::session::activity::ActivityItem as WireActivityItem;
pub(crate) use octarium_domain::session::conversation::ConversationPhase as WireConversationPhase;
pub(crate) use octarium_domain::session::conversation::ExtensionWidgetState as WireExtensionWidgetState;
pub(crate) use octarium_domain::session::conversation::TimelineItem as WireTimelineItem;
pub(crate) use octarium_domain::session::history::CanonicalEntryKind as WireCanonicalEntryKind;
pub(crate) use octarium_domain::session::hook::HookObservation as WireHookObservation;
pub(crate) use octarium_domain::session::hook::HookRetention as WireHookRetention;
pub(crate) use octarium_domain::session::message::{
    ExtensionRequest as WireExtensionRequest, NormalizedMessage as WireNormalizedMessage,
};
pub(crate) use octarium_domain::session::projection::{
    StreamingMessage as WireStreamingMessage, WorkCompletion as WireWorkCompletion,
};
pub(crate) use octarium_domain::session::provenance::{
    StreamEpoch as WireStreamEpoch, TranscriptSnapshot as WireTranscriptSnapshot,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireActivityTiming {
    Running { elapsed_ms: WireElapsedMs },
    Completed { elapsed_ms: WireElapsedMs },
    Reported { elapsed_ms: WireElapsedMs },
}

impl From<&domain_activity::ActivityTiming> for WireActivityTiming {
    fn from(value: &domain_activity::ActivityTiming) -> Self {
        match value {
            domain_activity::ActivityTiming::Running { started_at } => Self::Running {
                elapsed_ms: WireElapsedMs::elapsed_since(*started_at, Instant::now()),
            },
            domain_activity::ActivityTiming::Completed { elapsed } => Self::Completed {
                elapsed_ms: WireElapsedMs::saturating(*elapsed),
            },
            domain_activity::ActivityTiming::Reported { elapsed } => Self::Reported {
                elapsed_ms: WireElapsedMs::saturating(*elapsed),
            },
        }
    }
}

impl WireActivityTiming {
    pub fn to_domain(
        &self,
        now: Instant,
    ) -> Result<domain_activity::ActivityTiming, WireBackendError> {
        Ok(match self {
            Self::Running { elapsed_ms } => domain_activity::ActivityTiming::Running {
                started_at: elapsed_ms.started_at(now)?,
            },
            Self::Completed { elapsed_ms } => domain_activity::ActivityTiming::Completed {
                elapsed: elapsed_ms.duration(),
            },
            Self::Reported { elapsed_ms } => domain_activity::ActivityTiming::Reported {
                elapsed: elapsed_ms.duration(),
            },
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservedToolTiming {
    pub tool_name: String,
    pub timing: WireActivityTiming,
}

impl WireObservedToolTiming {
    pub fn to_domain(
        &self,
        now: Instant,
    ) -> Result<domain_activity::ObservedToolTiming, WireBackendError> {
        Ok(domain_activity::ObservedToolTiming {
            tool_name: self.tool_name.clone(),
            timing: self.timing.to_domain(now)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionLivenessSnapshot {
    pub active: bool,
    pub subagents_registered: bool,
}

impl From<&WireSessionLivenessSnapshot> for WireSessionLiveness {
    fn from(value: &WireSessionLivenessSnapshot) -> Self {
        Self {
            active: value.active,
            subagents_registered: value.subagents_registered,
        }
    }
}

impl From<&WireSessionLiveness> for WireSessionLivenessSnapshot {
    fn from(value: &WireSessionLiveness) -> Self {
        Self {
            active: value.active,
            subagents_registered: value.subagents_registered,
        }
    }
}

pub(crate) use octarium_domain::session::plan::SessionPlan as WireSessionPlan;
pub(crate) use octarium_domain::session::usage::UsageSnapshot as WireUsageSnapshot;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireConversationDrafts {
    pub prompt: String,
    pub steer: String,
    pub follow_up: String,
    pub prompt_images: Vec<WirePromptImage>,
    pub steer_images: Vec<WirePromptImage>,
    pub follow_up_images: Vec<WirePromptImage>,
}

impl From<&domain_conversation::ConversationDrafts> for WireConversationDrafts {
    fn from(value: &domain_conversation::ConversationDrafts) -> Self {
        Self {
            prompt: value.prompt.clone(),
            steer: value.steer.clone(),
            follow_up: value.follow_up.clone(),
            prompt_images: value.prompt_images.iter().map(Into::into).collect(),
            steer_images: value.steer_images.iter().map(Into::into).collect(),
            follow_up_images: value.follow_up_images.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireConversationDrafts> for domain_conversation::ConversationDrafts {
    fn from(value: WireConversationDrafts) -> Self {
        Self {
            prompt: value.prompt,
            steer: value.steer,
            follow_up: value.follow_up,
            prompt_images: value.prompt_images.into_iter().map(Into::into).collect(),
            steer_images: value.steer_images.into_iter().map(Into::into).collect(),
            follow_up_images: value.follow_up_images.into_iter().map(Into::into).collect(),
            // Text-file drafts are client-local. Only frozen prompt text crosses Wire.
            ..Default::default()
        }
    }
}

/// Authoritative conversation projection, excluding unsubmitted drafts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireConversationSnapshot {
    pub work_completion: Option<WireWorkCompletion>,
    pub timeline: Vec<WireTimelineItem>,
    pub timeline_sequences: Vec<Option<u64>>,
    pub suspended_streams: Vec<WireStreamingMessage>,
    pub hook_retention: Option<WireHookRetention>,
    pub plan: Option<WireSessionPlan>,
    pub work_elapsed_ms: Option<WireElapsedMs>,
    pub streaming: Option<WireStreamingMessage>,
    pub streaming_hidden: bool,
    pub steering_queue: Vec<String>,
    pub follow_up_queue: Vec<String>,
    pub activities: BTreeMap<String, WireActivityItem>,
    pub tool_timings: BTreeMap<String, WireObservedToolTiming>,
    pub pending_extension_request: Option<WireExtensionRequest>,
    pub extension_deadline_remaining_ms: Option<WireRemainingMs>,
    pub extension_statuses: BTreeMap<String, String>,
    pub extension_widgets: BTreeMap<String, WireExtensionWidgetState>,
    pub subagents: Option<WireSubagentSnapshot>,
    pub subagent_observation: WireRetainedObservation,
    pub subagent_protocol_error: Option<String>,
    pub session_liveness: Option<WireSessionLiveness>,
    pub subagent_status_uncertain: bool,
    pub extension_title: Option<String>,
    pub phase: WireConversationPhase,
    pub last_entry_id: Option<String>,
    pub leaf_id: Option<String>,
    pub current_provider: Option<String>,
    pub current_model: Option<String>,
    pub current_thinking_level: Option<String>,
    pub context_tokens: Option<u64>,
    pub usage: Option<WireUsageSnapshot>,
    pub history_entries: Vec<WireEntryMetadata>,
    pub hidden_history_entries: Vec<domain_history::HistoryRaw>,
    pub hidden_live_messages: Vec<WireNormalizedMessage>,
    pub pending_appended_entries: Vec<WireSessionEntry>,
    pub pending_history_updates: Vec<WireSessionEntry>,
    #[serde(default)]
    pub durable_view: octarium_domain::HistoryView,
    #[serde(default)]
    pub live_revision: octarium_domain::LiveRevision,
    pub observation_watermark: u64,
}

impl TryFrom<&octarium_domain::session::projection::ConversationSnapshot>
    for WireConversationSnapshot
{
    type Error = WireBackendError;

    fn try_from(
        value: &octarium_domain::session::projection::ConversationSnapshot,
    ) -> Result<Self, Self::Error> {
        let now = Instant::now();
        Ok(Self {
            timeline: value.timeline.clone(),
            work_completion: value.work_completion,
            timeline_sequences: value.timeline_sequences.clone(),
            suspended_streams: value.suspended_streams.clone(),
            hook_retention: value.hook_retention.clone(),
            plan: value.plan.clone(),
            work_elapsed_ms: value
                .work_started_at
                .map(|started_at| WireElapsedMs::elapsed_since(started_at, now)),
            streaming: value.streaming.clone(),
            streaming_hidden: value.streaming_hidden,
            steering_queue: value.steering_queue.clone(),
            follow_up_queue: value.follow_up_queue.clone(),
            activities: value.activities.clone(),
            tool_timings: value
                .tool_timings
                .iter()
                .map(|(key, timing)| {
                    (
                        key.clone(),
                        WireObservedToolTiming {
                            tool_name: timing.tool_name.clone(),
                            timing: (&timing.timing).into(),
                        },
                    )
                })
                .collect(),
            pending_extension_request: value.pending_extension_request.clone(),
            extension_deadline_remaining_ms: value
                .pending_extension_deadline
                .map(|deadline| WireRemainingMs::until(deadline, now)),
            extension_statuses: value.extension_statuses.clone(),
            extension_widgets: value
                .extension_widgets
                .iter()
                .map(|(key, widget)| (key.clone(), widget.clone()))
                .collect(),
            subagents: value.subagents.as_ref().map(Into::into),
            subagent_observation: (&value.subagent_observation).into(),
            subagent_protocol_error: value.subagent_protocol_error.clone(),
            session_liveness: value.session_liveness.as_ref().map(Into::into),
            subagent_status_uncertain: value.subagent_status_uncertain,
            extension_title: value.extension_title.clone(),
            phase: value.phase.clone(),
            last_entry_id: value.last_entry_id.clone(),
            leaf_id: value.leaf_id.clone(),
            current_provider: value.current_provider.clone(),
            current_model: value.current_model.clone(),
            current_thinking_level: value.current_thinking_level.clone(),
            context_tokens: value.context_tokens,
            usage: value.usage.clone(),
            history_entries: value
                .history_entries
                .iter()
                .map(WireEntryMetadata::from)
                .collect(),
            hidden_history_entries: value.hidden_history_entries.to_vec(),
            hidden_live_messages: value.hidden_live_messages.clone(),
            pending_appended_entries: value
                .pending_appended_entries
                .iter()
                .map(Into::into)
                .collect(),
            pending_history_updates: value
                .pending_history_updates
                .iter()
                .map(Into::into)
                .collect(),
            durable_view: value.durable_view.clone(),
            live_revision: value.live_revision,
            observation_watermark: value.observation_watermark,
        })
    }
}

impl TryFrom<WireConversationSnapshot>
    for octarium_domain::session::projection::ConversationSnapshot
{
    type Error = WireBackendError;

    fn try_from(value: WireConversationSnapshot) -> Result<Self, Self::Error> {
        let now = Instant::now();
        Ok(Self {
            timeline: value.timeline,
            work_completion: value.work_completion,
            timeline_sequences: value.timeline_sequences,
            suspended_streams: value.suspended_streams,
            hook_retention: value.hook_retention,
            plan: value.plan,
            work_started_at: value
                .work_elapsed_ms
                .map(|elapsed| elapsed.started_at(now))
                .transpose()?,
            streaming: value.streaming,
            streaming_hidden: value.streaming_hidden,
            steering_queue: value.steering_queue,
            follow_up_queue: value.follow_up_queue,
            activities: value.activities,
            tool_timings: value
                .tool_timings
                .into_iter()
                .map(|(key, timing)| Ok((key, timing.to_domain(now)?)))
                .collect::<Result<_, WireBackendError>>()?,
            pending_extension_request: value.pending_extension_request,
            pending_extension_deadline: value
                .extension_deadline_remaining_ms
                .map(|remaining| remaining.deadline(now))
                .transpose()?,
            extension_statuses: value.extension_statuses,
            extension_widgets: value.extension_widgets,
            subagents: value.subagents.map(Into::into),
            subagent_observation: (&value.subagent_observation).into(),
            subagent_protocol_error: value.subagent_protocol_error,
            session_liveness: value.session_liveness.as_ref().map(Into::into),
            subagent_status_uncertain: value.subagent_status_uncertain,
            extension_title: value.extension_title,
            phase: value.phase,
            last_entry_id: value.last_entry_id,
            leaf_id: value.leaf_id,
            current_provider: value.current_provider,
            current_model: value.current_model,
            current_thinking_level: value.current_thinking_level,
            context_tokens: value.context_tokens,
            usage: value.usage,
            history_entries: value.history_entries.into_iter().map(Into::into).collect(),
            hidden_history_entries: value.hidden_history_entries.into(),
            hidden_live_messages: value.hidden_live_messages,
            pending_appended_entries: value
                .pending_appended_entries
                .into_iter()
                .map(Into::into)
                .collect(),
            pending_history_updates: value
                .pending_history_updates
                .into_iter()
                .map(Into::into)
                .collect(),
            durable_view: value.durable_view,
            live_revision: value.live_revision,
            observation_watermark: value.observation_watermark,
        })
    }
}

/// Metadata of one original session entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireEntryMetadata {
    pub id: Option<String>,
    pub parent_id: Option<String>,
    pub timestamp: Option<String>,
    pub raw: domain_history::HistoryRaw,
    /// Advisory to API clients; the store/service remain the authority.
    #[serde(default)]
    pub canonical_kind: WireCanonicalEntryKind,
}

impl From<&domain_history::EntryMeta> for WireEntryMetadata {
    fn from(value: &domain_history::EntryMeta) -> Self {
        Self {
            id: value.id.clone(),
            parent_id: value.parent_id.clone(),
            timestamp: value.timestamp.clone(),
            raw: value.raw.clone(),
            canonical_kind: value.canonical_kind,
        }
    }
}

impl From<WireEntryMetadata> for domain_history::EntryMeta {
    fn from(value: WireEntryMetadata) -> Self {
        let mut meta =
            domain_history::EntryMeta::new(value.id, value.parent_id, value.timestamp, value.raw);
        meta.canonical_kind = value.canonical_kind;
        meta
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireSessionEntry {
    pub meta: WireEntryMetadata,
    pub kind: WireSessionEntryKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WireSessionEntryKind {
    Message(WireNormalizedMessage),
    ModelChange {
        provider: Option<String>,
        model_id: Option<String>,
    },
    ThinkingLevelChange {
        level: Option<String>,
    },
    Usage,
    ContextMetadata,
    CustomState {
        custom_type: Option<String>,
    },
    CustomMessage(WireNormalizedMessage),
    Label,
    SessionInfo {
        name: Option<String>,
    },
    BranchSummary(WireNormalizedMessage),
    Compaction(WireNormalizedMessage),
    CompactionMarker,
    SessionHeader,
    Unknown {
        entry_type: Option<String>,
    },
}

impl From<&domain_history::SessionEntry> for WireSessionEntry {
    fn from(value: &domain_history::SessionEntry) -> Self {
        Self {
            meta: (&value.meta).into(),
            kind: (&value.kind).into(),
        }
    }
}

impl From<WireSessionEntry> for domain_history::SessionEntry {
    fn from(value: WireSessionEntry) -> Self {
        Self {
            meta: value.meta.into(),
            kind: value.kind.into(),
        }
    }
}

impl From<&domain_history::SessionEntryKind> for WireSessionEntryKind {
    fn from(value: &domain_history::SessionEntryKind) -> Self {
        match value {
            domain_history::SessionEntryKind::Message(message) => Self::Message(message.clone()),
            domain_history::SessionEntryKind::ModelChange { provider, model_id } => {
                Self::ModelChange {
                    provider: provider.clone(),
                    model_id: model_id.clone(),
                }
            }
            domain_history::SessionEntryKind::ThinkingLevelChange { level } => {
                Self::ThinkingLevelChange {
                    level: level.clone(),
                }
            }
            domain_history::SessionEntryKind::Usage => Self::Usage,
            domain_history::SessionEntryKind::ContextMetadata => Self::ContextMetadata,
            domain_history::SessionEntryKind::CustomState { custom_type } => Self::CustomState {
                custom_type: custom_type.clone(),
            },
            domain_history::SessionEntryKind::CustomMessage(message) => {
                Self::CustomMessage(message.clone())
            }
            domain_history::SessionEntryKind::Label => Self::Label,
            domain_history::SessionEntryKind::SessionInfo { name } => {
                Self::SessionInfo { name: name.clone() }
            }
            domain_history::SessionEntryKind::BranchSummary(message) => {
                Self::BranchSummary(message.clone())
            }
            domain_history::SessionEntryKind::Compaction(message) => {
                Self::Compaction(message.clone())
            }
            domain_history::SessionEntryKind::CompactionMarker => Self::CompactionMarker,
            domain_history::SessionEntryKind::SessionHeader => Self::SessionHeader,
            domain_history::SessionEntryKind::Unknown { entry_type } => Self::Unknown {
                entry_type: entry_type.clone(),
            },
        }
    }
}

impl From<WireSessionEntryKind> for domain_history::SessionEntryKind {
    fn from(value: WireSessionEntryKind) -> Self {
        match value {
            WireSessionEntryKind::Message(message) => Self::Message(message),
            WireSessionEntryKind::ModelChange { provider, model_id } => {
                Self::ModelChange { provider, model_id }
            }
            WireSessionEntryKind::ThinkingLevelChange { level } => {
                Self::ThinkingLevelChange { level }
            }
            WireSessionEntryKind::Usage => Self::Usage,
            WireSessionEntryKind::ContextMetadata => Self::ContextMetadata,
            WireSessionEntryKind::CustomState { custom_type } => Self::CustomState { custom_type },
            WireSessionEntryKind::CustomMessage(message) => Self::CustomMessage(message),
            WireSessionEntryKind::Label => Self::Label,
            WireSessionEntryKind::SessionInfo { name } => Self::SessionInfo { name },
            WireSessionEntryKind::BranchSummary(message) => Self::BranchSummary(message),
            WireSessionEntryKind::Compaction(message) => Self::Compaction(message),
            WireSessionEntryKind::CompactionMarker => Self::CompactionMarker,
            WireSessionEntryKind::SessionHeader => Self::SessionHeader,
            WireSessionEntryKind::Unknown { entry_type } => Self::Unknown { entry_type },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireHistoryBatch {
    pub entries: Vec<WireSessionEntry>,
    pub leaf_id: Option<String>,
    pub usage: Option<WireUsageSnapshot>,
    pub hooks: Vec<WireHookObservation>,
    pub hook_retention: Option<WireHookRetention>,
}

impl From<&domain_history::HistoryBatch> for WireHistoryBatch {
    fn from(value: &domain_history::HistoryBatch) -> Self {
        Self {
            entries: value.entries.iter().map(Into::into).collect(),
            leaf_id: value.leaf_id.clone(),
            usage: value.usage.clone(),
            hooks: value.hooks.clone(),
            hook_retention: value.hook_retention.clone(),
        }
    }
}

impl From<WireHistoryBatch> for domain_history::HistoryBatch {
    fn from(value: WireHistoryBatch) -> Self {
        Self {
            entries: value.entries.into_iter().map(Into::into).collect(),
            leaf_id: value.leaf_id,
            usage: value.usage,
            hooks: value.hooks,
            hook_retention: value.hook_retention,
        }
    }
}

#[derive(Serialize)]
struct BorrowedEntryMetadata<'a> {
    id: Option<&'a str>,
    parent_id: Option<&'a str>,
    timestamp: Option<&'a str>,
    raw: &'a domain_history::HistoryRaw,
    canonical_kind: &'a WireCanonicalEntryKind,
}

impl<'a> From<&'a domain_history::EntryMeta> for BorrowedEntryMetadata<'a> {
    fn from(value: &'a domain_history::EntryMeta) -> Self {
        Self {
            id: value.id.as_deref(),
            parent_id: value.parent_id.as_deref(),
            timestamp: value.timestamp.as_deref(),
            raw: &value.raw,
            canonical_kind: &value.canonical_kind,
        }
    }
}

#[derive(Serialize)]
struct BorrowedSessionEntry<'a> {
    meta: BorrowedEntryMetadata<'a>,
    kind: BorrowedSessionEntryKind<'a>,
}

impl<'a> From<&'a domain_history::SessionEntry> for BorrowedSessionEntry<'a> {
    fn from(value: &'a domain_history::SessionEntry) -> Self {
        Self {
            meta: (&value.meta).into(),
            kind: (&value.kind).into(),
        }
    }
}

#[derive(Serialize)]
enum BorrowedSessionEntryKind<'a> {
    Message(&'a WireNormalizedMessage),
    ModelChange {
        provider: Option<&'a str>,
        model_id: Option<&'a str>,
    },
    ThinkingLevelChange {
        level: Option<&'a str>,
    },
    Usage,
    ContextMetadata,
    CustomState {
        custom_type: Option<&'a str>,
    },
    CustomMessage(&'a WireNormalizedMessage),
    Label,
    SessionInfo {
        name: Option<&'a str>,
    },
    BranchSummary(&'a WireNormalizedMessage),
    Compaction(&'a WireNormalizedMessage),
    CompactionMarker,
    SessionHeader,
    Unknown {
        entry_type: Option<&'a str>,
    },
}

impl<'a> From<&'a domain_history::SessionEntryKind> for BorrowedSessionEntryKind<'a> {
    fn from(value: &'a domain_history::SessionEntryKind) -> Self {
        match value {
            domain_history::SessionEntryKind::Message(message) => Self::Message(message),
            domain_history::SessionEntryKind::ModelChange { provider, model_id } => {
                Self::ModelChange {
                    provider: provider.as_deref(),
                    model_id: model_id.as_deref(),
                }
            }
            domain_history::SessionEntryKind::ThinkingLevelChange { level } => {
                Self::ThinkingLevelChange {
                    level: level.as_deref(),
                }
            }
            domain_history::SessionEntryKind::Usage => Self::Usage,
            domain_history::SessionEntryKind::ContextMetadata => Self::ContextMetadata,
            domain_history::SessionEntryKind::CustomState { custom_type } => Self::CustomState {
                custom_type: custom_type.as_deref(),
            },
            domain_history::SessionEntryKind::CustomMessage(message) => {
                Self::CustomMessage(message)
            }
            domain_history::SessionEntryKind::Label => Self::Label,
            domain_history::SessionEntryKind::SessionInfo { name } => Self::SessionInfo {
                name: name.as_deref(),
            },
            domain_history::SessionEntryKind::BranchSummary(message) => {
                Self::BranchSummary(message)
            }
            domain_history::SessionEntryKind::Compaction(message) => Self::Compaction(message),
            domain_history::SessionEntryKind::CompactionMarker => Self::CompactionMarker,
            domain_history::SessionEntryKind::SessionHeader => Self::SessionHeader,
            domain_history::SessionEntryKind::Unknown { entry_type } => Self::Unknown {
                entry_type: entry_type.as_deref(),
            },
        }
    }
}

pub(crate) struct BorrowedSessionEntries<'a>(pub(crate) &'a [domain_history::SessionEntry]);

impl Serialize for BorrowedSessionEntries<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for entry in self.0 {
            seq.serialize_element(&BorrowedSessionEntry::from(entry))?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedHistoryBatch<'a> {
    entries: BorrowedSessionEntries<'a>,
    leaf_id: Option<&'a str>,
    usage: Option<&'a WireUsageSnapshot>,
    hooks: &'a [WireHookObservation],
    hook_retention: Option<&'a WireHookRetention>,
}

impl<'a> From<&'a domain_history::HistoryBatch> for BorrowedHistoryBatch<'a> {
    fn from(value: &'a domain_history::HistoryBatch) -> Self {
        Self {
            entries: BorrowedSessionEntries(&value.entries),
            leaf_id: value.leaf_id.as_deref(),
            usage: value.usage.as_ref(),
            hooks: &value.hooks,
            hook_retention: value.hook_retention.as_ref(),
        }
    }
}

#[cfg(test)]
mod tests;

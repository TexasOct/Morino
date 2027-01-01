use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    DraftMode, PromptFile, PromptImage,
    activity::ActivityState,
    hook::HookObservation,
    message::{ExtensionNotificationLevel, HistoryReconciliation, NormalizedMessage},
};

/// Where a stream diagnostic came from.
///
/// Retryability is a property of this origin, never of the message text or of a
/// translated label: a row can only offer an action its origin actually
/// supports. A new retryable failure adds a variant here and tags its emission
/// site; existing text keeps rendering unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiagnosticOrigin {
    /// Model catalog discovery failed: the offline SDK read or a runtime
    /// `get_available_models` request. The panel can re-run it with
    /// `SettingsIntent::Refresh`.
    ModelDiscovery,
    /// Malformed Pi records, stderr lines, command delivery failures, session
    /// transitions, extension errors, and other diagnostics with no retry path.
    Unspecified,
}

impl DiagnosticOrigin {
    /// Whether the panel has a command path that re-runs the failed work.
    pub const fn is_retryable(self) -> bool {
        matches!(self, Self::ModelDiscovery)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TimelineItem {
    /// Measured by the retained session owner, never inferred from message time.
    #[serde(with = "crate::clock::work_duration_variant")]
    WorkDuration(Duration),
    Message(NormalizedMessage),
    HistoryMessage(NormalizedMessage),
    Compaction(CompactionItem),
    Hook(HookObservation),
    HookRetention(super::hook::HookRetention),
    Marker(TimelineMarker),
    Notification {
        message: String,
        level: ExtensionNotificationLevel,
    },
    Diagnostic {
        message: String,
        origin: DiagnosticOrigin,
    },
    Unknown(UnknownTimelineItem),
}

/// One context-compaction operation. Local ID is presentation correspondence,
/// never an execution capability or a producer entry ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CompactionItem {
    pub id: u64,
    /// Producer identity, independent of a summary and local presentation ID.
    pub source_entry_id: Option<String>,
    pub state: ActivityState,
    pub summary: Option<NormalizedMessage>,
    pub error: Option<String>,
    pub source: TimelineSource,
}

impl CompactionItem {
    pub fn new(
        id: u64,
        source_entry_id: Option<String>,
        state: ActivityState,
        summary: Option<NormalizedMessage>,
        error: Option<String>,
        source: TimelineSource,
    ) -> Self {
        Self {
            id,
            source_entry_id,
            state,
            summary,
            error,
            source,
        }
    }

    pub fn producer_id(&self) -> Option<&str> {
        self.source_entry_id
            .as_deref()
            .or_else(|| self.summary.as_ref()?.source_entry_id.as_deref())
    }
}

impl TimelineItem {
    pub(super) fn is_history_derived(&self) -> bool {
        match self {
            Self::HistoryMessage(_) => true,
            Self::Hook(_) | Self::HookRetention(_) => false,
            Self::Compaction(item) => item.source == TimelineSource::History,
            Self::Marker(marker) => marker.source == TimelineSource::History,
            Self::Unknown(item) => item.source == TimelineSource::History,
            Self::Message(_)
            | Self::Notification { .. }
            | Self::Diagnostic { .. }
            | Self::WorkDuration(_) => false,
        }
    }

    pub(super) fn replaces_live_projection(&self, candidate: &Self) -> bool {
        match (self, candidate) {
            (Self::HistoryMessage(history), Self::Message(live)) => {
                if history.raw == live.raw {
                    return true;
                }
                let same_source_id = history
                    .source_entry_id
                    .as_deref()
                    .filter(|id| !id.trim().is_empty())
                    .is_some_and(|id| live.source_entry_id.as_deref() == Some(id));
                if same_source_id
                    && history.role == live.role
                    && history.visibility == live.visibility
                    && history.tool_call_id == live.tool_call_id
                    && history.annotation == live.annotation
                    && history.blocks == live.blocks
                {
                    return true;
                }
                if history.history_reconciliation != HistoryReconciliation::NormalizedContent {
                    return false;
                }

                history.role == live.role
                    && history.visibility == live.visibility
                    && history.blocks == live.blocks
                    && history.tool_call_id == live.tool_call_id
                    && history.tool_name == live.tool_name
                    && history.tool_presentations == live.tool_presentations
                    && history.result_presentation == live.result_presentation
                    && history.execution_ranges == live.execution_ranges
                    && history.state == live.state
                    && history.annotation == live.annotation
                    && history.is_error == live.is_error
                    && history.stop_reason == live.stop_reason
                    && history.error_message == live.error_message
                    && history.custom_type == live.custom_type
                    && history.details == live.details
                    && history.reported_duration == live.reported_duration
            }
            (Self::Marker(history), Self::Marker(live)) => {
                history.source == TimelineSource::History
                    && live.source == TimelineSource::Live
                    && history.kind == live.kind
                    && history.title == live.title
                    && history.detail == live.detail
                    && history.state == live.state
                    && history.raw == live.raw
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimelineSource {
    History,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarkerKind {
    ModelChange,
    ThinkingLevelChange,
    BackgroundTask,
    Subagent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineMarker {
    pub id: String,
    pub kind: MarkerKind,
    pub title: String,
    pub detail: Option<String>,
    pub state: Option<ActivityState>,
    pub raw: Option<Value>,
    pub source: TimelineSource,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnknownTimelineItem {
    pub source_entry_id: Option<String>,
    pub label: String,
    pub raw: Value,
    pub source: TimelineSource,
}

impl UnknownTimelineItem {
    pub(super) fn history(entry_type: Option<String>, raw: Value) -> Self {
        let label = entry_type
            .map(|entry_type| format!("Unknown entry: {entry_type}"))
            .unwrap_or_else(|| "Unknown entry".into());
        Self {
            source_entry_id: None,
            label,
            raw,
            source: TimelineSource::History,
        }
    }

    pub(super) fn live(event_type: Option<String>, raw: Value) -> Self {
        let label = event_type
            .map(|event_type| format!("Unknown event: {event_type}"))
            .unwrap_or_else(|| "Unknown event".into());
        Self {
            source_entry_id: None,
            label,
            raw,
            source: TimelineSource::Live,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConversationPhase {
    #[default]
    Settled,
    Queued,
    Streaming,
    Retrying,
    Compacting,
    WaitingForInput,
    Failed,
    Aborted,
}

impl ConversationPhase {
    /// Terminal presentation may retain a failed outcome. Runtime settlement
    /// still belongs to the actual AgentSettled event.
    pub fn is_finished(&self) -> bool {
        matches!(self, Self::Settled | Self::Failed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryApplyMode {
    Full,
    Incremental,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEffect {
    SessionName(Option<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationDrafts {
    pub prompt: String,
    pub steer: String,
    pub follow_up: String,
    pub prompt_images: Vec<PromptImage>,
    pub steer_images: Vec<PromptImage>,
    pub follow_up_images: Vec<PromptImage>,
    pub prompt_files: Vec<PromptFile>,
    pub steer_files: Vec<PromptFile>,
    pub follow_up_files: Vec<PromptFile>,
}

impl ConversationDrafts {
    pub fn draft(&self, mode: DraftMode) -> &str {
        match mode {
            DraftMode::Prompt => &self.prompt,
            DraftMode::Steer => &self.steer,
            DraftMode::FollowUp => &self.follow_up,
        }
    }

    pub fn set_draft(&mut self, mode: DraftMode, text: String) {
        *match mode {
            DraftMode::Prompt => &mut self.prompt,
            DraftMode::Steer => &mut self.steer,
            DraftMode::FollowUp => &mut self.follow_up,
        } = text;
    }

    pub fn draft_images(&self, mode: DraftMode) -> &[PromptImage] {
        match mode {
            DraftMode::Prompt => &self.prompt_images,
            DraftMode::Steer => &self.steer_images,
            DraftMode::FollowUp => &self.follow_up_images,
        }
    }

    pub fn set_draft_images(&mut self, mode: DraftMode, images: Vec<PromptImage>) {
        *match mode {
            DraftMode::Prompt => &mut self.prompt_images,
            DraftMode::Steer => &mut self.steer_images,
            DraftMode::FollowUp => &mut self.follow_up_images,
        } = images;
    }

    pub fn draft_files(&self, mode: DraftMode) -> &[PromptFile] {
        match mode {
            DraftMode::Prompt => &self.prompt_files,
            DraftMode::Steer => &self.steer_files,
            DraftMode::FollowUp => &self.follow_up_files,
        }
    }

    pub fn set_draft_files(&mut self, mode: DraftMode, files: Vec<PromptFile>) {
        *match mode {
            DraftMode::Prompt => &mut self.prompt_files,
            DraftMode::Steer => &mut self.steer_files,
            DraftMode::FollowUp => &mut self.follow_up_files,
        } = files;
    }

    /// Replace both halves only while the slot still belongs to this payload.
    pub fn replace_if_matches(
        &mut self,
        mode: DraftMode,
        text: &str,
        images: &[PromptImage],
        replacement: String,
        replacement_images: Vec<PromptImage>,
    ) -> bool {
        if self.draft(mode) != text || self.draft_images(mode) != images {
            return false;
        }
        self.set_draft(mode, replacement);
        self.set_draft_images(mode, replacement_images);
        true
    }

    /// Restore returned work alongside edits made while delivery was pending.
    pub fn restore_payload(&mut self, mode: DraftMode, text: String, images: Vec<PromptImage>) {
        let current = self.draft(mode).to_owned();
        let current_images = self.draft_images(mode).to_vec();
        let same_text = current.trim() == text.trim();
        if same_text && current_images == images {
            return;
        }
        let replacement = if same_text {
            current.clone()
        } else {
            match (current.trim().is_empty(), text.trim().is_empty()) {
                (true, _) => text,
                (_, true) => current.clone(),
                _ => format!("{current}\n\n{text}"),
            }
        };
        let mut replacement_images = current_images.clone();
        for (index, image) in images.iter().enumerate() {
            let returned_count = images[..=index]
                .iter()
                .filter(|candidate| *candidate == image)
                .count();
            let retained_count = current_images
                .iter()
                .filter(|candidate| *candidate == image)
                .count();
            if returned_count > retained_count {
                replacement_images.push(image.clone());
            }
        }
        self.replace_if_matches(
            mode,
            &current,
            &current_images,
            replacement,
            replacement_images,
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionWidgetState {
    pub lines: Vec<String>,
    pub placement: Option<String>,
}

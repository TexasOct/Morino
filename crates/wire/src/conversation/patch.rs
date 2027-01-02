//! Conversation-local replacements. Unchanged fields are absent; the timeline
//! may extend its delivered tail only with an exact entry identity and sequence.
//!
//! Full snapshots remain the bootstrap/resync contract. A patch is valid only
//! against its exact delivered cursor; it is never an alternate bootstrap.
use std::{collections::BTreeSet, time::Instant};

use morino_domain::{
    HistoryView, LiveRevision,
    session::{history::HistoryRaw, projection::ConversationSnapshot},
};
use serde::{Deserialize, Serialize};

use super::{
    ActivityItem, ConversationPhase, ExtensionRequest, ExtensionWidgetState, HookRetention,
    NormalizedMessage, SessionPlan, StreamingMessage, TimelineItem, UsageSnapshot,
    WireEntryMetadata, WireObservedToolTiming, WireSessionEntry, WorkCompletion,
    subagents::{WireRetainedObservation, WireSessionLiveness, WireSubagentSnapshot},
};
use crate::{
    clock::{WireElapsedMs, WireRemainingMs},
    error::WireBackendError,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireConversationFieldUpdate<T> {
    #[default]
    Unchanged,
    Set(T),
}
impl<T> WireConversationFieldUpdate<T> {
    fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }
}

/// Exact identity of the last delivered timeline entry. Only a non-empty
/// native source entry identity proves an append; local array positions,
/// producer IDs, hook IDs and marker IDs do not.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum WireTimelineEntryIdentity {
    /// Non-empty native source entry identity (`source_entry_id`).
    SourceEntry(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTimelineAnchor {
    pub identity: WireTimelineEntryIdentity,
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineAppendEntry {
    pub item: TimelineItem,
    pub sequence: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineAppend {
    pub after: WireTimelineAnchor,
    pub entries: Vec<WireTimelineAppendEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireTimelineSnapshot {
    pub entries: Vec<TimelineItem>,
    pub sequences: Vec<Option<u64>>,
}

impl From<&ConversationSnapshot> for WireTimelineSnapshot {
    fn from(value: &ConversationSnapshot) -> Self {
        Self {
            entries: value.timeline.clone(),
            sequences: value.timeline_sequences.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "change", content = "value", rename_all = "snake_case")]
pub enum WireTimelinePatch {
    #[default]
    Unchanged,
    Append(WireTimelineAppend),
    Replace(WireTimelineSnapshot),
}

impl WireTimelinePatch {
    fn is_unchanged(&self) -> bool {
        matches!(self, Self::Unchanged)
    }

    fn between(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        if before.timeline == after.timeline
            && before.timeline_sequences == after.timeline_sequences
        {
            return Ok(Self::Unchanged);
        }
        if let Some(append) = Self::append(before, after) {
            return Ok(Self::Append(append));
        }
        Ok(Self::Replace(WireTimelineSnapshot::from(after)))
    }

    /// Append only when the delivered timeline is an exact non-empty prefix of
    /// the next one, the delivered tail has an exact identity and sequence, and
    /// every appended record is independently identifiable and unique.
    fn append(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Option<WireTimelineAppend> {
        if before.timeline.is_empty()
            || after.timeline.len() <= before.timeline.len()
            || before.timeline_sequences.len() != before.timeline.len()
            || after.timeline_sequences.len() != after.timeline.len()
        {
            return None;
        }
        let prefix = before.timeline.len();
        if after.timeline[..prefix] != before.timeline[..]
            || after.timeline_sequences[..prefix] != before.timeline_sequences[..]
        {
            return None;
        }

        let sequence = (*before.timeline_sequences.last()?)?;
        let identity = wire_timeline_identity(before.timeline.last()?)?;
        let entries = after.timeline[prefix..]
            .iter()
            .zip(&after.timeline_sequences[prefix..])
            .map(|(item, sequence)| WireTimelineAppendEntry {
                item: item.clone(),
                sequence: *sequence,
            })
            .collect::<Vec<_>>();
        let mut seen = baseline_identities(before).ok()?;
        seen.insert(identity.clone());
        validate_append_entries(&entries, sequence, &mut seen).ok()?;
        Some(WireTimelineAppend {
            after: WireTimelineAnchor { identity, sequence },
            entries,
        })
    }

    fn apply(self, value: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
        match self {
            Self::Unchanged => Ok(()),
            Self::Replace(snapshot) => {
                value.timeline = snapshot.entries;
                value.timeline_sequences = snapshot.sequences;
                Ok(())
            }
            Self::Append(append) => append.apply(value),
        }
    }
}

impl WireTimelineAppend {
    /// Validate the complete anchor and append all records, or mutate nothing.
    fn apply(self, value: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
        let base_sequence = value
            .timeline_sequences
            .last()
            .copied()
            .flatten()
            .ok_or_else(|| WireBackendError::invalid("timeline append has no baseline sequence"))?;
        if value.timeline_sequences.len() != value.timeline.len() {
            return Err(WireBackendError::invalid(
                "timeline append baseline has inconsistent sequences",
            ));
        }
        let base = value
            .timeline
            .last()
            .ok_or_else(|| WireBackendError::invalid("timeline append has no baseline entry"))?;
        let base_identity = wire_timeline_identity(base)
            .ok_or_else(|| WireBackendError::invalid("timeline append baseline has no identity"))?;
        if self.after.identity != base_identity || self.after.sequence != base_sequence {
            return Err(WireBackendError::invalid(
                "timeline append does not match the delivered baseline tail",
            ));
        }
        let mut seen = baseline_identities(value)?;
        seen.insert(base_identity);
        validate_append_entries(&self.entries, base_sequence, &mut seen)?;

        value
            .timeline
            .extend(self.entries.iter().map(|entry| entry.item.clone()));
        value
            .timeline_sequences
            .extend(self.entries.into_iter().map(|entry| entry.sequence));
        Ok(())
    }
}

/// Append entries need a non-empty native identity and a strictly increasing
/// sequence after the delivered tail. The caller supplies every identity
/// already present in the baseline, so validation is complete before mutation.
fn validate_append_entries(
    entries: &[WireTimelineAppendEntry],
    base_sequence: u64,
    seen: &mut BTreeSet<WireTimelineEntryIdentity>,
) -> Result<(), WireBackendError> {
    if entries.is_empty() {
        return Err(WireBackendError::invalid(
            "timeline append must add at least one entry",
        ));
    }
    let mut previous = base_sequence;
    for entry in entries {
        let sequence = entry
            .sequence
            .ok_or_else(|| WireBackendError::invalid("timeline append entry has no sequence"))?;
        if sequence <= previous {
            return Err(WireBackendError::invalid(
                "timeline append sequences are not strictly increasing",
            ));
        }
        previous = sequence;
        let identity = wire_timeline_identity(&entry.item).ok_or_else(|| {
            WireBackendError::invalid("timeline append entry has no native source identity")
        })?;
        if !seen.insert(identity) {
            return Err(WireBackendError::invalid(
                "timeline append entries are not unique",
            ));
        }
    }
    Ok(())
}

fn timeline_identities(
    value: &ConversationSnapshot,
) -> impl Iterator<Item = WireTimelineEntryIdentity> + '_ {
    value.timeline.iter().filter_map(wire_timeline_identity)
}

/// A baseline with duplicate native identities cannot be extended safely: an
/// append would make the exact tail ambiguous. Unknown/no-identity items stay
/// valid and are skipped, just as they cannot anchor an append.
fn baseline_identities(
    value: &ConversationSnapshot,
) -> Result<BTreeSet<WireTimelineEntryIdentity>, WireBackendError> {
    let mut seen = BTreeSet::new();
    for identity in timeline_identities(value) {
        if !seen.insert(identity) {
            return Err(WireBackendError::invalid(
                "timeline baseline has duplicate source identities",
            ));
        }
    }
    Ok(seen)
}

fn wire_timeline_identity(item: &TimelineItem) -> Option<WireTimelineEntryIdentity> {
    match item {
        TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
            source_entry_identity(&message.source_entry_id)
        }
        TimelineItem::Compaction(item) => source_entry_identity(&item.source_entry_id)
            .or_else(|| source_entry_identity(&item.summary.as_ref()?.source_entry_id)),
        TimelineItem::Unknown(item) => source_entry_identity(&item.source_entry_id),
        TimelineItem::Hook(_)
        | TimelineItem::Marker(_)
        | TimelineItem::WorkDuration(..)
        | TimelineItem::HookRetention(_)
        | TimelineItem::Notification { .. }
        | TimelineItem::Diagnostic { .. } => None,
    }
}

fn source_entry_identity(source_entry_id: &Option<String>) -> Option<WireTimelineEntryIdentity> {
    source_entry_id
        .as_ref()
        .filter(|identity| !identity.is_empty())
        .cloned()
        .map(WireTimelineEntryIdentity::SourceEntry)
}

macro_rules! conversation_field_ref {
    ($value:ident, $field:ident) => {
        &$value.$field
    };
    ($value:ident, $field:ident as $source:ident) => {
        &$value.$source
    };
}

macro_rules! conversation_field_mut {
    ($value:ident, $field:ident) => {
        &mut $value.$field
    };
    ($value:ident, $field:ident as $source:ident) => {
        &mut $value.$source
    };
}

macro_rules! conversation_fields {
    ($($field:ident $(as $source:ident)? : $wire:ty => |$encoded:ident| $encode:expr, |$decoded:ident| $decode:expr;)*) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        pub struct WireConversationFieldsUpdate {
            $(#[serde(
                default,
                skip_serializing_if = "WireConversationFieldUpdate::is_unchanged"
            )]
            pub $field: WireConversationFieldUpdate<$wire>,)*
        }
        impl WireConversationFieldsUpdate {
            fn is_unchanged(&self) -> bool {
                true $(&& self.$field.is_unchanged())*
            }
            fn between(
                before: &ConversationSnapshot,
                after: &ConversationSnapshot,
            ) -> Result<Self, WireBackendError> {
                Self::between_with_streaming(before, after, true)
            }
            fn between_with_streaming(
                before: &ConversationSnapshot,
                after: &ConversationSnapshot,
                include_streaming: bool,
            ) -> Result<Self, WireBackendError> {
                Ok(Self { $($field: if (!include_streaming && stringify!($field) == "streaming")
                    || conversation_field_ref!(before, $field $(as $source)?)
                        == conversation_field_ref!(after, $field $(as $source)?)
                {
                    WireConversationFieldUpdate::Unchanged
                } else {
                    let $encoded = conversation_field_ref!(after, $field $(as $source)?);
                    let converted: Result<$wire, WireBackendError> = $encode;
                    WireConversationFieldUpdate::Set(converted?)
                },)* })
            }
            fn apply(self, next: &mut ConversationSnapshot) -> Result<(), WireBackendError> {
                $(if let WireConversationFieldUpdate::Set($decoded) = self.$field {
                    let converted: Result<_, WireBackendError> = $decode;
                    *conversation_field_mut!(next, $field $(as $source)?) = converted?;
                })*
                Ok(())
            }
        }
    };
}

conversation_fields! {
    work_completion: Option<WorkCompletion>
        => |value| Ok(*value),
        |value| Ok(value);
    suspended_streams: Vec<StreamingMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    hook_retention: Option<HookRetention>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    plan: Option<SessionPlan>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    work_elapsed_ms as work_started_at: Option<WireElapsedMs>
        => |value| Ok(value.map(|started_at| WireElapsedMs::elapsed_since(started_at, Instant::now()))),
        |value| value.map(|elapsed| elapsed.started_at(Instant::now())).transpose();
    streaming: Option<StreamingMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    streaming_hidden: bool
        => |value| Ok(*value),
        |value| Ok(value);
    steering_queue: Vec<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    follow_up_queue: Vec<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    activities: std::collections::BTreeMap<String, ActivityItem>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    tool_timings: std::collections::BTreeMap<String, WireObservedToolTiming>
        => |value| Ok(value.iter().map(|(key, timing)| (key.clone(), WireObservedToolTiming {
            tool_name: timing.tool_name.clone(),
            timing: (&timing.timing).into(),
        })).collect()),
        |value| value.into_iter().map(|(key, timing)| Ok((key, timing.to_domain(Instant::now())?)))
            .collect::<Result<_, WireBackendError>>();
    pending_extension_request: Option<ExtensionRequest>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    extension_deadline_remaining_ms as pending_extension_deadline: Option<WireRemainingMs>
        => |value| Ok(value.map(|deadline| WireRemainingMs::until(deadline, Instant::now()))),
        |value| value.map(|remaining| remaining.deadline(Instant::now())).transpose();
    extension_statuses: std::collections::BTreeMap<String, String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    extension_widgets: std::collections::BTreeMap<String, ExtensionWidgetState>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    subagents: Option<WireSubagentSnapshot>
        => |value| Ok(value.as_ref().map(Into::into)),
        |value| Ok(value.map(Into::into));
    subagent_observation: WireRetainedObservation
        => |value| Ok((value).into()),
        |value| Ok((&value).into());
    subagent_protocol_error: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    session_liveness: Option<WireSessionLiveness>
        => |value| Ok(value.as_ref().map(Into::into)),
        |value| Ok(value.as_ref().map(Into::into));
    subagent_status_uncertain: bool
        => |value| Ok(*value),
        |value| Ok(value);
    extension_title: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    phase: ConversationPhase
        => |value| Ok(value.clone()),
        |value| Ok(value);
    last_entry_id: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    leaf_id: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_provider: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_model: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    current_thinking_level: Option<String>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    context_tokens: Option<u64>
        => |value| Ok(*value),
        |value| Ok(value);
    usage: Option<UsageSnapshot>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    history_entries: Vec<WireEntryMetadata>
        => |value| Ok(value.iter().map(WireEntryMetadata::from).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    hidden_history_entries: Vec<HistoryRaw>
        => |value| Ok(value.to_vec()),
        |value| Ok(value.into());
    hidden_live_messages: Vec<NormalizedMessage>
        => |value| Ok(value.clone()),
        |value| Ok(value);
    pending_appended_entries: Vec<WireSessionEntry>
        => |value| Ok(value.iter().map(Into::into).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    pending_history_updates: Vec<WireSessionEntry>
        => |value| Ok(value.iter().map(Into::into).collect()),
        |value| Ok(value.into_iter().map(Into::into).collect());
    durable_view: HistoryView
        => |value| Ok(value.clone()),
        |value| Ok(value);
    live_revision: LiveRevision
        => |value| Ok(*value),
        |value| Ok(value);
    observation_watermark: u64
        => |value| Ok(*value),
        |value| Ok(value);
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireConversationPatch {
    #[serde(default, skip_serializing_if = "WireTimelinePatch::is_unchanged")]
    pub timeline: WireTimelinePatch,
    #[serde(
        default,
        skip_serializing_if = "WireConversationFieldsUpdate::is_unchanged"
    )]
    pub fields: WireConversationFieldsUpdate,
}

impl WireConversationPatch {
    pub(crate) fn between(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        Ok(Self {
            timeline: WireTimelinePatch::between(before, after)?,
            fields: WireConversationFieldsUpdate::between(before, after)?,
        })
    }

    pub(crate) fn between_without_streaming(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> Result<Self, WireBackendError> {
        Ok(Self {
            timeline: WireTimelinePatch::between(before, after)?,
            fields: WireConversationFieldsUpdate::between_with_streaming(before, after, false)?,
        })
    }

    pub(crate) fn replaces_streaming(&self) -> bool {
        !self.fields.streaming.is_unchanged()
    }

    /// Validate and construct off to the side: a malformed patch leaves the
    /// caller's baseline untouched.
    pub(crate) fn apply(
        self,
        before: &ConversationSnapshot,
    ) -> Result<ConversationSnapshot, WireBackendError> {
        let mut next = before.clone();
        self.fields.apply(&mut next)?;
        self.timeline.apply(&mut next)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use morino_api::{BackendId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot};
    use morino_domain::{
        RuntimeState, SessionId, SessionSummary,
        session::{
            activity::{
                ActivityItem, ActivityKind, ActivityState, ActivityTiming, ObservedToolTiming,
            },
            conversation::{
                CompactionItem, ConversationPhase, ExtensionWidgetState, MarkerKind, TimelineItem,
                TimelineMarker, TimelineSource,
            },
            history::{EntryMeta, SessionEntry, SessionEntryKind},
            hook::{HookObservation, HookRetention, HookState},
            message::{
                ContentBlock, ExtensionMethod, ExtensionRequest, MessageRole, NormalizedMessage,
            },
            plan::{PlanStep, PlanStepStatus, SessionPlan},
            projection::{
                ConversationSnapshot, ConversationState, StreamingMessage, WorkCompletion,
            },
            subagents::{SessionLiveness, SubagentCaps, SubagentOmitted, SubagentSnapshot},
            usage::UsageSnapshot,
        },
        workspace::WorkspaceId,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::{conversation::WireConversationSnapshot, session::WireSessionUpdate};

    fn message(id: &str, text: &str, sequence: u64) -> NormalizedMessage {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({"entry": id}),
        );
        message.source_entry_id = Some(id.into());
        message.observation_sequence = Some(sequence);
        message
    }

    fn timeline_item(id: &str, text: &str, sequence: u64) -> TimelineItem {
        TimelineItem::Message(message(id, text, sequence))
    }

    fn producer_message(id: &str, text: &str, sequence: u64) -> NormalizedMessage {
        let mut message = message("ignored", text, sequence);
        message.source_entry_id = None;
        message.producer_message_id = Some(id.into());
        message
    }

    fn hook_item(id: &str) -> TimelineItem {
        TimelineItem::Hook(HookObservation {
            id: id.into(),
            event_name: "stop".into(),
            state: HookState::Completed,
            entries: vec![],
            status_message: None,
            duration: None,
            live: false,
            raw: json!({"hook": id}),
        })
    }

    fn marker_item(id: &str) -> TimelineItem {
        TimelineItem::Marker(TimelineMarker {
            id: id.into(),
            kind: MarkerKind::BackgroundTask,
            title: "marker".into(),
            detail: None,
            state: None,
            raw: Some(json!({"marker": id})),
            source: TimelineSource::Live,
        })
    }

    fn compaction_item(source: Option<&str>) -> TimelineItem {
        TimelineItem::Compaction(CompactionItem::new(
            9,
            source.map(str::to_string),
            ActivityState::Succeeded,
            None,
            None,
            TimelineSource::Live,
        ))
    }

    fn timeline_snapshot() -> ConversationSnapshot {
        let mut state = ConversationState::default();
        state.timeline = vec![
            timeline_item("a", "first", 1),
            timeline_item("b", "second", 2),
        ];
        state.timeline_sequences = vec![Some(1), Some(2)];
        ConversationSnapshot::from(&state)
    }

    fn rich_snapshot() -> ConversationSnapshot {
        let now = Instant::now();
        let mut value = timeline_snapshot();
        value.suspended_streams = vec![StreamingMessage::default()];
        value.hook_retention = Some(HookRetention {
            source_id: "hooks".into(),
            revision: 1,
            retained_ids: vec!["h1".into()],
            omitted_observations: 0,
            live: false,
        });
        value.plan = Some(SessionPlan::new(
            "turn".into(),
            Some("why".into()),
            vec![PlanStep::new("step".into(), PlanStepStatus::Running)],
            json!({"raw": true}),
        ));
        value.work_started_at = Some(now - Duration::from_secs(5));
        value.streaming = Some(StreamingMessage::default());
        value.steering_queue = vec!["steer".into()];
        value.follow_up_queue = vec!["follow".into()];
        value.activities.insert(
            "call".into(),
            ActivityItem::new(
                "call".into(),
                "Tool".into(),
                ActivityKind::Tool,
                ActivityState::Succeeded,
                Some(json!({"step": 1})),
            ),
        );
        value.tool_timings.insert(
            "call".into(),
            ObservedToolTiming {
                tool_name: "read".into(),
                timing: ActivityTiming::Completed {
                    elapsed: Duration::from_millis(5),
                },
            },
        );
        value.pending_extension_request = Some(ExtensionRequest {
            id: "req".into(),
            method: ExtensionMethod::Select,
            title: Some("pick".into()),
            message: Some("choose".into()),
            options: vec!["a".into()],
            placeholder: None,
            prefill: None,
            timeout_ms: Some(500),
            raw: json!({}),
        });
        value.pending_extension_deadline = Some(now + Duration::from_secs(30));
        value
            .extension_statuses
            .insert("req".into(), "pending".into());
        value.extension_widgets.insert(
            "widget".into(),
            ExtensionWidgetState {
                lines: vec!["line".into()],
                placement: Some("above".into()),
            },
        );
        value.subagents = Some(SubagentSnapshot {
            kind: "subagents".into(),
            observation_companion: None,
            version: 1,
            generated_at: 1.0,
            caps: SubagentCaps {
                max_runs: 1,
                max_children_per_node: 1,
                max_depth: 1,
                max_string_length: 64,
                max_serialized_bytes: 1024,
            },
            omitted: SubagentOmitted {
                runs: 0,
                children: 0,
                byte_limit_exceeded: false,
            },
            runs: vec![],
        });
        value.subagent_observation = Default::default();
        value.session_liveness = Some(SessionLiveness {
            active: true,
            subagents_registered: true,
        });
        value.extension_title = Some("Extension".into());
        value.phase = ConversationPhase::Streaming;
        value.last_entry_id = Some("b".into());
        value.leaf_id = Some("b".into());
        value.current_provider = Some("provider".into());
        value.current_model = Some("model".into());
        value.current_thinking_level = Some("high".into());
        value.context_tokens = Some(100);
        let mut usage = UsageSnapshot::default();
        usage.context_window = Some(1_000);
        usage.provider = Some("provider".into());
        value.usage = Some(usage);
        value.history_entries = vec![EntryMeta::new(
            Some("h1".into()),
            None,
            Some("timestamp".into()),
            json!({}),
        )];
        value.hidden_history_entries = vec![json!({"hidden": 1}).into()].into();
        value.hidden_live_messages = vec![message("live", "hidden", 9)];
        let entry = || SessionEntry {
            meta: EntryMeta::new(Some("entry".into()), None, None, json!({})),
            kind: SessionEntryKind::ModelChange {
                provider: Some("provider".into()),
                model_id: Some("model".into()),
            },
        };
        value.pending_appended_entries = vec![entry()];
        value.pending_history_updates = vec![entry()];
        value.observation_watermark = 9;
        value
    }

    fn session_snapshot(conversation: ConversationSnapshot) -> SessionSnapshot {
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::new(),
            },
            session: SessionId::new("session"),
        };
        SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: "/tmp/conversation-patch".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Idle,
                unread_activity: false,
            },
            key,
            opening: None,
            generation: Some(1),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: Default::default(),
            conversation,
            settings: Default::default(),
            runtime: RuntimeState::Idle,
            queue: vec![],
            queue_state: None,
        }
    }

    fn encoded_roundtrip(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> (WireConversationPatch, Value) {
        let patch = WireConversationPatch::between(before, after).unwrap();
        let encoded = serde_json::to_value(&patch).unwrap();
        let decoded: WireConversationPatch = serde_json::from_value(encoded.clone()).unwrap();
        let applied = decoded.apply(before).unwrap();
        if before.work_started_at != after.work_started_at
            || before.pending_extension_deadline != after.pending_extension_deadline
        {
            let mut applied_without_clocks = applied.clone();
            let mut after_without_clocks = after.clone();
            applied_without_clocks.work_started_at = None;
            applied_without_clocks.pending_extension_deadline = None;
            after_without_clocks.work_started_at = None;
            after_without_clocks.pending_extension_deadline = None;
            assert_eq!(applied_without_clocks, after_without_clocks);
        } else {
            assert_eq!(&applied, after);
        }
        (patch, encoded)
    }

    fn append_patch(
        before: &ConversationSnapshot,
        after: &ConversationSnapshot,
    ) -> WireTimelineAppend {
        let patch = WireConversationPatch::between(before, after).unwrap();
        match patch.timeline {
            WireTimelinePatch::Append(append) => append,
            other => panic!("expected append, got {other:?}"),
        }
    }

    fn assert_replace(before: &ConversationSnapshot, after: &ConversationSnapshot) {
        let (patch, _) = encoded_roundtrip(before, after);
        assert!(
            matches!(patch.timeline, WireTimelinePatch::Replace(_)),
            "expected replace, got {:?}",
            patch.timeline
        );
    }

    #[test]
    fn work_completion_survives_a_bodyless_window_and_can_be_cleared_by_patch() {
        let duration = Duration::new(2, 123_456);
        let mut state = ConversationState::default();
        let TimelineItem::Message(answer) = timeline_item("answer", "body sentinel", 1) else {
            panic!("answer")
        };
        state.timeline = vec![
            TimelineItem::HistoryMessage(answer),
            TimelineItem::WorkDuration(duration),
        ];
        state.phase = ConversationPhase::Settled;
        let evidence = WorkCompletion::observe(&state, &RuntimeState::Idle).unwrap();
        assert_eq!(evidence.duration, duration);
        assert!(!evidence.failed);
        let TimelineItem::HistoryMessage(message) = &mut state.timeline[0] else {
            panic!("answer")
        };
        message.stop_reason = Some("aborted".into());
        assert_eq!(WorkCompletion::observe(&state, &RuntimeState::Idle), None);

        let mut observed = ConversationSnapshot::from(&state);
        observed.work_completion = Some(evidence);
        let window = session_snapshot(observed).windowed(0);
        let wire = WireConversationSnapshot::try_from(&window.conversation).unwrap();
        let payload = serde_json::to_string(&wire).unwrap();
        assert!(!payload.contains("body sentinel"));
        let decoded = ConversationSnapshot::try_from(
            serde_json::from_str::<WireConversationSnapshot>(&payload).unwrap(),
        )
        .unwrap();
        assert_eq!(decoded.work_completion, Some(evidence));
        let mut after = decoded.clone();
        after.work_completion = None;
        encoded_roundtrip(&decoded, &after);
    }

    #[test]
    fn timeline_appends_only_the_exact_delivered_tail() {
        let before = timeline_snapshot();
        let mut after = before.clone();
        after.timeline.push(timeline_item("c", "third", 3));
        after.timeline_sequences.push(Some(3));

        let (patch, encoded) = encoded_roundtrip(&before, &after);
        let WireTimelinePatch::Append(append) = &patch.timeline else {
            panic!("expected append, got {:?}", patch.timeline);
        };
        assert_eq!(
            append.after,
            WireTimelineAnchor {
                identity: WireTimelineEntryIdentity::SourceEntry("b".into()),
                sequence: 2,
            }
        );
        assert_eq!(append.entries.len(), 1);
        let Value::Object(timeline) = &encoded["timeline"] else {
            panic!("timeline missing: {encoded}");
        };
        assert_eq!(timeline["change"], "append");
        let text = encoded.to_string();
        assert!(!text.contains("\"first\""), "old entries resent: {text}");
        assert!(!text.contains("\"second\""), "old entries resent: {text}");
        assert!(!text.contains("\"replace\""), "replace used: {text}");

        let mut two = before.clone();
        two.timeline.push(timeline_item("c", "third", 3));
        two.timeline.push(timeline_item("d", "fourth", 4));
        two.timeline_sequences.extend([Some(3), Some(4)]);
        let (patch, _) = encoded_roundtrip(&before, &two);
        let WireTimelinePatch::Append(append) = &patch.timeline else {
            panic!("expected append, got {:?}", patch.timeline);
        };
        assert_eq!(append.entries.len(), 2);
        assert_eq!(append.entries[0].item, two.timeline[2]);
        assert_eq!(append.entries[1].item, two.timeline[3]);
    }

    #[test]
    fn timeline_replace_cases_cover_window_slide_replacement_and_unknown_identity() {
        let before = timeline_snapshot();

        let mut slid = before.clone();
        slid.timeline = vec![
            timeline_item("b", "second", 2),
            timeline_item("c", "third", 3),
        ];
        slid.timeline_sequences = vec![Some(2), Some(3)];
        let (patch, _) = encoded_roundtrip(&before, &slid);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut replaced = before.clone();
        replaced.timeline[1] = timeline_item("b", "changed body", 2);
        let (patch, _) = encoded_roundtrip(&before, &replaced);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut history_replaced = before.clone();
        history_replaced.timeline[1] =
            TimelineItem::HistoryMessage(message("b", "changed history body", 2));
        let (patch, _) = encoded_roundtrip(&before, &history_replaced);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut reordered = before.clone();
        reordered.timeline.swap(0, 1);
        reordered.timeline_sequences.swap(0, 1);
        let (patch, _) = encoded_roundtrip(&before, &reordered);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut empty = ConversationSnapshot::from(&ConversationState::default());
        let mut one = empty.clone();
        one.timeline.push(timeline_item("a", "first", 1));
        one.timeline_sequences.push(Some(1));
        let (patch, _) = encoded_roundtrip(&empty, &one);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));
        empty.timeline.push(timeline_item("a", "first", 1));
        empty.timeline_sequences.push(Some(1));

        let mut no_identity = before.clone();
        no_identity.timeline = vec![TimelineItem::WorkDuration(Duration::from_millis(5))];
        no_identity.timeline_sequences = vec![Some(7)];
        let mut appended = no_identity.clone();
        appended.timeline.push(timeline_item("c", "third", 3));
        appended.timeline_sequences.push(Some(3));
        let (patch, _) = encoded_roundtrip(&no_identity, &appended);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut anonymous_entry = before.clone();
        anonymous_entry
            .timeline
            .push(TimelineItem::WorkDuration(Duration::from_millis(1)));
        anonymous_entry.timeline_sequences.push(Some(3));
        let (patch, _) = encoded_roundtrip(&before, &anonymous_entry);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut sequence_only = before.clone();
        sequence_only.timeline_sequences[1] = Some(9);
        let (patch, _) = encoded_roundtrip(&before, &sequence_only);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));

        let mut duplicate_old_identity = before.clone();
        duplicate_old_identity
            .timeline
            .push(timeline_item("a", "duplicate", 3));
        duplicate_old_identity.timeline_sequences.push(Some(3));
        let (patch, _) = encoded_roundtrip(&before, &duplicate_old_identity);
        assert!(matches!(patch.timeline, WireTimelinePatch::Replace(_)));
    }

    #[test]
    fn timeline_append_replaces_duplicate_baseline_identities() {
        let mut duplicate = timeline_snapshot();
        duplicate.timeline[0] = timeline_item("b", "duplicate first", 1);
        let mut after = duplicate.clone();
        after.timeline.push(timeline_item("c", "third", 3));
        after.timeline_sequences.push(Some(3));

        assert_replace(&duplicate, &after);
    }

    #[test]
    fn timeline_append_rejects_duplicate_baseline_identities_without_mutation() {
        let before = timeline_snapshot();
        let mut after = before.clone();
        after.timeline.push(timeline_item("c", "third", 3));
        after.timeline_sequences.push(Some(3));
        let valid = append_patch(&before, &after);

        let mut duplicate = before.clone();
        duplicate.timeline[0] = timeline_item("b", "duplicate first", 1);
        let original = duplicate.clone();
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(valid),
                ..Default::default()
            }
            .apply(&duplicate)
            .is_err()
        );
        assert_eq!(duplicate, original);
    }

    #[test]
    fn timeline_append_requires_native_source_identity_and_strict_sequences() {
        let before = timeline_snapshot();

        let mut producer_anchor = before.clone();
        producer_anchor.timeline[1] =
            TimelineItem::Message(producer_message("producer", "second", 2));
        let mut producer_anchor_after = producer_anchor.clone();
        producer_anchor_after
            .timeline
            .push(timeline_item("c", "third", 3));
        producer_anchor_after.timeline_sequences.push(Some(3));
        assert_replace(&producer_anchor, &producer_anchor_after);

        let mut producer_entry = before.clone();
        producer_entry
            .timeline
            .push(TimelineItem::Message(producer_message(
                "producer", "third", 3,
            )));
        producer_entry.timeline_sequences.push(Some(3));
        assert_replace(&before, &producer_entry);

        let mut hook_anchor = before.clone();
        hook_anchor.timeline[1] = hook_item("hook");
        let mut hook_anchor_after = hook_anchor.clone();
        hook_anchor_after
            .timeline
            .push(timeline_item("c", "third", 3));
        hook_anchor_after.timeline_sequences.push(Some(3));
        assert_replace(&hook_anchor, &hook_anchor_after);

        let mut hook_entry = before.clone();
        hook_entry.timeline.push(hook_item("hook"));
        hook_entry.timeline_sequences.push(Some(3));
        assert_replace(&before, &hook_entry);

        let mut marker_anchor = before.clone();
        marker_anchor.timeline[1] = marker_item("marker");
        let mut marker_anchor_after = marker_anchor.clone();
        marker_anchor_after
            .timeline
            .push(timeline_item("c", "third", 3));
        marker_anchor_after.timeline_sequences.push(Some(3));
        assert_replace(&marker_anchor, &marker_anchor_after);

        let mut marker_entry = before.clone();
        marker_entry.timeline.push(marker_item("marker"));
        marker_entry.timeline_sequences.push(Some(3));
        assert_replace(&before, &marker_entry);

        let mut empty_anchor = before.clone();
        empty_anchor.timeline[1] = timeline_item("", "second", 2);
        let mut empty_anchor_after = empty_anchor.clone();
        empty_anchor_after
            .timeline
            .push(timeline_item("c", "third", 3));
        empty_anchor_after.timeline_sequences.push(Some(3));
        assert_replace(&empty_anchor, &empty_anchor_after);

        let mut empty_entry = before.clone();
        empty_entry.timeline.push(timeline_item("", "third", 3));
        empty_entry.timeline_sequences.push(Some(3));
        assert_replace(&before, &empty_entry);

        let mut no_base_sequence = before.clone();
        no_base_sequence.timeline_sequences[1] = None;
        let mut no_base_sequence_after = no_base_sequence.clone();
        no_base_sequence_after
            .timeline
            .push(timeline_item("c", "third", 3));
        no_base_sequence_after.timeline_sequences.push(Some(3));
        assert_replace(&no_base_sequence, &no_base_sequence_after);

        let mut no_entry_sequence = before.clone();
        no_entry_sequence
            .timeline
            .push(timeline_item("c", "third", 3));
        no_entry_sequence.timeline_sequences.push(None);
        assert_replace(&before, &no_entry_sequence);

        let mut duplicate_base_sequence = before.clone();
        duplicate_base_sequence
            .timeline
            .push(timeline_item("c", "third", 2));
        duplicate_base_sequence.timeline_sequences.push(Some(2));
        assert_replace(&before, &duplicate_base_sequence);

        let mut duplicate_entry_sequence = before.clone();
        duplicate_entry_sequence
            .timeline
            .push(timeline_item("c", "third", 3));
        duplicate_entry_sequence
            .timeline
            .push(timeline_item("d", "fourth", 3));
        duplicate_entry_sequence
            .timeline_sequences
            .extend([Some(3), Some(3)]);
        assert_replace(&before, &duplicate_entry_sequence);

        let mut reverse_sequence = before.clone();
        reverse_sequence
            .timeline
            .push(timeline_item("c", "third", 4));
        reverse_sequence
            .timeline
            .push(timeline_item("d", "fourth", 3));
        reverse_sequence
            .timeline_sequences
            .extend([Some(4), Some(3)]);
        assert_replace(&before, &reverse_sequence);

        let mut compaction = before.clone();
        compaction.timeline.push(compaction_item(Some("compact")));
        compaction.timeline_sequences.push(Some(3));
        let (patch, _) = encoded_roundtrip(&before, &compaction);
        assert!(matches!(patch.timeline, WireTimelinePatch::Append(_)));
    }

    #[test]
    fn timeline_append_rejects_bad_anchor_base_and_duplicates_without_mutation() {
        let before = timeline_snapshot();
        let mut after = before.clone();
        after.timeline.push(timeline_item("c", "third", 3));
        after.timeline_sequences.push(Some(3));
        let valid = append_patch(&before, &after);

        let mut bad_anchor = valid.clone();
        bad_anchor.after.identity = WireTimelineEntryIdentity::SourceEntry("missing".into());
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(bad_anchor),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut bad_sequence = valid.clone();
        bad_sequence.after.sequence = 99;
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(bad_sequence),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut duplicate_old_identity = valid.clone();
        duplicate_old_identity.entries[0].item = before.timeline[0].clone();
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(duplicate_old_identity),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut duplicate = valid.clone();
        duplicate.entries.push(duplicate.entries[0].clone());
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(duplicate),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut duplicate_anchor = valid.clone();
        duplicate_anchor.entries[0].item = before.timeline.last().unwrap().clone();
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(duplicate_anchor),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut no_identity = valid.clone();
        no_identity.entries[0].item = TimelineItem::WorkDuration(Duration::from_millis(1));
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(no_identity),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut empty = valid.clone();
        empty.entries.clear();
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(empty),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut no_sequence = before.clone();
        no_sequence.timeline_sequences[1] = None;
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(valid.clone()),
                ..Default::default()
            }
            .apply(&no_sequence)
            .is_err()
        );

        let mut missing_entry_sequence = valid.clone();
        missing_entry_sequence.entries[0].sequence = None;
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(missing_entry_sequence),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut duplicate_base_sequence = valid.clone();
        duplicate_base_sequence.entries[0].sequence = Some(2);
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(duplicate_base_sequence),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut after_two = before.clone();
        after_two.timeline.push(timeline_item("c", "third", 3));
        after_two.timeline.push(timeline_item("d", "fourth", 4));
        after_two.timeline_sequences.extend([Some(3), Some(4)]);
        let two = append_patch(&before, &after_two);

        let mut duplicate_entry_sequence = two.clone();
        duplicate_entry_sequence.entries[1].sequence = Some(3);
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(duplicate_entry_sequence),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut reverse_sequence = two;
        reverse_sequence.entries[0].sequence = Some(4);
        reverse_sequence.entries[1].sequence = Some(3);
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(reverse_sequence),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut producer_only = valid.clone();
        producer_only.entries[0].item =
            TimelineItem::Message(producer_message("producer", "third", 3));
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(producer_only),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut hook_entry = valid.clone();
        hook_entry.entries[0].item = hook_item("hook");
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(hook_entry),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut marker_entry = valid.clone();
        marker_entry.entries[0].item = marker_item("marker");
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(marker_entry),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut empty_entry = valid.clone();
        empty_entry.entries[0].item = timeline_item("", "third", 3);
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(empty_entry),
                ..Default::default()
            }
            .apply(&before)
            .is_err()
        );

        let mut producer_base = before.clone();
        producer_base.timeline[1] =
            TimelineItem::Message(producer_message("producer", "second", 2));
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(valid.clone()),
                ..Default::default()
            }
            .apply(&producer_base)
            .is_err()
        );

        let mut hook_base = before.clone();
        hook_base.timeline[1] = hook_item("hook");
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(valid.clone()),
                ..Default::default()
            }
            .apply(&hook_base)
            .is_err()
        );

        let mut short_baseline = before.clone();
        short_baseline.timeline_sequences.pop();
        assert!(
            WireConversationPatch {
                timeline: WireTimelinePatch::Append(valid),
                ..Default::default()
            }
            .apply(&short_baseline)
            .is_err()
        );

        // A failed append must not partially extend the baseline.
        assert_eq!(before, timeline_snapshot());
    }

    #[test]
    fn failed_append_does_not_mutate_other_session_fields_or_baseline() {
        let before = session_snapshot(timeline_snapshot());
        let mut after = before.clone();
        after.settings.context = 2;
        after
            .conversation
            .timeline
            .push(timeline_item("c", "third", 3));
        after.conversation.timeline_sequences.push(Some(3));

        let mut update =
            WireSessionUpdate::between_with_stream_delta(&before, &after, 1, None).unwrap();
        assert!(update.settings.is_some(), "outer update has no other field");
        let conversation = update.conversation.as_mut().expect("conversation patch");
        let WireTimelinePatch::Append(append) = &mut conversation.timeline else {
            panic!("expected append, got {:?}", conversation.timeline);
        };
        append.after.sequence = 99;

        let baseline = before.clone();
        assert!(update.apply(&before).is_err());
        assert_eq!(before, baseline, "failed append mutated the outer baseline");
    }

    macro_rules! facet_assert {
        (clock, $applied:expr, $after:expr, $domain:ident, $wire:literal) => {{
            let actual = $applied.$domain.expect("decoded clock");
            let expected = $after.$domain.expect("changed clock");
            let difference = actual
                .checked_duration_since(expected)
                .or_else(|| expected.checked_duration_since(actual))
                .expect("clock order");
            assert!(
                difference < Duration::from_millis(50),
                "{} clock lost too much precision: {difference:?}",
                $wire
            );
            let mut actual = $applied.clone();
            let mut expected = $after.clone();
            actual.work_started_at = None;
            actual.pending_extension_deadline = None;
            expected.work_started_at = None;
            expected.pending_extension_deadline = None;
            assert_eq!(actual, expected, "{} non-clock fields", $wire);
        }};
        (plain, $applied:expr, $after:expr, $domain:ident, $wire:literal) => {{
            assert_eq!($applied, $after, "{}", $wire);
        }};
    }

    macro_rules! facet {
        ($kind:ident, $base:ident, $count:ident, $domain:ident, $wire:literal, $mutate:expr) => {{
            let mut after = $base.clone();
            ($mutate)(&mut after);
            assert_ne!($base.$domain, after.$domain, "{} did not change", $wire);
            let patch = WireConversationPatch::between(&$base, &after).unwrap();
            let encoded = serde_json::to_value(&patch).unwrap();
            assert!(
                encoded.get("timeline").is_none(),
                "{} resent the timeline: {encoded}",
                $wire
            );
            let fields = encoded["fields"]
                .as_object()
                .unwrap_or_else(|| panic!("{} has no fields: {encoded}", $wire));
            assert_eq!(fields.len(), 1, "{} fields: {encoded}", $wire);
            assert!(fields.contains_key($wire), "{} fields: {encoded}", $wire);
            let decoded: WireConversationPatch = serde_json::from_value(encoded).unwrap();
            let applied = decoded.apply(&$base).unwrap();
            facet_assert!($kind, applied, after, $domain, $wire);
            $count += 1;
        }};
    }

    #[test]
    fn each_conversation_facet_patches_and_roundtrips_independently() {
        let base = rich_snapshot();
        let mut facets = 0usize;
        facet!(
            plain,
            base,
            facets,
            suspended_streams,
            "suspended_streams",
            |value: &mut ConversationSnapshot| value
                .suspended_streams
                .push(StreamingMessage::default())
        );
        facet!(
            plain,
            base,
            facets,
            hook_retention,
            "hook_retention",
            |value: &mut ConversationSnapshot| value
                .hook_retention
                .as_mut()
                .unwrap()
                .retained_ids
                .push("h2".into())
        );
        facet!(
            plain,
            base,
            facets,
            plan,
            "plan",
            |value: &mut ConversationSnapshot| {
                value.plan.as_mut().unwrap().explanation = Some("changed".into())
            }
        );
        facet!(
            clock,
            base,
            facets,
            work_started_at,
            "work_elapsed_ms",
            |value: &mut ConversationSnapshot| value.work_started_at =
                value.work_started_at.map(|at| at - Duration::from_secs(1))
        );
        facet!(
            plain,
            base,
            facets,
            streaming,
            "streaming",
            |value: &mut ConversationSnapshot| value.streaming.as_mut().unwrap().closed = true
        );
        facet!(
            plain,
            base,
            facets,
            streaming_hidden,
            "streaming_hidden",
            |value: &mut ConversationSnapshot| value.streaming_hidden = true
        );
        facet!(
            plain,
            base,
            facets,
            steering_queue,
            "steering_queue",
            |value: &mut ConversationSnapshot| value.steering_queue.push("more".into())
        );
        facet!(
            plain,
            base,
            facets,
            follow_up_queue,
            "follow_up_queue",
            |value: &mut ConversationSnapshot| value.follow_up_queue.push("more".into())
        );
        facet!(
            plain,
            base,
            facets,
            activities,
            "activities",
            |value: &mut ConversationSnapshot| {
                value.activities.insert(
                    "call-2".into(),
                    ActivityItem::new(
                        "call-2".into(),
                        "Tool".into(),
                        ActivityKind::Bash,
                        ActivityState::Running,
                        None,
                    ),
                );
            }
        );
        facet!(
            plain,
            base,
            facets,
            tool_timings,
            "tool_timings",
            |value: &mut ConversationSnapshot| {
                value.tool_timings.insert(
                    "call-2".into(),
                    ObservedToolTiming {
                        tool_name: "bash".into(),
                        timing: ActivityTiming::Reported {
                            elapsed: Duration::from_millis(2),
                        },
                    },
                );
            }
        );
        facet!(
            plain,
            base,
            facets,
            pending_extension_request,
            "pending_extension_request",
            |value: &mut ConversationSnapshot| {
                value.pending_extension_request.as_mut().unwrap().title = Some("changed".into())
            }
        );
        facet!(
            clock,
            base,
            facets,
            pending_extension_deadline,
            "extension_deadline_remaining_ms",
            |value: &mut ConversationSnapshot| value.pending_extension_deadline = value
                .pending_extension_deadline
                .map(|at| at + Duration::from_secs(1))
        );
        facet!(
            plain,
            base,
            facets,
            extension_statuses,
            "extension_statuses",
            |value: &mut ConversationSnapshot| {
                value
                    .extension_statuses
                    .insert("req-2".into(), "answered".into());
            }
        );
        facet!(
            plain,
            base,
            facets,
            extension_widgets,
            "extension_widgets",
            |value: &mut ConversationSnapshot| {
                value.extension_widgets.insert(
                    "widget-2".into(),
                    ExtensionWidgetState {
                        lines: vec!["other".into()],
                        placement: None,
                    },
                );
            }
        );
        facet!(
            plain,
            base,
            facets,
            subagents,
            "subagents",
            |value: &mut ConversationSnapshot| {
                value.subagents.as_mut().unwrap().version = 2;
            }
        );
        facet!(
            plain,
            base,
            facets,
            subagent_observation,
            "subagent_observation",
            |value: &mut ConversationSnapshot| value.subagent_observation.connected = true
        );
        facet!(
            plain,
            base,
            facets,
            subagent_protocol_error,
            "subagent_protocol_error",
            |value: &mut ConversationSnapshot| value.subagent_protocol_error = Some("bad".into())
        );
        facet!(
            plain,
            base,
            facets,
            session_liveness,
            "session_liveness",
            |value: &mut ConversationSnapshot| {
                value.session_liveness.as_mut().unwrap().active = false;
            }
        );
        facet!(
            plain,
            base,
            facets,
            subagent_status_uncertain,
            "subagent_status_uncertain",
            |value: &mut ConversationSnapshot| value.subagent_status_uncertain = true
        );
        facet!(
            plain,
            base,
            facets,
            extension_title,
            "extension_title",
            |value: &mut ConversationSnapshot| value.extension_title = Some("changed".into())
        );
        facet!(
            plain,
            base,
            facets,
            phase,
            "phase",
            |value: &mut ConversationSnapshot| value.phase = ConversationPhase::WaitingForInput
        );
        facet!(
            plain,
            base,
            facets,
            last_entry_id,
            "last_entry_id",
            |value: &mut ConversationSnapshot| value.last_entry_id = Some("changed".into())
        );
        facet!(
            plain,
            base,
            facets,
            leaf_id,
            "leaf_id",
            |value: &mut ConversationSnapshot| value.leaf_id = Some("changed".into())
        );
        facet!(
            plain,
            base,
            facets,
            current_provider,
            "current_provider",
            |value: &mut ConversationSnapshot| value.current_provider = Some("other".into())
        );
        facet!(
            plain,
            base,
            facets,
            current_model,
            "current_model",
            |value: &mut ConversationSnapshot| value.current_model = Some("other".into())
        );
        facet!(
            plain,
            base,
            facets,
            current_thinking_level,
            "current_thinking_level",
            |value: &mut ConversationSnapshot| value.current_thinking_level = Some("low".into())
        );
        facet!(
            plain,
            base,
            facets,
            context_tokens,
            "context_tokens",
            |value: &mut ConversationSnapshot| value.context_tokens = Some(200)
        );
        facet!(
            plain,
            base,
            facets,
            usage,
            "usage",
            |value: &mut ConversationSnapshot| {
                value.usage.as_mut().unwrap().context_window = Some(2_000)
            }
        );
        facet!(
            plain,
            base,
            facets,
            history_entries,
            "history_entries",
            |value: &mut ConversationSnapshot| value.history_entries.push(EntryMeta::new(
                Some("h2".into()),
                None,
                None,
                json!({})
            ))
        );
        facet!(
            plain,
            base,
            facets,
            hidden_history_entries,
            "hidden_history_entries",
            |value: &mut ConversationSnapshot| std::sync::Arc::make_mut(
                &mut value.hidden_history_entries
            )
            .push(json!({"hidden": 2}).into())
        );
        facet!(
            plain,
            base,
            facets,
            hidden_live_messages,
            "hidden_live_messages",
            |value: &mut ConversationSnapshot| value
                .hidden_live_messages
                .push(message("live-2", "hidden", 10))
        );
        facet!(
            plain,
            base,
            facets,
            pending_appended_entries,
            "pending_appended_entries",
            |value: &mut ConversationSnapshot| {
                value.pending_appended_entries.push(SessionEntry {
                    meta: EntryMeta::new(Some("entry-2".into()), None, None, json!({})),
                    kind: SessionEntryKind::Usage,
                })
            }
        );
        facet!(
            plain,
            base,
            facets,
            pending_history_updates,
            "pending_history_updates",
            |value: &mut ConversationSnapshot| {
                value.pending_history_updates.push(SessionEntry {
                    meta: EntryMeta::new(Some("entry-2".into()), None, None, json!({})),
                    kind: SessionEntryKind::Usage,
                })
            }
        );
        facet!(
            plain,
            base,
            facets,
            observation_watermark,
            "observation_watermark",
            |value: &mut ConversationSnapshot| value.observation_watermark += 1
        );

        assert_eq!(facets, 34, "all conversation facets must be exercised");
    }

    #[test]
    fn streaming_only_session_update_excludes_the_timeline() {
        let before = session_snapshot(rich_snapshot());
        let mut after = before.clone();
        after.conversation.streaming_hidden = true;
        after.conversation.streaming = Some(StreamingMessage {
            closed: true,
            ..Default::default()
        });
        let update =
            WireSessionUpdate::between_with_stream_delta(&before, &after, 3, None).unwrap();
        assert_eq!(update.base_revision, 3);
        let encoded = serde_json::to_value(&update).unwrap();
        assert!(encoded.get("transcript").is_none());
        assert!(encoded.get("settings").is_none());
        let conversation = encoded
            .get("conversation")
            .expect("conversation patch is present");
        assert!(conversation.get("timeline").is_none(), "{conversation}");
        let fields = conversation["fields"].as_object().unwrap();
        assert_eq!(fields.len(), 2, "{fields:?}");
        assert!(fields.contains_key("streaming"));
        assert!(fields.contains_key("streaming_hidden"));
        assert!(!encoded.to_string().contains("timeline"), "{encoded}");
        let decoded: WireSessionUpdate = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded.apply(&before).unwrap(), after);
    }
}

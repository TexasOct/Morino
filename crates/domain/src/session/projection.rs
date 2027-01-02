use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{
    activity::{
        ActivityItem, ActivityKind, ActivityState, DetachedActivityKind, DetachedActivitySnapshot,
        DetachedActivityState, ObservedToolTiming, ToolActivityProjection,
    },
    conversation::{
        ConversationDrafts, ConversationPhase, DiagnosticOrigin, ExtensionWidgetState,
        HistoryApplyMode, HistoryEffect, MarkerKind, TimelineItem, TimelineMarker, TimelineSource,
        UnknownTimelineItem,
    },
    event::SessionEvent,
    history::{
        CanonicalEntryKind, EntryMeta, HistoryBatch, HistoryRaw, SessionEntry, SessionEntryKind,
    },
    message::{ContentBlock, ExtensionRequest, MessageRole, MessageVisibility, NormalizedMessage},
    plan::SessionPlan,
    reading::{HistoryView, LiveRevision, SessionReadingLayers, SlotId},
    subagents::{
        SessionLiveness, SubagentEvent, SubagentSnapshot, observation::RetainedObservation,
    },
    tool::ToolPresentation,
    usage::UsageSnapshot,
};

mod admission;
mod appended;
mod canonical_branch;
mod compaction;
mod order;
mod read;
mod stream_blocks;
mod streaming;

pub use admission::{PreviewAdmissionError, PreviewBudget, PreviewUsage};
pub use stream_blocks::{StreamingBlock, StreamingBlocks, StreamingText};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamingMessage {
    /// Local message identity and placement; content lives in sparse `blocks`.
    pub message: Option<NormalizedMessage>,
    /// Retained partial evidence after confirmed loss of runtime authority.
    pub closed: bool,
    pub state: Option<ActivityState>,
    pub blocks: StreamingBlocks,
    pub tool_presentations: BTreeMap<String, ToolPresentation>,
    pub result_presentation: Option<ToolPresentation>,
}

/// Counts of items evicted or stripped during one hot-window trim pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotWindowTrim {
    pub timeline_removed: usize,
    pub raw_entries_stripped: usize,
    pub activities_pruned: usize,
    pub hidden_removed: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ConversationState {
    pub timeline: Vec<TimelineItem>,
    /// Local first-observation positions, parallel to `timeline`; None is saved history.
    pub timeline_sequences: Vec<Option<u64>>,
    /// Previews switched out by a newer start, never history receipts. Anonymous
    /// drafts here are closed, interrupted display-only evidence and are never
    /// resumable through producer identity.
    pub suspended_streams: Vec<StreamingMessage>,
    pub hook_retention: Option<super::hook::HookRetention>,
    pub plan: Option<SessionPlan>,
    pub work_started_at: Option<Instant>,
    pub streaming: Option<StreamingMessage>,
    pub streaming_hidden: bool,
    pub steering_queue: Vec<String>,
    pub follow_up_queue: Vec<String>,
    pub activities: BTreeMap<String, ActivityItem>,
    /// Local tool-call observations keyed by tool call ID; not detached run durations.
    pub tool_timings: BTreeMap<String, ObservedToolTiming>,
    pub pending_extension_request: Option<ExtensionRequest>,
    pub pending_extension_deadline: Option<Instant>,
    pub extension_statuses: BTreeMap<String, String>,
    pub extension_widgets: BTreeMap<String, ExtensionWidgetState>,
    pub subagents: Option<SubagentSnapshot>,
    pub subagent_observation: RetainedObservation,
    pub subagent_protocol_error: Option<String>,
    pub session_liveness: Option<SessionLiveness>,
    pub subagent_status_uncertain: bool,
    pub extension_title: Option<String>,
    pub drafts: ConversationDrafts,
    pub phase: ConversationPhase,
    pub last_entry_id: Option<String>,
    pub leaf_id: Option<String>,
    pub current_provider: Option<String>,
    pub current_model: Option<String>,
    pub current_thinking_level: Option<String>,
    /// Adapter-defined current context occupancy, not cumulative consumption.
    pub context_tokens: Option<u64>,
    pub usage: Option<UsageSnapshot>,
    pub history_entries: Vec<EntryMeta>,
    /// Shared with snapshots; appending copies at most the payload handles.
    pub hidden_history_entries: Arc<Vec<HistoryRaw>>,
    pub hidden_live_messages: Vec<NormalizedMessage>,
    /// Layered durable cursor ledger and generation-fenced live slot state.
    reading_layers: SessionReadingLayers,
    /// Observations not yet covered by a correlated, ordered history response.
    pending_appended_entries: Vec<SessionEntry>,
    /// Provisional entries emitted on a prior generation, retired once the newly
    /// attached generation delivers an authoritative `Full` history batch.
    pre_attach_pending_count: usize,
    /// Existing-ID observations awaiting an identical correlated history read.
    pending_history_updates: Vec<SessionEntry>,
    /// Local observations whose end did not carry the full preview body.
    /// Never serialized: a snapshot is not authority to retire a preview.
    awaiting_preview_history: HashSet<u64>,
    settled_preview_ends: VecDeque<u64>,
    next_compaction: u64,
    next_observation_sequence: u64,
    // AgentEnd closes the output before AgentSettled closes the measured clock.
    work_end_sequence: Option<u64>,
    /// Confirmed timeline items evicted from the daemon's in-memory hot window.
    trimmed_timeline_items: u64,
    /// Hidden history entries evicted from the daemon's in-memory hot window.
    trimmed_hidden_entries: u64,
}

struct WorkBoundary {
    anchor: Option<TimelineItem>,
    occurrence: usize,
    item: TimelineItem,
    sequence: Option<u64>,
}

/// Completion evidence sampled from the full conversation before clipping the reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkCompletion {
    pub duration: Duration,
    pub failed: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkCompletionRepr {
    seconds: u64,
    nanos: u32,
    failed: bool,
}

impl Serialize for WorkCompletion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WorkCompletionRepr {
            seconds: self.duration.as_secs(),
            nanos: self.duration.subsec_nanos(),
            failed: self.failed,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WorkCompletion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let repr = WorkCompletionRepr::deserialize(deserializer)?;
        if repr.nanos >= 1_000_000_000 {
            return Err(serde::de::Error::custom("invalid work completion duration"));
        }
        Ok(Self {
            duration: Duration::new(repr.seconds, repr.nanos),
            failed: repr.failed,
        })
    }
}

impl WorkCompletion {
    pub fn observe(
        state: &ConversationState,
        runtime: &super::catalog::RuntimeState,
    ) -> Option<Self> {
        if !state.phase.is_finished()
            || !matches!(
                runtime,
                super::catalog::RuntimeState::Idle | super::catalog::RuntimeState::Dormant
            )
        {
            return None;
        }
        let answer = state.timeline.iter().rev().find_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if matches!(message.role, MessageRole::User | MessageRole::Assistant) =>
            {
                Some(message)
            }
            _ => None,
        });
        let failed = state.phase == ConversationPhase::Failed
            || answer.is_some_and(|message| message.was_failed());
        if answer.is_some_and(|message| message.was_aborted())
            || !(failed || answer.is_some_and(|message| message.role == MessageRole::Assistant))
        {
            return None;
        }
        state.timeline.iter().rev().find_map(|item| match item {
            TimelineItem::WorkDuration(duration) => Some(Self {
                duration: *duration,
                failed,
            }),
            _ => None,
        })
    }
}

/// Authoritative projection for observers, excluding unsubmitted client drafts.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationSnapshot {
    pub work_completion: Option<WorkCompletion>,
    pub timeline: Vec<TimelineItem>,
    pub timeline_sequences: Vec<Option<u64>>,
    pub suspended_streams: Vec<StreamingMessage>,
    pub hook_retention: Option<super::hook::HookRetention>,
    pub plan: Option<SessionPlan>,
    pub work_started_at: Option<Instant>,
    pub streaming: Option<StreamingMessage>,
    pub streaming_hidden: bool,
    pub steering_queue: Vec<String>,
    pub follow_up_queue: Vec<String>,
    pub activities: BTreeMap<String, ActivityItem>,
    /// Local tool-call observations keyed by tool call ID; not detached run durations.
    pub tool_timings: BTreeMap<String, ObservedToolTiming>,
    pub pending_extension_request: Option<ExtensionRequest>,
    pub pending_extension_deadline: Option<Instant>,
    pub extension_statuses: BTreeMap<String, String>,
    pub extension_widgets: BTreeMap<String, ExtensionWidgetState>,
    pub subagents: Option<SubagentSnapshot>,
    pub subagent_observation: RetainedObservation,
    pub subagent_protocol_error: Option<String>,
    pub session_liveness: Option<SessionLiveness>,
    pub subagent_status_uncertain: bool,
    pub extension_title: Option<String>,
    pub phase: ConversationPhase,
    pub last_entry_id: Option<String>,
    pub leaf_id: Option<String>,
    pub current_provider: Option<String>,
    pub current_model: Option<String>,
    pub current_thinking_level: Option<String>,
    pub context_tokens: Option<u64>,
    pub usage: Option<UsageSnapshot>,
    pub history_entries: Vec<EntryMeta>,
    pub hidden_history_entries: Arc<Vec<HistoryRaw>>,
    pub hidden_live_messages: Vec<NormalizedMessage>,
    /// Committed observations not yet covered by the ordered history cursor.
    pub pending_appended_entries: Vec<SessionEntry>,
    pub pending_history_updates: Vec<SessionEntry>,
    pub durable_view: HistoryView,
    pub live_revision: LiveRevision,
    pub observation_watermark: u64,
}

impl From<&ConversationState> for ConversationSnapshot {
    fn from(state: &ConversationState) -> Self {
        Self {
            work_completion: None,
            timeline: state.timeline.clone(),
            timeline_sequences: state.timeline_sequences.clone(),
            suspended_streams: state.suspended_streams.clone(),
            plan: state.plan.clone(),
            work_started_at: state.work_started_at,
            streaming: state.streaming.clone(),
            streaming_hidden: state.streaming_hidden,
            steering_queue: state.steering_queue.clone(),
            follow_up_queue: state.follow_up_queue.clone(),
            activities: state.activities.clone(),
            tool_timings: state.tool_timings.clone(),
            pending_extension_request: state.pending_extension_request.clone(),
            pending_extension_deadline: state.pending_extension_deadline,
            extension_statuses: state.extension_statuses.clone(),
            extension_widgets: state.extension_widgets.clone(),
            subagents: state.subagents.clone(),
            subagent_observation: state.subagent_observation.clone(),
            subagent_protocol_error: state.subagent_protocol_error.clone(),
            session_liveness: state.session_liveness,
            subagent_status_uncertain: state.subagent_status_uncertain,
            extension_title: state.extension_title.clone(),
            phase: state.phase.clone(),
            last_entry_id: state.last_entry_id.clone(),
            leaf_id: state.leaf_id.clone(),
            current_provider: state.current_provider.clone(),
            current_model: state.current_model.clone(),
            current_thinking_level: state.current_thinking_level.clone(),
            context_tokens: state.context_tokens,
            usage: state.usage.clone(),
            hook_retention: state.hook_retention.clone(),
            history_entries: state.history_entries.clone(),
            hidden_history_entries: state.hidden_history_entries.clone(),
            hidden_live_messages: state.hidden_live_messages.clone(),
            pending_appended_entries: state.pending_appended_entries.clone(),
            pending_history_updates: state.pending_history_updates.clone(),
            durable_view: state.reading_layers.durable.view(),
            live_revision: state.reading_layers.live.live_revision(),
            observation_watermark: state.next_observation_sequence,
        }
    }
}

fn provisional_timeline_start_in(
    timeline: &[TimelineItem],
    pending_appended: &[SessionEntry],
    pending_updates: &[SessionEntry],
) -> Option<usize> {
    timeline.iter().position(|item| {
        let unconfirmed_source = match item {
            TimelineItem::Message(_) => true,
            TimelineItem::Compaction(compaction) => compaction.source == TimelineSource::Live,
            TimelineItem::Marker(marker) => marker.source == TimelineSource::Live,
            TimelineItem::Unknown(unknown) => unknown.source == TimelineSource::Live,
            _ => false,
        };
        unconfirmed_source
            || appended::belongs_to_pending(item, pending_appended)
            || appended::belongs_to_pending(item, pending_updates)
    })
}

impl ConversationSnapshot {
    /// Earliest timeline position whose rows are provisional or live rather than
    /// confirmed history. A bounded observer window must retain this suffix
    /// whole: these rows have no confirmed history page to recover them from.
    pub fn provisional_timeline_start(&self) -> Option<usize> {
        provisional_timeline_start_in(
            &self.timeline,
            &self.pending_appended_entries,
            &self.pending_history_updates,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectionSource {
    History,
    Live,
}

impl ConversationState {
    /// Replace observed facts while preserving drafts owned by this client.
    pub fn replace_observation(&mut self, snapshot: ConversationSnapshot) {
        let ConversationSnapshot {
            work_completion: _,
            timeline,
            timeline_sequences,
            suspended_streams,
            observation_watermark,
            hook_retention,
            plan,
            work_started_at,
            streaming,
            streaming_hidden,
            steering_queue,
            follow_up_queue,
            activities,
            tool_timings,
            pending_extension_request,
            pending_extension_deadline,
            extension_statuses,
            extension_widgets,
            subagents,
            subagent_observation,
            subagent_protocol_error,
            session_liveness,
            subagent_status_uncertain,
            extension_title,
            phase,
            last_entry_id,
            leaf_id,
            current_provider,
            current_model,
            current_thinking_level,
            context_tokens,
            usage,
            history_entries,
            hidden_history_entries,
            hidden_live_messages,
            pending_appended_entries,
            pending_history_updates,
            durable_view,
            live_revision,
        } = snapshot;
        let pending_ids: HashSet<&str> = pending_appended_entries
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref().filter(|id| !id.is_empty()))
            .collect();
        let next_compaction = timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Compaction(item) => Some(item.id),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let next_observation_sequence = activities
            .values()
            .filter_map(|activity| activity.start_sequence)
            .max()
            .unwrap_or(0)
            .max(observation_watermark)
            .max(self.next_observation_sequence);
        let mut reading_layers = SessionReadingLayers::new();
        reading_layers
            .durable
            .restore_from_snapshot(durable_view, &history_entries, &pending_ids);
        reading_layers.live.restore_live_revision(live_revision);
        for id in pending_ids {
            reading_layers
                .live
                .upsert_slot(SlotId::new(format!("entry:{id}")), Some(id.to_owned()));
        }
        *self = Self {
            timeline,
            timeline_sequences,
            suspended_streams,
            hook_retention,
            plan,
            work_started_at,
            streaming,
            streaming_hidden,
            steering_queue,
            follow_up_queue,
            activities,
            tool_timings,
            pending_extension_request,
            pending_extension_deadline,
            extension_statuses,
            extension_widgets,
            subagents,
            subagent_observation,
            subagent_protocol_error,
            session_liveness,
            subagent_status_uncertain,
            extension_title,
            drafts: std::mem::take(&mut self.drafts),
            phase,
            last_entry_id,
            leaf_id,
            current_provider,
            current_model,
            current_thinking_level,
            context_tokens,
            usage,
            history_entries,
            hidden_history_entries,
            hidden_live_messages,
            reading_layers,
            pending_appended_entries,
            pre_attach_pending_count: 0,
            pending_history_updates,
            awaiting_preview_history: HashSet::new(),
            settled_preview_ends: VecDeque::new(),
            next_compaction,
            next_observation_sequence,
            work_end_sequence: None,
            trimmed_timeline_items: 0,
            trimmed_hidden_entries: 0,
        };
    }

    /// Work retained by extensions independently of the parent's busy state.
    pub fn has_retained_extension_work(&self) -> bool {
        read::has_retained_extension_work(
            self.session_liveness,
            self.subagent_status_uncertain,
            self.subagents.as_ref(),
        )
    }

    /// True when an explicit close must ask the user before dropping work.
    ///
    /// Provider-observed parent activity and a descendant snapshot that still
    /// blocks parent retirement both qualify. An uncertain or malformed
    /// descendant report does not: it only suspends automatic retirement,
    /// which healthy started runtimes no longer perform.
    pub fn requires_close_confirmation(&self) -> bool {
        self.session_liveness
            .is_some_and(|liveness| liveness.active)
            || self
                .subagents
                .as_ref()
                .is_some_and(SubagentSnapshot::blocks_parent_retirement)
    }

    pub fn is_idle(&self) -> bool {
        read::is_idle(
            &self.phase,
            self.pending_extension_request.is_some(),
            &self.steering_queue,
            &self.follow_up_queue,
            &self.activities,
        )
    }

    pub fn blocks_archive(&self) -> bool {
        !self.steering_queue.is_empty()
            || !self.follow_up_queue.is_empty()
            || self.pending_extension_request.is_some()
            || self.has_retained_extension_work()
            || self.activities.values().any(|activity| {
                matches!(
                    activity.state,
                    ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput
                )
            })
    }

    pub fn expire_extension_request(&mut self, now: Instant) -> bool {
        if self
            .pending_extension_deadline
            .is_none_or(|deadline| deadline > now)
        {
            return false;
        }
        let Some(request) = self.pending_extension_request.take() else {
            self.pending_extension_deadline = None;
            return false;
        };
        self.pending_extension_deadline = None;
        self.phase = ConversationPhase::Streaming;
        let sequence = self.next_sequence();
        self.timeline_sequences.resize(self.timeline.len(), None);
        self.timeline_sequences.push(sequence);
        self.timeline.push(TimelineItem::Diagnostic {
            message: format!(
                "Extension request {} expired before a response was sent",
                request.id
            ),
            origin: DiagnosticOrigin::Unspecified,
        });
        true
    }

    pub fn reset_history_projection(&mut self) {
        self.awaiting_preview_history.clear();
        self.settled_preview_ends.clear();
        self.retain_timeline(|item| match item {
            TimelineItem::Hook(hook) => hook.live,
            TimelineItem::HookRetention(retained) => retained.live,
            _ => !item.is_history_derived(),
        });
        self.hook_retention = self.hook_retention.take().filter(|retained| retained.live);
        self.activities
            .retain(|_, activity| !activity.history_derived);
        self.last_entry_id = None;
        self.leaf_id = None;
        self.current_provider = None;
        self.current_model = None;
        self.current_thinking_level = None;
        self.context_tokens = None;
        self.usage = None;
        self.history_entries.clear();
        if let Some(entries) = Arc::get_mut(&mut self.hidden_history_entries) {
            entries.clear();
        } else {
            self.hidden_history_entries = Arc::default();
        }
        self.pending_appended_entries.clear();
        self.pre_attach_pending_count = 0;
        self.pending_history_updates.clear();
        self.trimmed_timeline_items = 0;
        self.trimmed_hidden_entries = 0;
        self.reading_layers.durable.clear_entries_preserving_epoch();
    }

    /// Earliest provisional/live timeline index that must not be trimmed from
    /// the in-memory hot window because no confirmed page store backs it yet.
    pub fn provisional_timeline_start(&self) -> Option<usize> {
        provisional_timeline_start_in(
            &self.timeline,
            &self.pending_appended_entries,
            &self.pending_history_updates,
        )
    }

    /// `(trimmed_timeline_items, trimmed_hidden_entries)` removed from this
    /// hot window so downstream snapshots can report an incomplete reading
    /// window without double-counting retained `history_entries` metadata.
    pub fn trimmed_window(&self) -> Option<(u64, u64)> {
        (self.trimmed_timeline_items > 0 || self.trimmed_hidden_entries > 0)
            .then_some((self.trimmed_timeline_items, self.trimmed_hidden_entries))
    }

    /// Bound daemon-side resident memory for a session backed by disk or a
    /// durable page store. Confirmed ancestry skeletons in `history_entries`
    /// stay intact so canonical branch proof and read-state cursors remain exact.
    pub fn trim_hot_window(
        &mut self,
        max_timeline_items: usize,
        max_hidden_entries: usize,
        strip_old_entry_raw: bool,
    ) -> HotWindowTrim {
        let mut trim = HotWindowTrim::default();

        // 1. Trim confirmed timeline prefix only, never cutting into provisional/live items.
        let normal_cut = self.timeline.len().saturating_sub(max_timeline_items);
        let cut = self
            .provisional_timeline_start()
            .map_or(normal_cut, |provisional| normal_cut.min(provisional));
        if cut > 0 {
            self.timeline.drain(..cut);
            let seq_cut = cut.min(self.timeline_sequences.len());
            self.timeline_sequences.drain(..seq_cut);
            self.trimmed_timeline_items = self.trimmed_timeline_items.saturating_add(cut as u64);
            trim.timeline_removed = cut;
            let shrink_floor = self.timeline.len().saturating_mul(2).max(max_timeline_items);
            if self.timeline.capacity() > shrink_floor {
                self.timeline.shrink_to_fit();
                self.timeline_sequences.shrink_to_fit();
            }
        }

        // 2. Prune completed activities & tool timings no longer referenced by hot state.
        let mut referenced_tool_ids: HashSet<String> = HashSet::new();
        for item in &self.timeline {
            if let TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg) = item {
                if let Some(id) = msg.tool_call_id.as_deref() {
                    referenced_tool_ids.insert(id.to_owned());
                }
                for block in &msg.blocks {
                    if let ContentBlock::ToolCall { id, .. } = block {
                        referenced_tool_ids.insert(id.clone());
                    }
                }
            }
        }
        for stream in self.streaming.iter().chain(&self.suspended_streams) {
            for block in stream.blocks.values() {
                if let StreamingBlock::ToolCall { id, .. } = block {
                    referenced_tool_ids.insert(id.clone());
                }
            }
        }
        let before_activities = self.activities.len();
        self.activities.retain(|id, activity| {
            let live = matches!(
                activity.state,
                ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput
            );
            live || activity.awaiting_process_exit || referenced_tool_ids.contains(id.as_str())
        });
        trim.activities_pruned = before_activities.saturating_sub(self.activities.len());
        self.tool_timings
            .retain(|id, _| self.activities.contains_key(id));

        // 3. Cap hidden_history_entries while recording removed count for reading_window.
        if self.hidden_history_entries.len() > max_hidden_entries {
            let hidden_cut = self.hidden_history_entries.len() - max_hidden_entries;
            Arc::make_mut(&mut self.hidden_history_entries).drain(..hidden_cut);
            self.trimmed_hidden_entries = self
                .trimmed_hidden_entries
                .saturating_add(hidden_cut as u64);
            trim.hidden_removed = hidden_cut;
        }

        // 4. Optionally strip opaque raw JSON on old confirmed history_entries skeletons.
        if strip_old_entry_raw {
            let mut hot_ids: HashSet<String> = self
                .pending_history_ids()
                .map(str::to_owned)
                .collect();
            for item in &self.timeline {
                match item {
                    TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg) => {
                        if let Some(id) = msg.source_entry_id.as_deref() {
                            hot_ids.insert(id.to_owned());
                        }
                    }
                    TimelineItem::Compaction(compaction) => {
                        if let Some(id) = compaction.producer_id() {
                            hot_ids.insert(id.to_owned());
                        }
                    }
                    TimelineItem::Unknown(unknown) => {
                        if let Some(id) = unknown.source_entry_id.as_deref() {
                            hot_ids.insert(id.to_owned());
                        }
                    }
                    TimelineItem::Marker(marker) => {
                        let base = marker
                            .id
                            .strip_suffix(":model")
                            .or_else(|| marker.id.strip_suffix(":thinking"))
                            .or_else(|| {
                                (marker.source == TimelineSource::History)
                                    .then(|| marker.id.rsplit_once(':').map(|(prefix, _)| prefix))
                                    .flatten()
                            });
                        if let Some(id) = base {
                            hot_ids.insert(id.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            let raw_keep_start = self.history_entries.len().saturating_sub(max_timeline_items);
            for meta in &mut self.history_entries[..raw_keep_start] {
                if !meta.raw.is_null()
                    && !meta.id.as_deref().is_some_and(|id| hot_ids.contains(id))
                {
                    let mut stripped = EntryMeta::without_raw(
                        meta.id.clone(),
                        meta.parent_id.clone(),
                        meta.timestamp.clone(),
                    );
                    stripped.canonical_kind = meta.canonical_kind;
                    *meta = stripped;
                    trim.raw_entries_stripped += 1;
                }
            }
        }

        trim
    }

    pub fn durable_view(&self) -> HistoryView {
        self.reading_layers.durable.view()
    }

    pub fn live_revision(&self) -> LiveRevision {
        self.reading_layers.live.live_revision()
    }

    pub fn reading_layers(&self) -> &SessionReadingLayers {
        &self.reading_layers
    }

    pub fn reading_layers_mut(&mut self) -> &mut SessionReadingLayers {
        &mut self.reading_layers
    }

    /// Marks currently pending `EntryAppended` observations as belonging to a
    /// previous runtime generation so the next authoritative `Full` history
    /// batch replaces them without duplicating entries across scopes.
    pub fn mark_runtime_attached_for_history_reconciliation(&mut self) {
        self.pre_attach_pending_count = self.pending_appended_entries.len();
        self.reading_layers.live.advance_generation();
    }

    pub fn apply_history_batch(
        &mut self,
        batch: HistoryBatch,
        mode: HistoryApplyMode,
    ) -> Vec<HistoryEffect> {
        // Keep local work boundaries beside their original source when Pi's
        // saved entries replace live messages. Never append every duration to
        // the end of a full replay, or invent durations for old saved history.
        let previous_order = self.capture_timeline_order();
        let durations = self.take_work_boundaries();
        let previous_usage = self.usage.clone();
        let previous_hooks = self.hook_retention.clone();
        // A captured read may predate a replacement delivered before its reply.
        // Retain that observation until the read confirms exactly its version.
        let updates = std::mem::take(&mut self.pending_history_updates);
        let pending_update_ids = updates
            .iter()
            .filter_map(|update| update.meta.id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect::<HashSet<_>>();
        let unconfirmed_updates = updates
            .into_iter()
            .filter(|update| {
                !batch
                    .entries
                    .iter()
                    .any(|entry| entry.same_unclassified(update))
            })
            .collect::<Vec<_>>();
        // Append observations may skip ordinary messages. Re-register their
        // metadata in response order, retaining timeline positions as anchors.
        let mut pending = self.take_appended_entries();
        let pre_attach = std::mem::take(&mut self.pre_attach_pending_count);
        if mode == HistoryApplyMode::Full && pre_attach > 0 && !batch.entries.is_empty() {
            let drain = pre_attach.min(pending.len());
            pending.drain(..drain);
        }
        // A response that carries both an exact row and a stale decoration of
        // the same ID is ambiguous for that ID. Keep the original observation
        // pending rather than letting an earlier exact row retire it.
        let conflicting_pending = appended::conflicting_pending_ids(&pending, &batch.entries);
        let live_projection = if mode == HistoryApplyMode::Full {
            // Unconfirmed rows are observations newer than the last history
            // response, not old authoritative history to be discarded.
            self.timeline_sequences.clear();
            let observed = std::mem::take(&mut self.timeline)
                .into_iter()
                .filter(|item| {
                    !item.is_history_derived() || appended::belongs_to_pending(item, &pending)
                        || matches!(item, TimelineItem::Compaction(c) if c.producer_id().is_some_and(|id| batch.entries.iter().any(|e| e.meta.id.as_deref() == Some(id))))
                })
                .collect::<Vec<_>>();
            // A read of the current source replaces history, not custody.
            let awaiting = std::mem::take(&mut self.awaiting_preview_history);
            let settled = std::mem::take(&mut self.settled_preview_ends);
            self.reset_history_projection();
            self.awaiting_preview_history = awaiting;
            self.settled_preview_ends = settled;
            self.timeline = observed;
            self.restore_timeline_order(&previous_order);
            // Plain tools need their local call identity available while saved
            // toolResult messages settle them. Detached snapshots keep the old
            // history-vs-live authority merge instead.
            let preserved = self
                .activities
                .iter()
                .filter(|(_, activity)| {
                    matches!(
                        activity.kind,
                        ActivityKind::BackgroundTask | ActivityKind::Subagent
                    )
                })
                .map(|(key, activity)| (key.clone(), activity.clone()))
                .collect::<BTreeMap<_, _>>();
            self.activities.retain(|_, activity| {
                !matches!(
                    activity.kind,
                    ActivityKind::BackgroundTask | ActivityKind::Subagent
                )
            });
            Some(preserved)
        } else {
            None
        };
        let history_timeline_start = self.timeline.len();
        let mut effects = Vec::new();
        // Deduplication preserves one extra metadata row for an ambiguous ID so
        // canonical-branch proof can observe the conflict without rendering it
        // twice. Index the installed metadata once to keep the loop linear.
        let mut installed_meta = HashMap::<String, usize>::new();
        let mut ambiguous_ids = HashSet::<String>::new();
        for (index, meta) in self.history_entries.iter().enumerate() {
            let Some(id) = meta.id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if installed_meta.insert(id.to_owned(), index).is_some() {
                ambiguous_ids.insert(id.to_owned());
            }
        }
        let mut response_ids = HashSet::<String>::new();
        // Only consider bodies actually present in this ordered receipt.
        let mut handoff_entries = Vec::new();
        let batch_meta_start = if mode == HistoryApplyMode::Full {
            0
        } else {
            self.history_entries.len()
        };

        for mut entry in batch.entries {
            if entry
                .meta
                .id
                .as_deref()
                .is_some_and(|id| conflicting_pending.contains(id))
            {
                continue;
            }
            entry.meta.canonical_kind = entry.kind.canonical_kind();
            if !self.awaiting_preview_history.is_empty()
                && let SessionEntryKind::Message(message) = &entry.kind
            {
                handoff_entries.push((entry.meta.clone(), message.clone()));
            }
            let Some(id) = entry
                .meta
                .id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
            else {
                self.history_entries.push(entry.meta.clone());
                self.apply_history_entry(entry, &mut effects, false);
                continue;
            };
            if !response_ids.insert(id.clone()) {
                retain_ambiguous_history_meta(
                    &mut self.history_entries,
                    &mut ambiguous_ids,
                    &id,
                    &entry.meta,
                );
                continue;
            }
            if let Some(index) = installed_meta.get(&id) {
                if self.history_entries[*index] == entry.meta {
                    continue;
                }
                if pending_update_ids.contains(&id) {
                    // The pending replacement already withholds canonical
                    // proof; a stale read must not add a second ambiguity row.
                    continue;
                }
                retain_ambiguous_history_meta(
                    &mut self.history_entries,
                    &mut ambiguous_ids,
                    &id,
                    &entry.meta,
                );
                continue;
            }
            if self.reading_layers.durable.contains_id(&id) {
                continue;
            }
            self.last_entry_id = Some(id);
            self.history_entries.push(entry.meta.clone());
            self.apply_history_entry(entry, &mut effects, false);
        }

        self.leaf_id = batch.leaf_id;
        let source_epoch = self.reading_layers.durable.source_epoch();
        let truncated = self
            .history_entries
            .first()
            .is_some_and(|first| first.parent_id.is_some());
        self.reading_layers.settle_batch(
            mode,
            source_epoch,
            &self.history_entries[batch_meta_start..],
            self.leaf_id.clone(),
            truncated,
        );
        let usage = match batch.usage {
            Some(usage) => Some(
                previous_usage
                    .filter(|previous| usage.is_older_than(previous))
                    .unwrap_or(usage),
            ),
            // Missing metadata is not an observation that usage was cleared.
            // Explicit reset still clears it; a captured history response must
            // not erase a newer live observation merely by omitting the field.
            None => previous_usage,
        };
        if let Some(usage) = usage {
            self.context_tokens = usage.context_tokens;
            self.usage = Some(usage);
        }
        // A response can have been captured before a newer append observation.
        // Keep unconfirmed entries, but never use them to advance its cursor/leaf.
        for entry in pending {
            self.project_appended_entry(entry, &mut effects, false);
        }
        self.reconcile_history_tail(history_timeline_start, mode == HistoryApplyMode::Full);
        // Observations are not ordered history entries. Merge them only after
        // replay so history cursor reconciliation cannot move or replace them.
        self.hook_retention = previous_hooks;
        let accept_hooks = batch
            .hook_retention
            .map(|retained| self.retain_hooks(retained))
            .unwrap_or(true);
        if accept_hooks {
            for hook in batch.hooks {
                self.observe_hook(hook);
            }
        }
        if let Some(live_activities) = live_projection {
            self.merge_preserved_live_activities(live_activities);
        }
        self.restore_timeline_order(&previous_order);
        for update in unconfirmed_updates {
            self.apply_history_entry_update(update);
        }
        if !handoff_entries.is_empty() {
            self.settle_ended_previews(&handoff_entries);
        }
        self.restore_work_boundaries(durations);
        effects
    }

    fn take_work_boundaries(&mut self) -> Vec<WorkBoundary> {
        let mut durations = Vec::new();
        for (index, item) in self.timeline.iter().enumerate() {
            if !matches!(item, TimelineItem::WorkDuration(_)) {
                continue;
            }
            let anchor = self.timeline[..index]
                .iter()
                .rfind(|item| !matches!(item, TimelineItem::WorkDuration(_)));
            let occurrence = anchor.map_or(0, |anchor| {
                self.timeline[..index]
                    .iter()
                    .filter(|item| Self::same_record(item, anchor))
                    .count()
            });
            durations.push(WorkBoundary {
                anchor: anchor.cloned(),
                occurrence,
                item: item.clone(),
                sequence: self.timeline_sequences.get(index).copied().flatten(),
            });
        }
        self.retain_timeline(|item| !matches!(item, TimelineItem::WorkDuration(_)));
        durations
    }

    fn same_record(a: &TimelineItem, b: &TimelineItem) -> bool {
        a == b || appended::same_projection(a, b) || appended::same_projection(b, a)
    }

    fn restore_work_boundaries(&mut self, durations: Vec<WorkBoundary>) {
        self.timeline_sequences.resize(self.timeline.len(), None);
        let mut positions = durations
            .into_iter()
            .filter_map(|boundary| {
                let mut index = match boundary.anchor {
                    Some(anchor) => self
                        .timeline
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| Self::same_record(item, &anchor))
                        .nth(boundary.occurrence.saturating_sub(1))
                        .map(|(index, _)| index + 1)?,
                    None => 0,
                };
                if let Some(end) = boundary.sequence {
                    while index < self.timeline.len() {
                        let is_user = matches!(
                            &self.timeline[index],
                            TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                                if msg.role == MessageRole::User
                        );
                        if is_user
                            || matches!(self.timeline[index], TimelineItem::WorkDuration(_))
                            || !self
                                .timeline_sequences
                                .get(index)
                                .copied()
                                .flatten()
                                .is_some_and(|seen| seen < end)
                        {
                            break;
                        }
                        index += 1;
                    }
                }
                Some((index, boundary.item, boundary.sequence))
            })
            .collect::<Vec<_>>();
        positions.sort_by_key(|(index, _, _)| *index);
        for (offset, (index, item, sequence)) in positions.into_iter().enumerate() {
            self.timeline.insert(index + offset, item);
            self.timeline_sequences.insert(index + offset, sequence);
        }
    }

    pub fn start_work(&mut self, now: Instant) -> bool {
        if self.work_started_at.is_some() {
            return false;
        }
        self.work_started_at = Some(now);
        self.work_end_sequence = None;
        true
    }

    pub fn finish_work(&mut self, now: Instant) -> bool {
        let Some(started) = self.work_started_at.take() else {
            return false;
        };
        self.timeline_sequences.resize(self.timeline.len(), None);
        let (index, sequence) = match self.work_end_sequence.take() {
            Some(end) => {
                // Keep the canonical anchor ahead of trailing observations
                // (including a queued prompt) received after AgentEnd.
                let index = self
                    .timeline_sequences
                    .iter()
                    .rposition(|seen| seen.is_none_or(|seen| seen < end))
                    .map_or(0, |index| index + 1);
                (index, Some(end))
            }
            None => (self.timeline.len(), self.next_sequence()),
        };
        self.timeline.insert(
            index,
            TimelineItem::WorkDuration(now.saturating_duration_since(started)),
        );
        self.timeline_sequences.insert(index, sequence);
        true
    }

    fn merge_preserved_live_activities(&mut self, live_activities: BTreeMap<String, ActivityItem>) {
        for (key, mut live_activity) in live_activities {
            let Some(mut history_activity) = self.activities.remove(&key) else {
                self.activities.insert(key, live_activity);
                continue;
            };

            if Self::is_terminal_activity_state(history_activity.state) {
                if history_activity.kind == live_activity.kind
                    && history_activity.label == live_activity.label
                    && history_activity.invocation_args == live_activity.invocation_args
                {
                    history_activity.start_sequence = live_activity.start_sequence;
                }
                history_activity.history_derived = false;
                if history_activity.source_tool_call_id.is_none() {
                    history_activity.source_tool_call_id =
                        live_activity.source_tool_call_id.clone();
                }
                self.activities.insert(key, history_activity);
            } else {
                live_activity.history_derived = false;
                if live_activity.source_tool_call_id.is_none() {
                    live_activity.source_tool_call_id =
                        history_activity.source_tool_call_id.clone();
                }
                self.activities.insert(key, live_activity);
            }
        }
    }

    fn is_terminal_activity_state(state: ActivityState) -> bool {
        !matches!(
            state,
            ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput
        )
    }

    fn retain_hidden_history(&mut self, raw: impl Into<HistoryRaw>) {
        Arc::make_mut(&mut self.hidden_history_entries).push(raw.into());
    }

    fn apply_history_entry(
        &mut self,
        entry: SessionEntry,
        effects: &mut Vec<HistoryEffect>,
        appended: bool,
    ) {
        let marker_id = entry
            .meta
            .id
            .clone()
            .unwrap_or_else(|| format!("history-entry-{}", self.history_entries.len()));
        // Message entries already carry their normalized source. Clone raw
        // only for the marker/hidden branches that actually retain it.
        let raw = || entry.meta.raw.value().into_owned();

        match entry.kind {
            SessionEntryKind::Message(mut message)
            | SessionEntryKind::CustomMessage(mut message)
            | SessionEntryKind::BranchSummary(mut message) => {
                if message.source_entry_id != entry.meta.id {
                    message.source_entry_id = entry.meta.id.clone();
                }
                self.reconcile_hidden_live_message(&message);
                self.project_message(message, ProjectionSource::History, &marker_id);
            }
            SessionEntryKind::Compaction(message) => {
                self.project_compaction_summary(message, appended);
            }
            SessionEntryKind::CompactionMarker => {
                self.project_compaction_marker(marker_id, raw());
            }
            SessionEntryKind::ModelChange { provider, model_id } => {
                self.current_provider = provider.clone();
                self.current_model = model_id.clone();
                let detail = match (provider, model_id) {
                    (Some(provider), Some(model)) => Some(format!("{provider} / {model}")),
                    (Some(provider), None) => Some(provider),
                    (None, Some(model)) => Some(model),
                    (None, None) => None,
                };
                self.timeline.push(TimelineItem::Marker(TimelineMarker {
                    id: format!("{marker_id}:model"),
                    kind: MarkerKind::ModelChange,
                    title: "Model changed".into(),
                    detail,
                    state: None,
                    raw: Some(raw()),
                    source: TimelineSource::History,
                }));
            }
            SessionEntryKind::ThinkingLevelChange { level } => {
                self.current_thinking_level = level.clone();
                self.timeline.push(TimelineItem::Marker(TimelineMarker {
                    id: format!("{marker_id}:thinking"),
                    kind: MarkerKind::ThinkingLevelChange,
                    title: "Thinking level changed".into(),
                    detail: level,
                    state: None,
                    raw: Some(raw()),
                    source: TimelineSource::History,
                }));
            }
            SessionEntryKind::SessionInfo { name } => {
                self.retain_hidden_history(entry.meta.raw.clone());
                effects.push(HistoryEffect::SessionName(name));
            }
            SessionEntryKind::Usage
            | SessionEntryKind::ContextMetadata
            | SessionEntryKind::CustomState { .. }
            | SessionEntryKind::Label
            | SessionEntryKind::SessionHeader => self.retain_hidden_history(entry.meta.raw.clone()),
            SessionEntryKind::Unknown { entry_type } => {
                let mut item = UnknownTimelineItem::history(entry_type, raw());
                item.source_entry_id = entry.meta.id.clone();
                self.timeline.push(TimelineItem::Unknown(item));
            }
        }
    }

    fn project_message(
        &mut self,
        mut message: NormalizedMessage,
        source: ProjectionSource,
        marker_id: &str,
    ) {
        self.inherit_observed_message(&mut message);
        if source == ProjectionSource::History {
            self.inherit_preview_order(&mut message);
        }
        for block in &message.blocks {
            if let ContentBlock::ToolCall { id, name, .. } = block
                && let Some(presentation) = message.tool_presentations.get(id)
                && let Some(activity) = self.activities.get_mut(id)
                && activity.label == *name
                && activity.state == ActivityState::Running
            {
                activity.presentation = Some(presentation.clone());
            }
        }
        if let Some(tokens) = message.context_tokens {
            self.context_tokens = Some(tokens);
        }
        let visible = message.visibility == MessageVisibility::Visible;
        if message.role == MessageRole::CompactionSummary && visible {
            let start = self.timeline.len();
            self.project_compaction_summary(message, false);
            if source == ProjectionSource::Live {
                self.reconcile_history_tail(start, false);
            }
            return;
        }

        if message.role == MessageRole::ToolResult {
            // An ID without matching tool identity is insufficient to transfer a
            // local observation onto a replayed result. Missing identity omits it.
            if source == ProjectionSource::History
                && let Some(id) = message.tool_call_id.as_ref()
                && self.tool_timings.get(id).is_some_and(|observed| {
                    message.tool_name.as_deref() != Some(observed.tool_name.as_str())
                        || matches!(
                            observed.timing,
                            super::activity::ActivityTiming::Running { .. }
                        )
                })
            {
                self.tool_timings.remove(id);
            }
            self.apply_tool_result(
                &message.raw.value(),
                message.tool_call_id.as_deref(),
                message.tool_name.as_deref(),
                message.state,
                source,
                // An errored result cannot confirm a detached launch, even
                // when it carries a stale structured snapshot.
                message
                    .detached_tool
                    .clone()
                    .filter(|_| !message.is_error && !message.was_failed()),
            );
        }

        if message.role == MessageRole::ToolResult
            && let Some(id) = &message.tool_call_id
            && let Some(activity) = self.activities.get_mut(id)
            && message.tool_name.as_deref() == Some(activity.label.as_str())
        {
            if let Some(result) = &message.result_presentation {
                if let Some(invocation) = &mut activity.presentation {
                    invocation.state = result.state;
                } else {
                    activity.presentation = Some(result.clone());
                }
            }
            activity.output = Some(message.blocks.clone());
            activity.output_final = true;
        }
        if let Some(snapshots) = message.detached_custom.clone() {
            for snapshot in snapshots {
                if visible && Self::is_terminal_detached_state(&snapshot.state) {
                    self.push_detached_marker(&snapshot, source, marker_id);
                }
                self.upsert_detached_activity(snapshot, source);
            }
            if !visible {
                self.retain_hidden_message(message, source);
            }
            return;
        }

        if !visible {
            self.retain_hidden_message(message, source);
            return;
        }

        if source == ProjectionSource::Live && self.live_message_is_canonical_duplicate(&message) {
            return;
        }
        self.timeline.push(match source {
            ProjectionSource::History => TimelineItem::HistoryMessage(message),
            ProjectionSource::Live => TimelineItem::Message(message),
        });
    }

    /// A confirmed canonical row can already own this live end's local order.
    /// Suppress only that redundant render row; this is not content deduplication
    /// and every earlier projection side effect has already run.
    fn live_message_is_canonical_duplicate(&self, message: &NormalizedMessage) -> bool {
        let Some(sequence) = message.observation_sequence else {
            return false;
        };
        if !matches!(
            message.role,
            MessageRole::User | MessageRole::Assistant | MessageRole::ToolResult
        ) {
            return false;
        }
        let Some(producer) = message
            .producer_message_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        else {
            return false;
        };
        let mut candidates = self.timeline.iter().filter_map(|item| {
            let TimelineItem::HistoryMessage(history) = item else {
                return None;
            };
            (history
                .producer_message_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
                && history.producer_message_id.as_deref() == Some(producer)
                && history.role == message.role
                && history.tool_call_id == message.tool_call_id
                && history.tool_name == message.tool_name)
                .then_some(history)
        });
        let Some(history) = candidates.next() else {
            return false;
        };
        if candidates.next().is_some() {
            return false;
        }
        let Some(source_id) = history
            .source_entry_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        else {
            return false;
        };
        if history.observation_sequence != Some(sequence) {
            return false;
        }
        let mut metadata = self
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some(source_id));
        let Some(meta) = metadata.next() else {
            return false;
        };
        if metadata.next().is_some() || meta.canonical_kind != CanonicalEntryKind::Message {
            return false;
        }
        if self
            .pending_appended_entries
            .iter()
            .any(|entry| entry.meta.id.as_deref() == Some(source_id))
            || self
                .pending_history_updates
                .iter()
                .any(|entry| entry.meta.id.as_deref() == Some(source_id))
        {
            return false;
        }
        TimelineItem::HistoryMessage(history.clone())
            .replaces_live_projection(&TimelineItem::Message(message.clone()))
    }

    fn retain_hidden_message(&mut self, message: NormalizedMessage, source: ProjectionSource) {
        match source {
            ProjectionSource::History => self.retain_hidden_history(message.raw.clone()),
            ProjectionSource::Live => self.hidden_live_messages.push(message),
        }
    }

    /// Stop tracking native exits without fabricating a completion receipt.
    pub fn clear_pending_tool_process_exits(&mut self) {
        for activity in self.activities.values_mut() {
            if activity.awaiting_process_exit {
                activity.awaiting_process_exit = false;
            }
        }
    }

    fn accepts_tool_annotations(activity: &ActivityItem) -> bool {
        matches!(
            activity.state,
            ActivityState::Queued | ActivityState::Running
        ) || activity.awaiting_process_exit
    }

    fn apply_tool_result(
        &mut self,
        payload: &Value,
        tool_call_id: Option<&str>,
        tool_name: Option<&str>,
        state: Option<ActivityState>,
        source: ProjectionSource,
        projection: Option<ToolActivityProjection>,
    ) {
        let Some(projection) = projection else {
            self.finish_tool_activity(tool_call_id, tool_name, payload, state);
            return;
        };

        if projection.replaces_tool_activity {
            if let Some(tool_call_id) = tool_call_id
                && self
                    .activities
                    .get(tool_call_id)
                    .is_some_and(|activity| tool_name == Some(activity.label.as_str()))
            {
                self.activities.remove(tool_call_id);
            }
        } else {
            self.finish_tool_activity(tool_call_id, tool_name, payload, state);
        }
        for snapshot in projection.snapshots {
            self.upsert_detached_activity(snapshot, source);
        }
    }

    fn finish_tool_activity(
        &mut self,
        tool_call_id: Option<&str>,
        tool_name: Option<&str>,
        payload: &Value,
        state: Option<ActivityState>,
    ) {
        let Some(tool_call_id) = tool_call_id else {
            return;
        };
        if let Some(activity) = self.activities.get_mut(tool_call_id)
            && tool_name == Some(activity.label.as_str())
        {
            activity.latest = Some(payload.clone());
            if let Some(state) = state {
                activity.state = state;
            }
        }
    }

    fn upsert_detached_activity(
        &mut self,
        snapshot: DetachedActivitySnapshot,
        source: ProjectionSource,
    ) {
        let key = snapshot.key();
        let kind = match snapshot.kind {
            DetachedActivityKind::BackgroundTask => ActivityKind::BackgroundTask,
            DetachedActivityKind::Subagent => ActivityKind::Subagent,
        };
        let state = Self::detached_activity_state(&snapshot.state);
        let history_derived = source == ProjectionSource::History;

        if let Some(activity) = self.activities.get_mut(&key) {
            // A terminal notification can arrive before its launch history or a
            // delayed status response. Neither should reopen the detached run.
            if Self::is_terminal_activity_state(activity.state)
                && !Self::is_terminal_activity_state(state)
            {
                if activity.source_tool_call_id.is_none() {
                    activity.source_tool_call_id = snapshot.source_tool_call_id;
                }
                activity.history_derived &= history_derived;
                return;
            }
            activity.label = snapshot.label;
            activity.kind = kind;
            activity.state = state;
            activity.external_id = Some(snapshot.external_id);
            if activity.source_tool_call_id.is_none() {
                activity.source_tool_call_id = snapshot.source_tool_call_id;
            }
            activity.latest = Some(snapshot.details);
            activity.history_derived &= history_derived;
            return;
        }

        self.activities.insert(key.clone(), {
            let mut activity =
                ActivityItem::new(key, snapshot.label, kind, state, Some(snapshot.details));
            activity.external_id = Some(snapshot.external_id);
            activity.source_tool_call_id = snapshot.source_tool_call_id;
            activity.history_derived = history_derived;
            activity
        });
    }

    fn push_detached_marker(
        &mut self,
        snapshot: &DetachedActivitySnapshot,
        source: ProjectionSource,
        marker_id: &str,
    ) {
        let kind = match snapshot.kind {
            DetachedActivityKind::BackgroundTask => MarkerKind::BackgroundTask,
            DetachedActivityKind::Subagent => MarkerKind::Subagent,
        };
        let state = Self::detached_activity_state(&snapshot.state);
        let outcome = match state {
            ActivityState::Succeeded => "completed",
            ActivityState::Failed => "failed",
            ActivityState::Cancelled => "cancelled",
            ActivityState::Interrupted => "interrupted",
            ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput => {
                "updated"
            }
        };
        self.timeline.push(TimelineItem::Marker(TimelineMarker {
            id: format!("{marker_id}:{}", snapshot.key()),
            kind,
            title: format!("{} {outcome}", snapshot.kind.label()),
            detail: Some(format!("{} | {}", snapshot.label, snapshot.external_id)),
            state: Some(state),
            raw: Some(snapshot.details.clone()),
            source: match source {
                ProjectionSource::History => TimelineSource::History,
                ProjectionSource::Live => TimelineSource::Live,
            },
        }));
    }

    fn detached_activity_state(state: &DetachedActivityState) -> ActivityState {
        match state {
            DetachedActivityState::Queued => ActivityState::Queued,
            DetachedActivityState::Running => ActivityState::Running,
            DetachedActivityState::Succeeded => ActivityState::Succeeded,
            DetachedActivityState::Failed => ActivityState::Failed,
            DetachedActivityState::Cancelled => ActivityState::Cancelled,
            DetachedActivityState::Interrupted => ActivityState::Interrupted,
        }
    }

    fn is_terminal_detached_state(state: &DetachedActivityState) -> bool {
        !matches!(
            state,
            DetachedActivityState::Queued | DetachedActivityState::Running
        )
    }

    pub fn apply(&mut self, event: impl Into<SessionEvent>) {
        self.apply_with_preview_retention(event.into(), false);
    }

    /// Shared reducer path; the retention flag is opt-in preview admission's
    /// no-eviction mode and never changes the legacy public behavior.
    fn apply_with_preview_retention(&mut self, event: SessionEvent, retain_all_previews: bool) {
        // History reconciles its own locations; ordinary events only append or
        // update existing rows (hook retention explicitly keeps the sidecar aligned).
        let start = self.timeline.len();
        self.apply_event(event, retain_all_previews);
        self.stamp_timeline_tail(start);
    }

    fn apply_event(&mut self, event: SessionEvent, retain_all_previews: bool) {
        use super::message::MessageDelta;

        match event {
            SessionEvent::EntryAppended { entry } => {
                self.apply_appended_entry(entry);
            }
            SessionEvent::UsageUpdated(usage) => {
                if !self
                    .usage
                    .as_ref()
                    .is_some_and(|previous| usage.is_older_than(previous))
                {
                    self.context_tokens = usage.context_tokens;
                    self.usage = Some(usage);
                }
            }
            SessionEvent::SessionInfoChanged { .. } => {}
            SessionEvent::ThinkingLevelChanged { level } => {
                self.current_thinking_level = Some(level)
            }
            SessionEvent::AgentStart => {
                self.work_end_sequence = None;
                self.phase = ConversationPhase::Streaming;
            }
            SessionEvent::AgentSettled => {
                self.interrupt_compaction();
                if self.phase != ConversationPhase::Failed {
                    self.phase = ConversationPhase::Settled;
                }
                self.pending_extension_request = None;
                self.pending_extension_deadline = None;
            }
            SessionEvent::AgentEnd { will_retry } => {
                if will_retry {
                    self.work_end_sequence = None;
                } else if self.work_started_at.is_some() && self.work_end_sequence.is_none() {
                    self.work_end_sequence = self.next_sequence();
                }
                self.phase = if will_retry {
                    ConversationPhase::Retrying
                } else {
                    self.phase.clone()
                };
            }
            SessionEvent::HookObserved(hook) => self.observe_hook(hook),
            SessionEvent::HookRetentionUpdated(retained) => {
                self.retain_hooks(retained);
            }
            SessionEvent::ToolStateUpdated {
                tool_call_id,
                tool_name,
                state,
            } => {
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.label == tool_name
                    && matches!(
                        activity.state,
                        ActivityState::Queued | ActivityState::Running
                    )
                {
                    activity.state = state;
                }
            }
            SessionEvent::ToolProcessExitPending {
                tool_call_id,
                tool_name,
                pending,
            } => {
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.kind == ActivityKind::Tool
                    && activity.label == tool_name
                {
                    activity.awaiting_process_exit = pending;
                }
            }
            SessionEvent::ToolPresentationUpdated {
                tool_call_id,
                tool_name,
                presentation,
            } => {
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.label == tool_name
                    && Self::accepts_tool_annotations(activity)
                {
                    activity.presentation = Some(presentation);
                }
            }
            SessionEvent::ToolOutputUpdated {
                tool_call_id,
                tool_name,
                blocks,
                final_output,
            } => {
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.label == tool_name
                    && Self::accepts_tool_annotations(activity)
                    && !activity.output_final
                {
                    activity.output = Some(blocks);
                    activity.output_final = final_output;
                }
            }
            SessionEvent::MessageUpdate {
                delta: MessageDelta::Batch(deltas),
            } => {
                for delta in deltas {
                    self.apply_with_preview_retention(
                        SessionEvent::MessageUpdate { delta },
                        retain_all_previews,
                    );
                }
            }
            SessionEvent::MessageStart { mut message } => {
                let resumed = self.start_preview(&mut message, retain_all_previews);
                // Out-of-turn notifications and echoed messages do not restart
                // the parent agent or interrupt its retry/compaction phase.
                if message.role == MessageRole::Assistant {
                    self.phase = ConversationPhase::Streaming;
                }
                self.streaming_hidden = message.visibility == MessageVisibility::Hidden;
                let mut draft = resumed.unwrap_or_default();
                draft.message = Some(self.preview_metadata(&message));
                draft.closed = false;
                draft.state = message.state.or(draft.state);
                draft
                    .tool_presentations
                    .extend(message.tool_presentations.clone());
                if message.result_presentation.is_some() {
                    draft.result_presentation = message.result_presentation.clone();
                }
                // A producer may restart with metadata only. Retain sparse
                // partial source; supplied blocks are authoritative snapshots.
                draft
                    .blocks
                    .extend(message.content_blocks().iter().cloned().enumerate());
                self.streaming = Some(draft);
            }
            SessionEvent::MessageUpdate { delta } => {
                let draft = self.streaming.get_or_insert_with(Default::default);
                for raw in draft.apply_delta(delta) {
                    // Slot exhaustion must not replace the last block or lose
                    // evidence that has no representable slot.
                    self.timeline
                        .push(TimelineItem::Unknown(UnknownTimelineItem::live(None, raw)));
                }
            }
            SessionEvent::MessageEnd { mut message } => {
                if self.is_settled_short_end(&message) {
                    return;
                }
                let retain_preview = self.retain_short_end(&message);
                if !retain_preview {
                    self.finish_preview(&mut message);
                }
                if message.was_aborted() {
                    self.phase = ConversationPhase::Aborted;
                } else if message.role == MessageRole::Assistant && message.was_failed() {
                    self.phase = ConversationPhase::Failed;
                }
                if !retain_preview {
                    let marker_id = format!("live-message-{}", self.timeline.len());
                    self.project_message(message, ProjectionSource::Live, &marker_id);
                }
            }
            SessionEvent::ToolStart {
                tool_call_id,
                tool_name,
                args,
            } => {
                let mut activity = ActivityItem::new(
                    tool_call_id.clone(),
                    tool_name,
                    ActivityKind::Tool,
                    ActivityState::Running,
                    Some(args.clone()),
                );
                activity.invocation_args = Some(Arc::new(args));
                activity.start_sequence = self.next_sequence();
                self.activities.insert(tool_call_id, activity);
            }
            SessionEvent::ToolUpdate {
                tool_call_id,
                tool_name,
                partial_result,
            } => {
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.label == tool_name
                    && activity.state == ActivityState::Running
                {
                    activity.latest = Some(partial_result);
                }
            }
            SessionEvent::ToolEnd {
                state,
                tool_call_id,
                tool_name,
                result,
                is_error,
                execution_duration,
                projection,
            } => {
                self.apply_tool_result(
                    &result,
                    Some(&tool_call_id),
                    Some(&tool_name),
                    Some(state),
                    ProjectionSource::Live,
                    projection.filter(|_| !is_error),
                );
                if let Some(activity) = self.activities.get_mut(&tool_call_id)
                    && activity.kind == ActivityKind::Tool
                    && activity.label == tool_name
                {
                    activity.execution_duration = execution_duration;
                }
            }
            SessionEvent::QueueUpdate {
                steering,
                follow_up,
            } => {
                self.steering_queue = steering;
                self.follow_up_queue = follow_up;
                if !self.steering_queue.is_empty() || !self.follow_up_queue.is_empty() {
                    self.phase = ConversationPhase::Queued;
                }
            }
            SessionEvent::RetryStart { raw, .. } => {
                self.phase = ConversationPhase::Retrying;
                self.activities.insert(
                    "retry".into(),
                    ActivityItem::new(
                        "retry".into(),
                        "Automatic retry".into(),
                        ActivityKind::Retry,
                        ActivityState::Running,
                        Some(raw),
                    ),
                );
            }
            SessionEvent::RetryEnd { state, raw, .. } => {
                if let Some(activity) = self.activities.get_mut("retry") {
                    activity.latest = Some(raw);
                    activity.state = state;
                }
            }
            SessionEvent::CompactionStart { raw } => {
                self.start_compaction();
                self.phase = ConversationPhase::Compacting;
                self.activities.insert(
                    "compaction".into(),
                    ActivityItem::new(
                        "compaction".into(),
                        "Context compaction".into(),
                        ActivityKind::Compaction,
                        ActivityState::Running,
                        Some(raw),
                    ),
                );
            }
            SessionEvent::CompactionEnd {
                state,
                result,
                aborted,
                will_retry,
                error_message,
                raw,
            } => {
                let applied = self.finish_compaction(result.clone(), state, error_message.clone());
                if !applied {
                    return;
                }
                let failure = error_message
                    .as_deref()
                    .filter(|message| !message.trim().is_empty())
                    .filter(|_| !aborted && !will_retry);
                if let Some(activity) = self.activities.get_mut("compaction") {
                    activity.latest = Some(raw);
                    activity.state = state;
                }
                self.phase = if will_retry {
                    ConversationPhase::Retrying
                } else if failure.is_some() {
                    ConversationPhase::Failed
                } else {
                    ConversationPhase::Streaming
                };
                // The operation row owns the original failure reason; do not
                // append a second diagnostic with the same source text.
            }
            SessionEvent::ExtensionRequest(request) => {
                self.phase = ConversationPhase::WaitingForInput;
                self.pending_extension_deadline = request
                    .timeout_ms
                    .map(|timeout| Instant::now() + Duration::from_millis(timeout));
                self.pending_extension_request = Some(request);
            }
            SessionEvent::ExtensionRequestResolved { id } => {
                if self
                    .pending_extension_request
                    .as_ref()
                    .is_some_and(|request| request.id == id)
                {
                    self.pending_extension_request = None;
                    self.pending_extension_deadline = None;
                    if self.phase == ConversationPhase::WaitingForInput {
                        self.phase = ConversationPhase::Streaming;
                    }
                }
            }
            SessionEvent::Subagents(event) => match event {
                SubagentEvent::Observation(event) => self.subagent_observation.apply(event),
                SubagentEvent::Snapshot(snapshot) => {
                    self.subagents = snapshot.map(|snapshot| *snapshot);
                    self.subagent_status_uncertain = false;
                    self.subagent_protocol_error = None;
                }
                SubagentEvent::Malformed {
                    widget_key,
                    message,
                } => {
                    let message = format!("Invalid {widget_key} payload: {message}");
                    self.subagent_protocol_error = Some(message.clone());
                    self.timeline.push(TimelineItem::Diagnostic {
                        message,
                        origin: DiagnosticOrigin::Unspecified,
                    });
                    if widget_key == "subagent-async" {
                        self.subagents = None;
                        self.subagent_status_uncertain = true;
                    }
                }
            },
            SessionEvent::SessionLiveness(liveness) => self.session_liveness = Some(liveness),
            SessionEvent::ExtensionNotification { message, level, .. } => self
                .timeline
                .push(TimelineItem::Notification { message, level }),
            SessionEvent::ExtensionStatus { key, text, .. } => {
                if let Some(text) = text {
                    self.extension_statuses.insert(key, text);
                } else {
                    self.extension_statuses.remove(&key);
                }
            }
            SessionEvent::ExtensionWidget {
                key,
                lines,
                placement,
                ..
            } => {
                if let Some(lines) = lines {
                    self.extension_widgets
                        .insert(key, ExtensionWidgetState { lines, placement });
                } else {
                    self.extension_widgets.remove(&key);
                }
            }
            SessionEvent::ExtensionTitle { title, .. } => self.extension_title = Some(title),
            SessionEvent::ExtensionEditorText { text, .. } => self.drafts.prompt = text,
            SessionEvent::ExtensionError {
                message,
                event_type,
                raw,
            } => {
                self.phase = ConversationPhase::Failed;
                self.timeline.push(TimelineItem::Diagnostic {
                    message,
                    origin: DiagnosticOrigin::Unspecified,
                });
                self.timeline
                    .push(TimelineItem::Unknown(UnknownTimelineItem::live(
                        event_type, raw,
                    )));
            }
            SessionEvent::Diagnostic { message, origin } => self
                .timeline
                .push(TimelineItem::Diagnostic { message, origin }),
            SessionEvent::Unknown { event_type, raw } => {
                self.timeline
                    .push(TimelineItem::Unknown(UnknownTimelineItem::live(
                        event_type, raw,
                    )))
            }
            SessionEvent::BashUpdate {
                activity_id: id,
                raw,
            } => {
                self.activities.insert(
                    id.clone(),
                    ActivityItem::new(
                        id,
                        "Direct bash command".into(),
                        ActivityKind::Bash,
                        ActivityState::Running,
                        Some(raw),
                    ),
                );
            }
            SessionEvent::PlanUpdated(plan) => self.plan = Some(plan),
            SessionEvent::CompactionObserved {
                source_id,
                state,
                raw,
            } => {
                self.observe_compaction(source_id, state, raw);
            }
            SessionEvent::TurnStart => {
                self.work_end_sequence = None;
                self.plan = None;
            }
            SessionEvent::TurnEnd { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests;

/// Retain one conflicting metadata row per ambiguous ID. Rendering and
/// applied-receipt state stay untouched; the duplicate only makes existing
/// branch proof reject the ambiguity.
fn retain_ambiguous_history_meta(
    history_entries: &mut Vec<EntryMeta>,
    ambiguous_ids: &mut HashSet<String>,
    id: &str,
    meta: &EntryMeta,
) {
    if ambiguous_ids.insert(id.to_owned()) {
        history_entries.push(meta.clone());
    }
}

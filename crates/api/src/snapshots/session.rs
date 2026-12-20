//! Retained session, opening, editor and queue projections.
use octarium_domain::session::{
    catalog::{RuntimeState, SessionSummary},
    conversation::TimelineItem,
    projection::ConversationSnapshot,
};

use super::settings::SettingsSnapshot;
use crate::{
    error::BackendError,
    identity::{EditorTextVersion, ExtensionRequestVersion, QueueItemId, RuntimeLease, SessionKey},
    session::SessionReadState,
};

#[derive(Clone, Debug, PartialEq)]
pub struct OpeningSnapshot {
    pub incarnation: u64,
    pub history_loading: bool,
    pub history_error: Option<BackendError>,
    pub source_revision: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorTextObservation {
    pub lease: RuntimeLease,
    pub version: EditorTextVersion,
    pub text: String,
}
/// Implemented input operations of this session's immutable agent owner.
/// These observations drive presentation; Backend revalidates every operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputCapabilities {
    pub queue_steering: bool,
    pub queue_follow_up: bool,
    pub compaction: bool,
    pub command_targets: bool,
    pub queue_resume: bool,
    pub model_switch: bool,
    pub thinking_levels: bool,
}

impl InputCapabilities {
    pub fn new(queue_steering: bool, queue_follow_up: bool, compaction: bool) -> Self {
        Self {
            queue_steering,
            queue_follow_up,
            compaction,
            command_targets: false,
            queue_resume: false,
            model_switch: false,
            thinking_levels: false,
        }
    }
    pub fn with_settings(mut self, model_switch: bool, thinking_levels: bool) -> Self {
        self.model_switch = model_switch;
        self.thinking_levels = thinking_levels;
        self
    }
    pub fn with_queue_resume(mut self, supported: bool) -> Self {
        self.queue_resume = supported;
        self
    }
    pub fn with_command_targets(mut self, supported: bool) -> Self {
        self.command_targets = supported;
        self
    }
}

/// Complete current-lease command replacement. Version is observation order,
/// not authority to execute a command or a settings revision.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionCommandInventory {
    pub version: u64,
    pub commands: Vec<crate::queries::SessionCommand>,
}
impl SessionCommandInventory {
    pub fn new(version: u64, commands: Vec<crate::queries::SessionCommand>) -> Self {
        Self { version, commands }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    pub key: SessionKey,
    pub summary: SessionSummary,
    pub opening: Option<OpeningSnapshot>,
    pub generation: Option<u64>,
    /// None means no profile evidence, not permission to use optional operations.
    pub input_capabilities: Option<InputCapabilities>,
    /// Pending requests belong only to this snapshot's exact runtime generation.
    pub permissions: Vec<octarium_domain::session::permission::PermissionRequest>,
    /// Last expired permission request in this generation, retained through exit
    /// so coalesced observers can display timeout feedback exactly once.
    pub permission_timeout: Option<(u64, String)>,
    /// None is undiscovered, distinct from a known empty command list.
    pub commands: Option<SessionCommandInventory>,
    /// A canonical session-close or nonterminal workspace-release capture is
    /// retained. This is an observation; mutations still validate authority.
    pub transition_prepared: bool,
    /// Eligibility token for the conversation's current blocking dialog.
    pub extension_request_version: Option<ExtensionRequestVersion>,
    /// Latest accepted editor intent; Some(empty) is an observed clear.
    pub editor_text: Option<EditorTextObservation>,
    pub revision: u64,
    pub transcript: octarium_domain::session::provenance::TranscriptSnapshot,
    /// Backend projection excludes unsubmitted client drafts.
    pub conversation: ConversationSnapshot,
    /// Observer-only historical coverage. None means a complete source inventory.
    /// Controls, permissions, drafts and runtime authority are never inferred from this window.
    pub reading_window: Option<ReadingWindow>,
    /// Service-persisted read position. This is not client-local progress.
    pub read_state: SessionReadState,
    pub settings: SettingsSnapshot,
    pub runtime: RuntimeState,
    pub queue: Vec<QueueItemSnapshot>,
    /// None is unobserved/remote-owned, not proof that a paused queue is running.
    pub queue_state: Option<octarium_domain::session::queue::QueueState>,
}
impl SessionSnapshot {
    /// Workspace controls do not carry reading or transcript provenance.
    /// The tab completion fact is the only conversation field on this lane.
    pub fn workspace_control(&self) -> Self {
        let mut conversation = ConversationSnapshot::from(
            &octarium_domain::session::projection::ConversationState::default(),
        );
        conversation.work_completion = self.conversation.work_completion;
        conversation.pending_extension_request =
            self.conversation.pending_extension_request.clone();
        conversation.pending_extension_deadline = self.conversation.pending_extension_deadline;
        let mut control = self.with_reading(conversation, Default::default(), None);
        // Unnamed tabs may use the first message as their title. Never send
        // the full prompt through that fallback.
        if let Some(preview) = &mut control.summary.first_message
            && preview.len() > 1024
        {
            *preview = preview[..preview.floor_char_boundary(1024)].into();
        }
        control
    }

    /// Contiguous observer window over the historical timeline.
    ///
    /// Retains a suffix of `timeline_limit` items plus only the activity and
    /// history metadata referenced by that suffix, but never cuts through a
    /// provisional or live suffix that confirmed history cannot recover. The
    /// reading marker is present even for an empty confirmed suffix: it is not
    /// evidence that the source conversation is empty. Payload size does not
    /// shorten the window or exclude an individual retained entry. Controls,
    /// permissions and runtime authority are copied unchanged; only historical
    /// coverage narrows.
    pub fn windowed(&self, timeline_limit: usize) -> Self {
        let source = &self.conversation;
        // Build from an empty history instead of cloning then clearing it.
        let mut body = ConversationSnapshot::from(
            &octarium_domain::session::projection::ConversationState::default(),
        );
        macro_rules! keep {
            ($($field:ident),* $(,)?) => {
                $(body.$field = source.$field.clone();)*
            };
        }
        keep!(
            work_completion,
            suspended_streams,
            hook_retention,
            plan,
            work_started_at,
            streaming,
            streaming_hidden,
            steering_queue,
            follow_up_queue,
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
            durable_view,
            live_revision,
            observation_watermark
        );
        // Retain a contiguous suffix by item count only for confirmed history.
        // Pending/live rows have no confirmed page source, so clipping them
        // would create an unaddressable hole until the turn is confirmed.
        let normal_start = source.timeline.len().saturating_sub(timeline_limit);
        let start = source
            .provisional_timeline_start()
            .map_or(normal_start, |provisional| normal_start.min(provisional));
        body.timeline = source.timeline[start..].to_vec();
        body.timeline_sequences = source
            .timeline_sequences
            .iter()
            .skip(start)
            .copied()
            .collect();
        let transcript = octarium_domain::session::provenance::TranscriptSnapshot {
            sources: self.transcript.sources,
            stream: self.transcript.stream,
            active: self.transcript.active.clone(),
            retained: self.transcript.retained.clone(),
            completed: self
                .transcript
                .completed
                .iter()
                .filter(|handoff| handoff.timeline_index >= start)
                .map(|handoff| {
                    let mut retained = handoff.clone();
                    retained.timeline_index -= start;
                    retained
                })
                .collect(),
        };
        // Metadata for retained entries only; native append-order pages remain separate.
        let ids: std::collections::HashSet<_> = body
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                    message.source_entry_id.as_deref()
                }
                TimelineItem::Compaction(item) => item.producer_id(),
                TimelineItem::Marker(marker) => marker
                    .id
                    .strip_suffix(":model")
                    .or_else(|| marker.id.strip_suffix(":thinking"))
                    .or_else(|| {
                        (marker.source
                            == octarium_domain::session::conversation::TimelineSource::History)
                            .then(|| {
                                source
                                    .pending_appended_entries
                                    .iter()
                                    .chain(&source.pending_history_updates)
                                    .map(|entry| &entry.meta)
                                    .chain(&source.history_entries)
                                    .find_map(|entry| {
                                        let id = entry.id.as_deref()?;
                                        marker
                                            .id
                                            .strip_prefix(id)
                                            .and_then(|rest| rest.strip_prefix(':'))
                                            .map(|_| id)
                                    })
                            })
                            .flatten()
                    }),
                TimelineItem::Unknown(item) => item.source_entry_id.as_deref(),
                _ => None,
            })
            .collect();
        let mut meta_ids = ids.clone();
        if start == 0 {
            // Preserve non-timeline ancestry links (e.g. session info, custom
            // state, hidden entries) when the timeline itself is unclipped so
            // root reachability checks do not mistake them for omitted pages.
            let parents: std::collections::HashMap<&str, &str> = source
                .history_entries
                .iter()
                .filter_map(|entry| Some((entry.id.as_deref()?, entry.parent_id.as_deref()?)))
                .collect();
            let mut stack: Vec<&str> = ids.iter().copied().collect();
            while let Some(id) = stack.pop() {
                if let Some(&parent) = parents.get(id)
                    && meta_ids.insert(parent)
                {
                    stack.push(parent);
                }
            }
        }
        // Pending records are deliberately absent from the reading window.
        // Do not promote their remaining metadata to confirmed evidence.
        let pending: std::collections::HashSet<_> = source
            .pending_appended_entries
            .iter()
            .chain(&source.pending_history_updates)
            .filter_map(|entry| entry.meta.id.as_deref())
            .filter(|id| ids.contains(id))
            .collect();
        body.history_entries = source
            .history_entries
            .iter()
            .filter(|entry| entry.id.as_deref().is_some_and(|id| meta_ids.contains(id)))
            .map(|entry| {
                let mut meta = octarium_domain::session::history::EntryMeta::without_raw(
                    entry.id.clone(),
                    entry.parent_id.clone(),
                    entry.timestamp.clone(),
                );
                if entry
                    .id
                    .as_deref()
                    .is_some_and(|id| ids.contains(id) && !pending.contains(id))
                {
                    meta.canonical_kind = entry.canonical_kind;
                }
                meta
            })
            .collect();
        // Completed activities stay only while referenced by the retained suffix.
        // A returned command whose process is still observed is live work.
        let mut tool_ids = std::collections::HashSet::new();
        for item in &body.timeline {
            if let TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) = item {
                tool_ids.extend(message.tool_call_id.as_deref());
                for block in &message.blocks {
                    if let octarium_domain::session::message::ContentBlock::ToolCall {
                        id, ..
                    } = block
                    {
                        tool_ids.insert(id.as_str());
                    }
                }
            }
        }
        for (id, activity) in &source.activities {
            let live = matches!(
                activity.state,
                octarium_domain::session::activity::ActivityState::Queued
                    | octarium_domain::session::activity::ActivityState::Running
                    | octarium_domain::session::activity::ActivityState::WaitingForInput
            );
            if !live && !activity.awaiting_process_exit && !tool_ids.contains(id.as_str()) {
                continue;
            }
            body.activities.insert(id.clone(), activity.clone());
        }
        body.tool_timings = source
            .tool_timings
            .iter()
            .filter(|(id, _)| body.activities.contains_key(*id))
            .map(|(id, timing)| (id.clone(), timing.clone()))
            .collect();
        let omitted = if start == 0 {
            let returned_ids: std::collections::HashSet<_> = body
                .history_entries
                .iter()
                .filter_map(|entry| entry.id.as_deref())
                .collect();
            source
                .history_entries
                .iter()
                .filter(|entry| {
                    entry.canonical_kind
                        == octarium_domain::session::history::CanonicalEntryKind::Message
                        && entry
                            .id
                            .as_deref()
                            .is_some_and(|id| !returned_ids.contains(id))
                })
                .count()
        } else {
            source
                .history_entries
                .len()
                .saturating_sub(body.history_entries.len())
                .saturating_add(source.hidden_history_entries.len())
        };
        // Narrowing a saved-file window again for transport must not advertise
        // it as a complete source or rebase it to the start of the transcript.
        let upstream = self.reading_window.unwrap_or(ReadingWindow {
            timeline_start: 0,
            omitted_entries: 0,
        });
        self.with_reading(
            body,
            transcript,
            Some(ReadingWindow {
                timeline_start: upstream.timeline_start.saturating_add(start as u64),
                omitted_entries: upstream.omitted_entries.saturating_add(omitted as u64),
            }),
        )
    }

    fn with_reading(
        &self,
        conversation: ConversationSnapshot,
        transcript: octarium_domain::session::provenance::TranscriptSnapshot,
        reading_window: Option<ReadingWindow>,
    ) -> Self {
        Self {
            key: self.key.clone(),
            summary: self.summary.clone(),
            opening: self.opening.clone(),
            generation: self.generation,
            input_capabilities: self.input_capabilities,
            permissions: self.permissions.clone(),
            permission_timeout: self.permission_timeout.clone(),
            commands: self.commands.clone(),
            transition_prepared: self.transition_prepared,
            extension_request_version: self.extension_request_version,
            editor_text: self.editor_text.clone(),
            revision: self.revision,
            conversation,
            transcript,
            reading_window,
            read_state: self.read_state.clone(),
            settings: self.settings.clone(),
            runtime: self.runtime.clone(),
            queue: self.queue.clone(),
            queue_state: self.queue_state,
        }
    }
}

/// Explicitly incomplete historical reading; never a reducer replacement or absence proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadingWindow {
    pub timeline_start: u64,
    pub omitted_entries: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueueItemSnapshot {
    pub item: QueueItemId,
    pub mode: crate::commands::PromptMode,
    pub text: String,
    pub image_count: usize,
    /// Observed full-inventory/lifecycle eligibility; commands revalidate it.
    pub mutable: bool,
}

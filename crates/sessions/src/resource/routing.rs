use super::{
    ClosePhase, EventRejection, RoutedEvent, RuntimeEvent, RuntimeEventKind,
    RuntimePreviewAdmissionError, RuntimeState, SessionEvent, SessionId, SessionResource,
};
use crate::domain::{
    ActivityState, ConversationPhase, DiagnosticOrigin,
    session::{
        projection::{PreviewBudget, PreviewUsage},
        provenance::BlockIdentity,
    },
};

impl SessionResource {
    /// Routes one runtime event with atomic preview-growth admission.
    ///
    /// Existing session identity, close phase, generation, and foreign native
    /// owner rejection run read-only first and delegate to
    /// [`Self::route_runtime_event`] so their result and tracing are unchanged;
    /// they are never reported as budget errors. A valid `MessageStart` or
    /// `MessageUpdate` is then checked against the fixed default
    /// [`PreviewBudget`] before any cache, revision, clock, prompt, settings,
    /// conversation, or activity mutation. On excess the exact input envelope
    /// is returned and nothing has changed. Every other event and every
    /// admitted growth event takes the unchanged legacy route.
    #[allow(
        clippy::result_large_err,
        reason = "Admission refusal returns the owned original event unchanged"
    )]
    pub fn try_route_runtime_event(
        &mut self,
        event: RuntimeEvent,
    ) -> Result<RoutedEvent, RuntimePreviewAdmissionError> {
        let budget = PreviewBudget::default();
        // An admitted growth event keeps total current plus suspended previews
        // at or below both fixed bounds. The legacy path bounds only the
        // suspended subset with no larger count and a byte metric no larger
        // than the measured payload, so an admitted subset cannot reach legacy
        // eviction. A rejection never enters the legacy path.
        if let Err(required) = self.check_runtime_event_admission(&event) {
            return Err(RuntimePreviewAdmissionError {
                event,
                required,
                budget,
            });
        }
        Ok(self.route_runtime_event(event))
    }

    /// Borrowed read-only preflight for one runtime event.
    ///
    /// Invalid session identity, close phase, generation and foreign native
    /// ownership return `Ok(())`: normal routing still owns their exact
    /// rejection and tracing, and they must not stall a queue as budget
    /// pressure. Only a valid `Session(MessageStart)` or
    /// `Session(MessageUpdate)` is measured against the fixed default
    /// [`PreviewBudget`]; every other event is `Ok(())`. This is a local
    /// borrowed check and never mutates the resource or an envelope.
    pub fn check_runtime_event_admission(&self, event: &RuntimeEvent) -> Result<(), PreviewUsage> {
        match self.admitted_preview_event(event) {
            Some(session_event) => self
                .conversation
                .check_preview_admission(session_event, PreviewBudget::default()),
            None => Ok(()),
        }
    }

    /// Whether this exact envelope is preview growth that must pass admission
    /// before routing. Uses the same identity, close phase, generation and
    /// foreign native owner facts as [`Self::check_runtime_event_admission`].
    pub fn requires_preview_admission(&self, event: &RuntimeEvent) -> bool {
        self.admitted_preview_event(event).is_some()
    }

    /// The eligible `MessageStart` or `MessageUpdate` behind both preview entry
    /// points; `None` lets ordinary routing own the envelope.
    fn admitted_preview_event<'a>(&self, event: &'a RuntimeEvent) -> Option<&'a SessionEvent> {
        if self
            .rejection_for(&event.session_id, event.generation)
            .is_some()
        {
            return None;
        }
        let RuntimeEventKind::Session(session_event) = &event.kind else {
            return None;
        };
        if self.foreign_native_owner(session_event) {
            return None;
        }
        matches!(
            session_event,
            SessionEvent::MessageStart { .. } | SessionEvent::MessageUpdate { .. }
        )
        .then_some(session_event)
    }

    /// Routes one normalized runtime event to its owner resource.
    ///
    /// The resource first checks session identity, close phase, and runtime
    /// generation, so an event for another session, a superseded generation, or
    /// a released resource can never mutate this state. Typed session events are
    /// applied to the conversation projection. An RPC response is returned to
    /// the caller untouched: the session controller owns response correlation
    /// and projection, and this resource never decodes one.
    pub fn route_runtime_event(&mut self, event: RuntimeEvent) -> RoutedEvent {
        if let Some(rejection) = self.rejection_for(&event.session_id, event.generation) {
            event.observation.trace(
                self.logger.as_ref(),
                &event.session_id.0,
                event.generation,
                "resource",
                "rejected",
                ("unknown", "unknown"),
            );
            return RoutedEvent::Rejected(rejection);
        }

        match event.kind {
            RuntimeEventKind::Session(session_event) => {
                if self.foreign_native_owner(&session_event) {
                    event.observation.trace(
                        self.logger.as_ref(),
                        &event.session_id.0,
                        event.generation,
                        "resource",
                        "rejected",
                        ("unknown", "unknown"),
                    );
                    return RoutedEvent::Rejected(EventRejection::ForeignSession);
                }
                self.runtime.task.observe(&session_event);
                self.apply_observed_session_event_at(
                    session_event,
                    std::time::Instant::now(),
                    &event.observation,
                );
                RoutedEvent::Applied
            }
            RuntimeEventKind::CommandsChanged(inventory) => {
                if self.adopt_command_inventory(inventory, true) {
                    RoutedEvent::Applied
                } else {
                    RoutedEvent::Rejected(EventRejection::StaleGeneration)
                }
            }
            RuntimeEventKind::QueueStateChanged(state) => {
                self.queue_state = Some(state);
                RoutedEvent::Applied
            }
            RuntimeEventKind::PermissionRequested(request) => {
                if self.permissions.len() >= 16
                    || self.permissions.iter().any(|p| p.id == request.id)
                {
                    return RoutedEvent::Rejected(EventRejection::ForeignSession);
                }
                self.permissions.push(request);
                RoutedEvent::Applied
            }
            RuntimeEventKind::PermissionSettled { request, timed_out } => {
                self.permissions.retain(|p| p.id != request);
                if timed_out {
                    self.permission_timeout = Some((event.generation, request));
                }
                RoutedEvent::Applied
            }
            RuntimeEventKind::PromptDispatched { receipt } => {
                RoutedEvent::PromptDispatched(receipt)
            }
            RuntimeEventKind::Response(response) => RoutedEvent::RpcResponse(response),
            RuntimeEventKind::SelectionChanged(selection) => {
                RoutedEvent::SelectionChanged(selection)
            }
            RuntimeEventKind::HistoryEntryUpdated(entry)
            | RuntimeEventKind::HistoryBootstrapEntryUpdated(entry) => {
                if self.apply_labeled_history_entry_update(*entry) {
                    RoutedEvent::Applied
                } else {
                    RoutedEvent::Rejected(EventRejection::ForeignSession)
                }
            }
            RuntimeEventKind::ForeignSession => {
                event.observation.trace(
                    self.logger.as_ref(),
                    &event.session_id.0,
                    event.generation,
                    "resource",
                    "rejected",
                    ("unknown", "unknown"),
                );
                RoutedEvent::Rejected(EventRejection::ForeignSession)
            }
            RuntimeEventKind::Unknown { origin, raw } => {
                self.apply_observed_session_event_at(
                    SessionEvent::Unknown {
                        event_type: Some(origin),
                        raw,
                    },
                    std::time::Instant::now(),
                    &event.observation,
                );
                RoutedEvent::Applied
            }
            RuntimeEventKind::MalformedRecord { line, error } => {
                self.apply_observed_session_event_at(
                    SessionEvent::Diagnostic {
                        message: format!("Ignored malformed agent record: {error}. Record: {line}"),
                        origin: DiagnosticOrigin::Unspecified,
                    },
                    std::time::Instant::now(),
                    &event.observation,
                );
                RoutedEvent::Applied
            }
            RuntimeEventKind::Stderr(line) => {
                self.apply_observed_session_event_at(
                    SessionEvent::Diagnostic {
                        message: line,
                        origin: DiagnosticOrigin::Unspecified,
                    },
                    std::time::Instant::now(),
                    &event.observation,
                );
                RoutedEvent::Applied
            }
            RuntimeEventKind::Exited { code } => {
                self.note_observed_exit(code, &event.observation);
                RoutedEvent::RuntimeExited { code }
            }
            RuntimeEventKind::Diagnostic(diagnostic) => {
                self.apply_observed_session_event_at(
                    SessionEvent::Diagnostic {
                        message: format!("{diagnostic:?}"),
                        origin: DiagnosticOrigin::Unspecified,
                    },
                    std::time::Instant::now(),
                    &event.observation,
                );
                RoutedEvent::Applied
            }
        }
    }

    pub(crate) fn rejection_for(
        &self,
        session_id: &SessionId,
        generation: u64,
    ) -> Option<EventRejection> {
        if self.summary.id != *session_id {
            return Some(EventRejection::ForeignSession);
        }
        match self.close {
            ClosePhase::Closed => return Some(EventRejection::Disposed),
            ClosePhase::Stopping { .. } => return Some(EventRejection::Closing),
            ClosePhase::ForceStopping { .. } => return Some(EventRejection::Closing),
            ClosePhase::Open | ClosePhase::Decision { .. } => {}
        }
        if !self.runtime.attached || self.runtime.generation != generation {
            return Some(EventRejection::StaleGeneration);
        }
        None
    }

    /// Apply a local product fact without entering runtime correlation custody.
    pub fn apply_session_event(
        &mut self,
        event: SessionEvent,
    ) -> octarium_agent_protocol::AgentObservation {
        self.apply_session_event_at(event, std::time::Instant::now())
    }

    pub(crate) fn apply_session_event_at(
        &mut self,
        event: SessionEvent,
        now: std::time::Instant,
    ) -> octarium_agent_protocol::AgentObservation {
        let observation = self
            .observation_producer
            .observe(octarium_agent_protocol::ObservationOrigin::Synthetic);
        observation.trace(
            self.logger.as_ref(),
            &self.summary.id.0,
            self.runtime.generation,
            "created",
            "received",
            ("unknown", "unknown"),
        );
        self.apply_observed_session_event_at(event, now, &observation);
        observation
    }
    fn foreign_native_owner(&self, event: &SessionEvent) -> bool {
        matches!(event, SessionEvent::Subagents(octarium_domain::session::subagents::SubagentEvent::Observation(event))
            if event.owner().is_some_and(|owner| self.native_session_id().is_none_or(|native| owner != native.0)))
    }

    fn apply_observed_session_event_at(
        &mut self,
        mut pi_event: SessionEvent,
        now: std::time::Instant,
        observation: &octarium_agent_protocol::AgentObservation,
    ) {
        if self.foreign_native_owner(&pi_event) {
            observation.trace(
                self.logger.as_ref(),
                &self.summary.id.0,
                self.runtime.generation,
                "resource",
                "rejected",
                ("unknown", "unknown"),
            );
            return;
        }
        let before = crate::instrumentation::state(&self.summary.runtime_state);
        let parent_was_settled = self.runtime.parent_settled;
        if let SessionEvent::SessionInfoChanged { name } = pi_event {
            self.set_observed_name(name);
            observation.trace(
                self.logger.as_ref(),
                &self.summary.id.0,
                self.runtime.generation,
                "resource",
                "applied",
                (before, before),
            );
            return;
        }
        if let SessionEvent::EntryAppended { mut entry } = pi_event {
            if let octarium_domain::session::history::SessionEntryKind::Message(message) =
                &mut entry.kind
            {
                self.cache_first_message(message);
                // The persisted row is the final projection of this message.
                self.label_live_user_message(message);
            }
            for effect in self.conversation.apply_appended_entry(entry) {
                match effect {
                    octarium_domain::HistoryEffect::SessionName(name) => {
                        self.set_observed_name(name)
                    }
                }
            }
            // Committed entries can replace prior live rows. Invalidate source
            // indices without completing or discarding the active stream epoch.
            self.transcript_revision.sources += 1;
            self.transcript_revision.rebind(&self.conversation.timeline);
            self.prompt_history_revision += 1;
            observation.trace(
                self.logger.as_ref(),
                &self.summary.id.0,
                self.runtime.generation,
                "resource",
                "applied",
                (before, before),
            );
            return;
        }
        if matches!(pi_event, SessionEvent::AgentSettled) {
            self.runtime.parent_settled = true;
        } else if matches!(
            pi_event,
            SessionEvent::AgentStart
                | SessionEvent::TurnStart
                | SessionEvent::RetryStart { .. }
                | SessionEvent::CompactionStart { .. }
        ) {
            self.runtime.parent_settled = false;
        }
        if let SessionEvent::MessageEnd { message } = &mut pi_event {
            // A live user row is replaced by its persisted entry below; pair the
            // owed command here so both projections show it.
            self.label_live_user_message(message);
        }
        if let SessionEvent::MessageStart { message } | SessionEvent::MessageEnd { message } =
            &pi_event
        {
            self.cache_first_message(message);
        }
        if matches!(pi_event, SessionEvent::AgentSettled) {
            // A background session raises its badge; the foreground session does not.
            self.summary.unread_activity = !self.presentation.is_active();
        }
        self.observe_tool_clock(&pi_event, now);
        // These normalized facts only update inspection/presentation rows. Domain
        // retains them across authoritative Full history replay; neither raw
        // payload keys nor native method names grant them history authority.
        // Other source mutations remain conservative admission invalidations.
        let presentation_only = matches!(
            &pi_event,
            SessionEvent::Diagnostic { .. }
                | SessionEvent::Unknown { .. }
                | SessionEvent::ExtensionNotification { .. }
                | SessionEvent::HookObserved(_)
                | SessionEvent::HookRetentionUpdated(_)
        );
        let source_len = self.conversation.timeline.len();
        let generation = self.runtime_generation();
        match &pi_event {
            SessionEvent::ThinkingLevelChanged { level } => {
                if !self.settings.operation.as_ref().is_some_and(|op| {
                    matches!(
                        op.stage,
                        super::settings::SettingsStage::Setting
                            | super::settings::SettingsStage::Synchronizing
                    )
                }) && let Some(state) = self.settings.confirmed.as_mut()
                {
                    state.thinking_level =
                        Some(octarium_agent_protocol::ThinkingLevel::from(level.clone()));
                }
            }
            SessionEvent::MessageStart { message } => {
                self.transcript_revision.stream += 1;
                self.transcript_revision.start_message(generation, message);
            }
            SessionEvent::MessageUpdate { .. } => {
                self.transcript_revision.stream += 1;
                if self.transcript_revision.active.is_none() {
                    self.transcript_revision.start(
                        generation,
                        crate::domain::session::message::MessageRole::Assistant,
                    );
                }
            }
            SessionEvent::MessageEnd { .. } => self.transcript_revision.stream += 1,
            SessionEvent::SessionInfoChanged { .. }
            | SessionEvent::EntryAppended { .. }
            | SessionEvent::AgentStart
            | SessionEvent::AgentEnd { .. }
            | SessionEvent::AgentSettled
            | SessionEvent::TurnStart
            | SessionEvent::TurnEnd { .. }
            | SessionEvent::ToolStart { .. }
            | SessionEvent::ToolUpdate { .. }
            | SessionEvent::ToolPresentationUpdated { .. }
            | SessionEvent::ToolOutputUpdated { .. }
            | SessionEvent::ToolEnd { .. }
            | SessionEvent::ToolStateUpdated { .. }
            | SessionEvent::ToolProcessExitPending { .. }
            | SessionEvent::HookObserved(_)
            | SessionEvent::HookRetentionUpdated(_)
            | SessionEvent::QueueUpdate { .. }
            | SessionEvent::RetryStart { .. }
            | SessionEvent::RetryEnd { .. }
            | SessionEvent::CompactionStart { .. }
            | SessionEvent::CompactionEnd { .. }
            | SessionEvent::ExtensionRequest(_)
            | SessionEvent::ExtensionRequestResolved { .. }
            | SessionEvent::Subagents(_)
            | SessionEvent::SessionLiveness(_)
            | SessionEvent::ExtensionNotification { .. }
            | SessionEvent::ExtensionStatus { .. }
            | SessionEvent::ExtensionWidget { .. }
            | SessionEvent::ExtensionTitle { .. }
            | SessionEvent::ExtensionEditorText { .. }
            | SessionEvent::ExtensionError { .. }
            | SessionEvent::BashUpdate { .. }
            | SessionEvent::Diagnostic { .. }
            | SessionEvent::PlanUpdated(_)
            | SessionEvent::UsageUpdated(_)
            | SessionEvent::CompactionObserved { .. }
            | SessionEvent::Unknown { .. } => {}
        }
        // Only completion needs the old block correspondence. Other events do
        // not clone the stream or committed payloads.
        let completion = match &pi_event {
            SessionEvent::MessageEnd { .. } => {
                Some(self.conversation.streaming.as_ref().map(|stream| {
                    stream
                        .blocks
                        .iter()
                        .map(|(index, block)| (*index, BlockIdentity::of(block)))
                        .collect()
                }))
            }
            _ => None,
        };
        let observed_compaction = matches!(pi_event, SessionEvent::CompactionObserved { .. });
        let previous_phase = self.conversation.phase.clone();
        let compaction_end = matches!(pi_event, SessionEvent::CompactionEnd { .. });
        let resolved_request = matches!(&pi_event, SessionEvent::ExtensionRequestResolved { id }
            if self.conversation.pending_extension_request.as_ref().is_some_and(|request| request.id == *id));
        let next_state =
            if resolved_request && self.summary.runtime_state == RuntimeState::WaitingForInput {
                RuntimeState::Running
            } else {
                runtime_state_after(&pi_event, &self.summary.runtime_state)
            };
        if !compaction_end {
            self.summary.runtime_state = next_state.clone();
        }
        let event_schema = match &pi_event {
            SessionEvent::AgentSettled if !parent_was_settled => {
                Some(&crate::instrumentation::PARENT_SETTLED)
            }
            SessionEvent::RetryStart { .. } => Some(&crate::instrumentation::RETRY_SCHEDULED),
            SessionEvent::RetryEnd { success: true, .. } => {
                Some(&crate::instrumentation::RETRY_RECOVERED)
            }
            SessionEvent::CompactionStart { .. } => {
                Some(&crate::instrumentation::COMPACTION_STARTED)
            }
            SessionEvent::CompactionEnd { .. } => {
                Some(&crate::instrumentation::COMPACTION_FINISHED)
            }
            _ => None,
        };
        let retry_numbers = match &pi_event {
            SessionEvent::RetryStart { retry, .. } => {
                Some((retry.attempt, retry.max_attempts, retry.delay_ms))
            }
            _ => None,
        };
        let compaction = match &pi_event {
            SessionEvent::CompactionEnd {
                aborted,
                will_retry,
                error_message,
                ..
            } => Some((*aborted, *will_retry, error_message.is_some())),
            _ => None,
        };
        let hook_update = matches!(
            &pi_event,
            SessionEvent::HookObserved(_) | SessionEvent::HookRetentionUpdated(_)
        );
        let retry_event = matches!(&pi_event, SessionEvent::RetryEnd { .. });
        // A live selection notification belongs to settings above, not the
        // recorded-history facet. Persisted setting entries still project through
        // history normally; changing the toolbar must not retransmit history.
        if !matches!(&pi_event, SessionEvent::ThinkingLevelChanged { .. }) {
            self.conversation.apply(pi_event);
        }
        if observed_compaction && self.conversation.phase != previous_phase {
            match (&self.summary.runtime_state, &self.conversation.phase) {
                (RuntimeState::Running, ConversationPhase::Compacting) => {
                    self.summary.runtime_state = RuntimeState::Compacting
                }
                (RuntimeState::Compacting, ConversationPhase::Streaming) => {
                    self.summary.runtime_state = RuntimeState::Running
                }
                _ => {}
            }
        }
        if compaction_end && self.conversation.phase != previous_phase {
            self.summary.runtime_state = next_state;
        }
        let after = crate::instrumentation::state(&self.summary.runtime_state);
        observation.trace(
            self.logger.as_ref(),
            &self.summary.id.0,
            self.runtime.generation,
            "resource",
            "applied",
            (before, after),
        );
        if let Some(logger) = &self.logger {
            let schema = event_schema.or_else(|| {
                (before != after && !retry_event).then_some(&crate::instrumentation::STATE_CHANGED)
            });
            if let Some(schema) = schema {
                logger.emit(
                    schema,
                    &observation.context(logger, &self.summary.id.0, self.runtime.generation),
                    |f| {
                        f.label("before", before);
                        f.label("after", after);
                        if let Some((attempt, max, delay)) = retry_numbers {
                            if let Some(attempt) = attempt {
                                f.unsigned("attempt", attempt);
                            }
                            if let Some(max) = max {
                                f.unsigned("max_attempts", max);
                            }
                            if let Some(delay) = delay {
                                f.unsigned("delay_ms", delay);
                            }
                        }
                        if let Some((aborted, will_retry, error_present)) = compaction {
                            f.boolean("aborted", aborted);
                            f.boolean("will_retry", will_retry);
                            f.boolean("error_present", error_present);
                        }
                    },
                );
            }
        }
        if source_len != self.conversation.timeline.len() || compaction.is_some() || hook_update {
            self.transcript_revision.sources += 1;
            if !presentation_only {
                self.prompt_history_revision += 1;
                if compaction.is_some() {
                    self.queue_source_revision += 1;
                }
            }
        }
        if let Some(old_blocks) = completion {
            self.transcript_revision.complete(
                old_blocks.as_ref(),
                &self.conversation.timeline[source_len..],
                source_len,
                generation,
            );
        }
        self.observe_work_clock(now);
    }

    pub fn note_exit(&mut self, code: Option<i32>) {
        let observation = self
            .observation_producer
            .observe(octarium_agent_protocol::ObservationOrigin::Synthetic);
        self.note_observed_exit(code, &observation);
    }
    pub fn note_observed_exit(
        &mut self,
        code: Option<i32>,
        observation: &octarium_agent_protocol::AgentObservation,
    ) {
        let was_attached = self.runtime.attached;
        let before = crate::instrumentation::state(&self.summary.runtime_state);
        self.omit_running_tool_timings();
        self.conversation.clear_pending_tool_process_exits();
        if self.conversation.interrupt_compaction() {
            self.transcript_revision.sources += 1;
            self.prompt_history_revision += 1;
            self.queue_source_revision += 1;
        }
        self.conversation.subagent_observation.disconnect();
        self.conversation.subagents = None;
        self.conversation.session_liveness = None;
        self.conversation.subagent_status_uncertain = false;
        self.settings.invalidate_runtime();
        self.permissions.clear();
        self.queue_state = None;
        self.clear_command_inventory();
        let settled = matches!(self.conversation.phase, ConversationPhase::Settled)
            || (self.conversation.phase == ConversationPhase::Failed
                && self.runtime.parent_settled);
        self.summary.runtime_state =
            if matches!(self.summary.runtime_state, RuntimeState::Crashed { .. }) {
                self.summary.runtime_state.clone()
            } else if settled {
                RuntimeState::Dormant
            } else {
                RuntimeState::Crashed {
                    reason: format!("Agent exited with status {code:?}"),
                }
            };
        // A settled parent may still own background tools. Losing the host
        // ends live observation authority, not proof of process completion.
        for activity in self.conversation.activities.values_mut() {
            if activity.state == ActivityState::Running {
                activity.state = ActivityState::Interrupted;
            }
        }
        if was_attached && let Some(logger) = &self.logger {
            logger.emit(
                if !settled {
                    &crate::instrumentation::WORK_INTERRUPTED
                } else {
                    &crate::instrumentation::STATE_CHANGED
                },
                &observation.context(logger, &self.summary.id.0, self.runtime.generation),
                |f| {
                    if !settled {
                        f.label("cause", "unknown");
                    }
                    f.label("before", before);
                    f.label(
                        "after",
                        crate::instrumentation::state(&self.summary.runtime_state),
                    );
                },
            );
        }
        observation.trace(
            self.logger.as_ref(),
            &self.summary.id.0,
            self.runtime.generation,
            "resource",
            "applied",
            (
                before,
                crate::instrumentation::state(&self.summary.runtime_state),
            ),
        );
        self.runtime.attached = false;
        self.conversation.retire_previews();
        self.transcript_revision.retire();
        if self.conversation.finish_work(std::time::Instant::now()) {
            self.transcript_revision.sources += 1;
            self.prompt_history_revision += 1;
        }
    }

    /// Omit unfinished observations at confirmed terminal boundaries. A stop
    /// request alone is not a completion; no fabricated end time is recorded.
    pub(super) fn omit_running_tool_timings(&mut self) {
        use octarium_domain::session::activity::ActivityTiming;
        self.conversation
            .tool_timings
            .retain(|_, observed| !matches!(observed.timing, ActivityTiming::Running { .. }));
        for observed in self.tool_clocks.values_mut() {
            if observed
                .as_ref()
                .is_some_and(|value| matches!(value.timing, ActivityTiming::Running { .. }))
            {
                *observed = None;
            }
        }
    }

    fn observe_tool_clock(&mut self, event: &SessionEvent, now: std::time::Instant) {
        use octarium_domain::session::activity::{ActivityTiming, ObservedToolTiming};
        let (id, name, start) = match event {
            SessionEvent::ToolStart {
                tool_call_id,
                tool_name,
                ..
            } => (tool_call_id, tool_name, true),
            SessionEvent::ToolEnd {
                tool_call_id,
                tool_name,
                ..
            } => (tool_call_id, tool_name, false),
            SessionEvent::ToolStateUpdated {
                tool_call_id,
                tool_name,
                state: octarium_domain::ActivityState::Interrupted,
            } => {
                // An interruption supplies no observed execution interval.
                // Omit only this exact clock.
                if self
                    .tool_clocks
                    .get(tool_call_id)
                    .and_then(Option::as_ref)
                    .is_some_and(|observed| {
                        observed.tool_name == *tool_name
                            && matches!(observed.timing, ActivityTiming::Running { .. })
                    })
                {
                    self.tool_clocks.insert(tool_call_id.clone(), None);
                    self.conversation.tool_timings.remove(tool_call_id);
                }
                return;
            }
            _ => return,
        };
        // Only an attached runtime can establish local event observations.
        if !self.runtime.attached {
            return;
        }
        use std::collections::btree_map::Entry;
        match self.tool_clocks.entry(id.clone()) {
            Entry::Vacant(entry) => {
                // A reused ID from an earlier generation cannot borrow its
                // completed value or safely identify a new transcript row.
                let observed =
                    (start && !self.conversation.tool_timings.contains_key(id)).then(|| {
                        ObservedToolTiming {
                            tool_name: name.clone(),
                            timing: ActivityTiming::Running { started_at: now },
                        }
                    });
                entry.insert(observed);
            }
            Entry::Occupied(mut entry) => {
                // History reconciliation may have invalidated this identity.
                // A delayed/duplicate completion must not resurrect its value.
                if !self.conversation.tool_timings.contains_key(id) {
                    *entry.get_mut() = None;
                }
                if let Some(observed) = entry.get_mut() {
                    if observed.tool_name != *name
                        || (start && matches!(observed.timing, ActivityTiming::Completed { .. }))
                    {
                        // No attempt sequence exists: duplicate vs ID reuse is
                        // ambiguous after completion, so omit rather than lie.
                        *entry.get_mut() = None;
                    } else if !start && let ActivityTiming::Running { started_at } = observed.timing
                    {
                        observed.timing = ActivityTiming::Completed {
                            elapsed: now.saturating_duration_since(started_at),
                        };
                    }
                }
            }
        }
        if let Some(observed) = self.tool_clocks.get(id).and_then(Option::as_ref) {
            self.conversation
                .tool_timings
                .insert(id.clone(), observed.clone());
        } else {
            self.conversation.tool_timings.remove(id);
        }
    }

    pub(super) fn observe_work_clock(&mut self, now: std::time::Instant) {
        match self.summary.runtime_state {
            RuntimeState::Running | RuntimeState::Retrying | RuntimeState::Compacting => {
                self.conversation.start_work(now);
            }
            RuntimeState::Starting | RuntimeState::Stopping => {}
            _ => {
                if self.conversation.finish_work(now) {
                    self.transcript_revision.sources += 1;
                    self.prompt_history_revision += 1;
                }
            }
        }
    }
}

/// Runtime-state transition for one typed session event.
///
/// This is the resource-side single source of truth for the catalog badge. It
/// replaces the shell-level helper of the same shape once session resources own
/// runtime state.
pub(super) fn runtime_state_after(event: &SessionEvent, current: &RuntimeState) -> RuntimeState {
    match event {
        SessionEvent::AgentStart | SessionEvent::TurnStart => RuntimeState::Running,
        // Custom/subagent, system and echoed user messages can arrive outside
        // a parent turn. Their transcript streaming phase is not delivery
        // authority: promoting them would bind an idle composer to a queue
        // draft until the next settlement, hiding the visible Prompt.
        SessionEvent::MessageStart { message }
            if message.role == octarium_domain::session::message::MessageRole::Assistant =>
        {
            RuntimeState::Running
        }
        SessionEvent::AgentSettled => RuntimeState::Idle,
        SessionEvent::RetryStart { .. } => RuntimeState::Retrying,
        SessionEvent::RetryEnd { .. } => RuntimeState::Running,
        SessionEvent::CompactionStart { .. } => RuntimeState::Compacting,
        SessionEvent::CompactionEnd { will_retry, .. } => {
            if *will_retry {
                RuntimeState::Retrying
            } else {
                RuntimeState::Running
            }
        }
        SessionEvent::ExtensionRequest(_) => RuntimeState::WaitingForInput,
        SessionEvent::ExtensionError { .. } => current.clone(),
        _ => current.clone(),
    }
}

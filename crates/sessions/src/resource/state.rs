use std::sync::Arc;

use morino_domain::{
    self as domain, ConversationPhase,
    session::{message::NormalizedMessage, permission::PermissionRequest},
};
use morino_logging::{LogContext, Logger};
use morino_telemetry::STATE_CHANGED;

use super::{
    ClosePhase, CloseRequest, CloseStateError, ComposerMode, ConversationDrafts, ConversationState,
    DEFAULT_STOP_GRACE, HistorySource, Instant, PathBuf, PresentationState, RetainedOwner,
    RuntimeAttachError, RuntimeLease, RuntimeSlot, RuntimeState, SessionId, SessionResource,
    SessionSummary, StopDirective, TranscriptRevision, ViewportCustody,
};

impl SessionResource {
    /// Creates the retained state for one session tab.
    pub fn new(mut summary: SessionSummary) -> Self {
        summary.name = domain::session::catalog::explicit_name(summary.name.as_deref());
        summary.name_display = summary
            .name
            .as_deref()
            .map(|s| Arc::from(domain::session::catalog::display_title(s)));
        Self {
            logger: None,
            observation_producer: Default::default(),
            retained_owner: RetainedOwner(Arc::new(())),
            history_source: HistorySource::allocate(),
            viewport_custody: Some(ViewportCustody::default()),
            settings: Default::default(),
            observed_name: summary.name.clone(),
            summary,
            user_title: None,
            auto_name: None,
            native_session_id: None,
            runtime: RuntimeSlot::default(),
            permissions: Vec::new(),
            permission_timeout: None,
            queue_state: None,
            conversation: ConversationState::default(),
            command_inventory: None,
            command_inventory_version: 0,
            pending_commands: Default::default(),
            command_labels: Default::default(),
            pending_client_message_ids: Default::default(),
            client_message_ids_by_entry: Default::default(),
            tool_clocks: Default::default(),
            transcript_revision: TranscriptRevision::default(),
            prompt_history_revision: 0,
            queue_source_revision: 0,
            presentation: PresentationState::default(),
            close: ClosePhase::Open,
            workspace_preparation: None,
            stop_grace: DEFAULT_STOP_GRACE,
        }
    }

    pub fn with_logger(mut self, logger: Option<Logger>) -> Self {
        self.logger = logger;
        self
    }

    pub fn with_session_identity(mut self, context: &LogContext) -> Self {
        self.observation_producer = self.observation_producer.with_session_identity(context);
        self
    }

    fn log_state_transition(&self, before: &'static str, after: &'static str) {
        if before != after
            && let Some(logger) = &self.logger
        {
            logger.emit(
                &STATE_CHANGED,
                &self.observation_producer.context(
                    logger,
                    &self.summary.id.0,
                    self.runtime.generation,
                ),
                |f| {
                    f.label("before", before);
                    f.label("after", after);
                },
            );
        }
    }

    /// Captures identity that survives this owner's in-place state transitions.
    pub fn retained_owner(&self) -> RetainedOwner {
        self.retained_owner.clone()
    }

    /// Owner identity of this resource. Events for another identity are rejected.
    pub fn session_id(&self) -> &SessionId {
        &self.summary.id
    }

    /// Identity of the source behind retained history, separate from retained
    /// ownership. A different marker means the resource adopted a different
    /// session file or native session identity; stable ownership alone does not
    /// imply a stable history source.
    pub fn history_source(&self) -> HistorySource {
        self.history_source.clone()
    }

    /// A retained projection can outlive a locator change. Until retained
    /// history is independently re-established, do not authorize its reuse.
    pub fn viewport_custody(&self) -> Option<ViewportCustody> {
        self.viewport_custody.clone()
    }

    /// Invalidate outstanding publication proofs before releasing the owner.
    pub fn revoke_viewport_custody(&mut self) {
        if let Some(custody) = self.viewport_custody.take() {
            custody.revoke();
        }
    }

    fn rotate_history_source(&mut self) {
        let initial_source = self.viewport_custody.is_some() && !self.has_history_source_evidence();
        self.revoke_viewport_custody();
        if initial_source {
            self.viewport_custody = Some(ViewportCustody::default());
        }
        self.history_source = HistorySource::allocate();
    }

    fn has_history_source_evidence(&self) -> bool {
        // A fresh locator may be established before the first runtime or any
        // retained history. After that, a rotation may leave old rows or
        // pending observations behind, even through a subsequent Full read.
        self.runtime.latest != 0
            || !self.conversation.timeline.is_empty()
            || !self.conversation.history_entries.is_empty()
            || self.conversation.last_entry_id.is_some()
            || self.conversation.leaf_id.is_some()
            || self.conversation.streaming.is_some()
    }

    pub fn native_session_id(&self) -> Option<&SessionId> {
        self.native_session_id.as_ref()
    }

    pub fn adopt_native_session_id(&mut self, native: SessionId) {
        if self.native_session_id.as_ref() != Some(&native) {
            self.rotate_history_source();
            if self.native_session_id.is_some() {
                self.conversation.retire_previews();
            }
        }
        self.native_session_id = Some(native);
    }

    /// Lightweight catalog summary: name, runtime state, last activity, badge.
    pub fn summary(&self) -> &SessionSummary {
        &self.summary
    }

    /// Sets or clears the daemon-owned override, independently of native metadata.
    pub fn set_user_title(&mut self, title: Option<String>) {
        self.user_title = title;
        self.refresh_name();
    }

    pub fn has_user_title(&self) -> bool {
        self.user_title.is_some()
    }

    pub fn auto_name(&self) -> Option<&domain::session::SessionAutoName> {
        self.auto_name.as_ref()
    }

    /// Sets or clears the durable automatic session name without overriding a
    /// user-owned title.
    pub fn set_auto_name(&mut self, auto_name: Option<domain::session::SessionAutoName>) {
        self.auto_name = auto_name;
        self.refresh_name();
    }

    /// Records a native/history name without overriding a user or automatic title.
    pub fn set_observed_name(&mut self, name: Option<String>) {
        self.observed_name = domain::session::catalog::explicit_name(name.as_deref());
        if self.user_title.is_none() && self.auto_name.is_none() {
            self.refresh_name();
        }
    }

    pub(super) fn refresh_name(&mut self) {
        self.summary.name = self
            .user_title
            .as_deref()
            .or_else(|| self.auto_name.as_ref().map(|auto| auto.name.as_str()))
            .or(self.observed_name.as_deref())
            .map(str::to_owned);
        self.summary.name_display = self
            .summary
            .name
            .as_deref()
            .map(|s| Arc::from(domain::session::catalog::display_title(s)));
    }

    pub fn cache_first_message(&mut self, message: &NormalizedMessage) {
        if self.summary.first_message.is_none() {
            self.cache_first_message_title(domain::session::catalog::first_user_display_title(
                message,
            ));
        }
    }

    pub fn cache_first_message_title(&mut self, title: Option<String>) {
        if self.summary.first_message.is_none() {
            self.summary.first_message = title.map(Arc::from);
        }
    }

    /// Records the transcript file backing this session.
    ///
    /// Only an actual file change rotates the history source; a repeated equal
    /// value, including repeated [`None`], leaves it alone.
    pub fn set_session_file(&mut self, session_file: Option<PathBuf>) {
        self.update_session_file(session_file, false);
    }

    /// A locator change independently confirmed by the runtime as the same
    /// native source. The read fence still rotates; preview custody does not.
    pub fn set_continuous_session_file(&mut self, session_file: PathBuf) {
        self.update_session_file(Some(session_file), true);
    }

    fn update_session_file(&mut self, session_file: Option<PathBuf>, continuous: bool) {
        if self.summary.session_file != session_file {
            self.rotate_history_source();
            if !continuous && self.summary.session_file.is_some() {
                self.conversation.retire_previews();
            }
        }
        self.summary.session_file = session_file;
    }

    /// True when a submitted prompt uses steering/follow-up delivery and its
    /// matching draft slot. Startup blocks close, but before a turn begins its
    /// first prompt still uses plain delivery and the prompt draft.
    pub fn uses_queue_drafts(&self) -> bool {
        self.summary.runtime_state.blocks_archive()
            && !matches!(self.summary.runtime_state, RuntimeState::Starting)
    }

    /// Process generation currently attached to this resource.
    pub fn runtime_generation(&self) -> Option<u64> {
        self.runtime.lease().map(|lease| lease.generation())
    }

    pub fn has_runtime(&self) -> bool {
        self.runtime.attached
    }

    /// Provider quiescence can complete only an observed parent settlement.
    pub fn has_observed_parent_settlement(&self) -> bool {
        self.runtime.attached && self.runtime.parent_settled
    }

    pub fn runtime_state(&self) -> &RuntimeState {
        &self.summary.runtime_state
    }

    /// A retained failure permits idle controls only after runtime work ends.
    /// Keep ordinary settled startup behavior for deferred settings unchanged.
    pub fn has_finished_turn(&self) -> bool {
        self.conversation.phase.is_finished()
            && (self.conversation.phase != ConversationPhase::Failed
                || !self.summary.runtime_state.blocks_archive())
    }

    /// Records an externally observed runtime state, such as a shell-level
    /// command failure, without touching conversation state.
    pub fn set_runtime_state(&mut self, state: RuntimeState) {
        if matches!(state, RuntimeState::Dormant | RuntimeState::Crashed { .. }) {
            self.omit_running_tool_timings();
        }
        let before = morino_telemetry::state(&self.summary.runtime_state);
        let after = morino_telemetry::state(&state);
        self.summary.runtime_state = state;
        self.log_state_transition(before, after);
        self.observe_work_clock(Instant::now());
    }

    /// Attaches the generation returned by the runtime supervisor.
    ///
    /// One resource owns at most one live runtime, so a second attach is an
    /// error rather than a restart. This is what keeps reopening an existing
    /// session on the focus path. A pending close decision also refuses a new
    /// runtime: the caller must cancel or confirm the close first.
    pub fn attach_runtime(&mut self, generation: u64) -> Result<RuntimeLease, RuntimeAttachError> {
        if self.workspace_switch_prepared() {
            return Err(RuntimeAttachError::Closing);
        }
        match self.close {
            ClosePhase::Closed => return Err(RuntimeAttachError::Disposed),
            ClosePhase::Decision { .. } | ClosePhase::Stopping { .. } => {
                return Err(RuntimeAttachError::Closing);
            }
            ClosePhase::ForceStopping { .. } => {
                return Err(RuntimeAttachError::Closing);
            }
            ClosePhase::Open => {}
        }
        if self.runtime.attached {
            return Err(RuntimeAttachError::AlreadyAttached {
                generation: self.runtime.generation,
            });
        }
        if generation <= self.runtime.latest {
            return Err(RuntimeAttachError::StaleGeneration {
                generation,
                latest: self.runtime.latest,
            });
        }
        self.omit_running_tool_timings();
        // Retain only ID tombstones: a later generation cannot safely reuse
        // a call ID already present in this retained transcript.
        for observed in self.tool_clocks.values_mut() {
            *observed = None;
        }
        self.permissions.clear();
        self.permission_timeout = None;
        self.queue_state = None;
        self.clear_command_inventory();
        self.runtime = RuntimeSlot {
            generation,
            attached: true,
            latest: generation,
            parent_settled: false,
            task: Default::default(),
        };
        self.conversation.session_liveness = None;
        self.conversation.subagent_status_uncertain = false;
        self.conversation.subagents = None;
        self.settings.invalidate_runtime();
        self.conversation.retire_previews();
        self.conversation
            .mark_runtime_attached_for_history_reconciliation();
        self.transcript_revision.retire();
        let before = morino_telemetry::state(&self.summary.runtime_state);
        self.summary.runtime_state = RuntimeState::Starting;
        self.log_state_transition(before, "starting");
        Ok(RuntimeLease { generation })
    }

    pub fn permissions(&self) -> &[PermissionRequest] {
        &self.permissions
    }

    pub fn permission_timeout(&self) -> Option<&(u64, String)> {
        self.permission_timeout.as_ref()
    }

    /// Normalized conversation projection of this session.
    pub fn conversation(&self) -> &ConversationState {
        &self.conversation
    }

    pub fn conversation_mut(&mut self) -> &mut ConversationState {
        self.transcript_revision.invalidate();
        self.prompt_history_revision += 1;
        self.queue_source_revision += 1;
        &mut self.conversation
    }

    pub fn prompt_history_revision(&self) -> u64 {
        self.prompt_history_revision
    }

    pub fn queue_source_revision(&self) -> u64 {
        self.queue_source_revision
    }

    pub fn transcript_revision(&self) -> &TranscriptRevision {
        &self.transcript_revision
    }

    /// Per-session composer drafts. These live in the conversation projection,
    /// so this is a convenience accessor rather than a second copy.
    pub fn drafts(&self) -> &ConversationDrafts {
        &self.conversation.drafts
    }

    pub fn drafts_mut(&mut self) -> &mut ConversationDrafts {
        &mut self.conversation.drafts
    }

    /// Marks this session as the mounted foreground tab, or as a retained
    /// background tab.
    ///
    /// Activating clears the unread badge. Deactivating never touches the
    /// runtime, drafts, queues, or scroll state.
    pub fn set_active(&mut self, active: bool) {
        self.presentation.set_active(active);
        if active {
            self.summary.unread_activity = false;
        }
    }

    pub fn clear_unread_activity(&mut self) {
        self.summary.unread_activity = false;
    }

    pub fn is_active(&self) -> bool {
        self.presentation.is_active()
    }

    pub fn composer_mode(&self) -> ComposerMode {
        self.presentation.composer_mode()
    }

    pub fn set_composer_mode(&mut self, mode: ComposerMode) {
        self.presentation.set_composer_mode(mode);
    }

    pub fn is_expanded(&self, item_id: &str) -> bool {
        self.presentation.is_expanded(item_id)
    }

    pub fn set_expanded(&mut self, item_id: impl Into<String>, expanded: bool) {
        self.presentation.set_expanded(item_id, expanded);
    }

    /// Whether heavy, presentation-only conversation work is warranted.
    ///
    /// An inactive or closing resource keeps applying model updates without
    /// mounting its conversation view.
    pub fn mounts_conversation(&self) -> bool {
        self.presentation.is_active()
            && matches!(self.close, ClosePhase::Open | ClosePhase::Decision { .. })
    }

    /// Parent conversation work, including pending settings and runtime startup.
    pub fn has_active_work(&self) -> bool {
        self.settings.operation.is_some()
            || self.settings.catalog_loading
            || self.summary.runtime_state.blocks_archive()
            || !self.conversation.is_idle()
    }

    /// Includes descendant execution and notices that still need this runtime.
    pub fn has_retained_work(&self) -> bool {
        self.has_active_work()
            || self.conversation.has_retained_extension_work()
            || self
                .conversation
                .activities
                .values()
                .any(|activity| activity.awaiting_process_exit)
    }
}

impl SessionResource {
    pub fn close_phase(&self) -> ClosePhase {
        self.close
    }

    pub fn is_disposed(&self) -> bool {
        matches!(self.close, ClosePhase::Closed)
    }

    /// Asks to close this session tab.
    ///
    /// A session with neither a runtime nor active work releases immediately. A
    /// session with active work records a pending decision and changes nothing
    /// else, so a later [`Self::cancel_close`] restores exactly the
    /// pre-request state. An idle session that still owns a live process gets a
    /// generation-bearing release directive instead of an immediate release:
    /// the caller stops that generation and acknowledges with
    /// [`Self::note_stopped`], and the resource keeps ownership until then.
    /// An idle close never prompts the user.
    pub fn request_close(&mut self, now: Instant) -> CloseRequest {
        match self.close {
            ClosePhase::Open => {
                // Explicit close keeps main's active-work semantics. A started
                // runtime also asks before dropping provider-observed activity
                // or a descendant snapshot that still blocks retirement; an
                // unstarted session holds no agent work to protect. Uncertain
                // or malformed descendant status never prompts: it only
                // suspends automatic retirement, which healthy started
                // runtimes no longer perform.
                let retained = self.runtime.lease().is_some()
                    && self.conversation.requires_close_confirmation();
                if self.has_active_work() || retained {
                    self.close = ClosePhase::Decision {
                        generation: self.runtime.lease().map(|lease| lease.generation()),
                    };
                    CloseRequest::AwaitDecision
                } else if let Some(lease) = self.runtime.lease() {
                    let generation = lease.generation();
                    self.close = ClosePhase::Stopping {
                        generation,
                        deadline: now + self.stop_grace,
                    };
                    let before = morino_telemetry::state(&self.summary.runtime_state);
                    self.summary.runtime_state = RuntimeState::Stopping;
                    self.log_state_transition(before, "stopping");
                    CloseRequest::ReleaseRuntime { generation }
                } else {
                    self.close = ClosePhase::Closed;
                    CloseRequest::ReleaseImmediately
                }
            }
            ClosePhase::Decision { .. } | ClosePhase::Stopping { .. } | ClosePhase::Closed => {
                CloseRequest::AlreadyClosing
            }
            ClosePhase::ForceStopping { .. } => CloseRequest::AlreadyClosing,
        }
    }

    /// Withdraws a pending Stop and Close / Cancel decision.
    ///
    /// Returns true when a decision was pending. The runtime, drafts, queues,
    /// scroll state, and runtime generation are untouched either way.
    pub fn cancel_close(&mut self) -> bool {
        match self.close {
            ClosePhase::Decision { .. } => {
                self.close = ClosePhase::Open;
                true
            }
            ClosePhase::Open | ClosePhase::Stopping { .. } | ClosePhase::Closed => false,
            ClosePhase::ForceStopping { .. } => false,
        }
    }

    /// Accepts Stop and Close; the controller schedules bounded shutdown.
    ///
    /// The stop directive is built from the lease the resource holds right now,
    /// not from the generation cached when the decision was recorded. A process
    /// that exited during the decision therefore releases without a stop
    /// command aimed at a generation that is already gone.
    pub fn confirm_stop_and_close(
        &mut self,
        now: Instant,
    ) -> Result<StopDirective, CloseStateError> {
        match self.close {
            ClosePhase::Decision { .. } => match self.runtime.lease() {
                Some(lease) => {
                    let generation = lease.generation();
                    self.close = ClosePhase::Stopping {
                        generation,
                        deadline: now + self.stop_grace,
                    };
                    let before = morino_telemetry::state(&self.summary.runtime_state);
                    self.summary.runtime_state = RuntimeState::Stopping;
                    self.log_state_transition(before, "stopping");
                    Ok(StopDirective::Stop { generation })
                }
                None => {
                    self.close = ClosePhase::Closed;
                    Ok(StopDirective::ReleaseImmediately)
                }
            },
            ClosePhase::Stopping { .. } => Ok(StopDirective::AlreadyStopping),
            ClosePhase::ForceStopping { .. } => Ok(StopDirective::AlreadyStopping),
            ClosePhase::Open => Err(CloseStateError::NoDecisionPending),
            ClosePhase::Closed => Err(CloseStateError::Released),
        }
    }

    /// Records that the owned runtime stopped, graceful or forced.
    ///
    /// `generation` must match the generation the close is waiting on. A
    /// completion for any other generation is ignored, so a stale callback
    /// cannot close, or detach, a replacement runtime. Returns true once the
    /// resource is released and the caller may remove the tab and drop it.
    pub fn note_stopped(&mut self, generation: u64) -> bool {
        let matches_pending = match self.close {
            ClosePhase::Stopping {
                generation: pending,
                ..
            } => pending == generation,
            ClosePhase::ForceStopping {
                generation: pending,
            } => pending == generation,
            ClosePhase::Open | ClosePhase::Decision { .. } | ClosePhase::Closed => false,
        };
        if !matches_pending {
            return false;
        }
        self.close = ClosePhase::Closed;
        self.permissions.clear();
        self.queue_state = None;
        self.clear_command_inventory();
        if self.conversation.interrupt_compaction() {
            self.transcript_revision.sources += 1;
            self.prompt_history_revision += 1;
            self.queue_source_revision += 1;
        }
        self.omit_running_tool_timings();
        self.conversation.clear_pending_tool_process_exits();
        if self.conversation.finish_work(Instant::now()) {
            self.transcript_revision.sources += 1;
            self.prompt_history_revision += 1;
        }
        self.runtime.attached = false;
        self.conversation.retire_previews();
        self.transcript_revision.retire();
        true
    }

    /// Trim confirmed history from the daemon's in-memory hot window without
    /// bumping `transcript_revision.sources` or discarding live custody.
    pub fn trim_hot_window(
        &mut self,
        max_timeline_items: usize,
        max_hidden_entries: usize,
        strip_old_entry_raw: bool,
    ) -> morino_domain::session::projection::HotWindowTrim {
        let trim = self.conversation.trim_hot_window(
            max_timeline_items,
            max_hidden_entries,
            strip_old_entry_raw,
        );
        if trim.timeline_removed > 0 {
            self.transcript_revision
                .shift_trimmed_timeline(trim.timeline_removed);
        }
        trim
    }
}

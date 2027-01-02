//! Correlated attached settings reads. Transport admission never confirms selection.
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentObservation, AgentResponse, AgentRuntimeHost, AttachHistoryMode, Capability,
    HistoryAnchor, ResponsePayload, SessionIntent, SessionRecoverySupport, SessionSelection,
    SettingsDiscovery,
};
use morino_api::{BackendError, CommandResult, ErrorCode, identity::SessionKey};
use morino_domain::{
    ActivityState, HistoryApplyMode, HistoryEffect, RuntimeState, SessionId,
    session::history::SessionEntryKind,
};
use morino_sessions::{
    SettingsFailureKind, SettingsStage,
    resource::settings::DeferredSettingsRead,
    service::{CommandAttemptError, ExecutionFeedback},
};

use crate::backend::LocalBackendWorker;

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    /// Receipt-less observations share identity and revision fences, but never
    /// participate in the correlated settings-operation completion protocol.
    pub(in crate::backend) fn project_observed_selection_changed(
        &mut self,
        id: &SessionId,
        generation: u64,
        selection: SessionSelection,
    ) -> bool {
        // Only adapters supplying complete discovered facts use this channel.
        if selection.settings.is_none() {
            return false;
        }
        if self
            .state
            .services
            .runtime
            .native_session_id(id)
            .map(|native| native.0.as_str())
            != Some(selection.session_id.as_str())
        {
            self.state.services.runtime.quarantine(id, generation);
            if let Some(resource) = self.state.sessions.get_mut(id) {
                resource.settings.invalidate_runtime();
                resource.set_runtime_state(RuntimeState::Crashed {
                    reason: "Agent returned a different session identity".into(),
                });
            }
            self.apply_settings_diagnostic(
                id,
                "Agent returned a different session identity".into(),
            );
            self.state
                .services
                .runtime
                .stop_generation(id.clone(), generation);
            return true;
        }
        if let Some(path) = selection.session_file.as_ref()
            && let Err(detail) =
                self.state
                    .services
                    .runtime
                    .confirm_native_source(id, generation, Path::new(path))
        {
            self.state.services.runtime.quarantine(id, generation);
            self.fail_settings_projection(id, detail.clone());
            self.apply_settings_diagnostic(id, detail);
            self.state
                .services
                .runtime
                .stop_generation(id.clone(), generation);
            return true;
        }
        let Some(resource) = self.state.sessions.get_mut(id) else {
            return false;
        };
        if !resource.settings.accepts_selection(&selection, true) {
            return false;
        }
        resource.settings.observe_selection(selection);
        true
    }

    pub(in crate::backend) fn bootstrap_attached_settings(
        &mut self,
        key: &SessionKey,
    ) -> Result<CommandResult, BackendError> {
        let session_discovery = self
            .state
            .services
            .runtime
            .session_profile(&key.session)
            .is_some_and(|profile| profile.settings_discovery() == SettingsDiscovery::Session);
        let result = self.refresh_attached_settings(key)?;
        if let Some(generation) = self.state.services.runtime.generation(&key.session) {
            let context = self.state.sessions.sessions[&key.session].settings.context;
            self.bind_prompt_bootstrap(&key.session, generation, context);
            let settings = &mut self
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .expect("retained session")
                .settings;
            if session_discovery {
                settings.catalog_loading = false;
            }
            if let Some(operation) = settings.operation.as_mut() {
                operation.history_done = false;
            }
            if let Some(request) = self
                .state
                .services
                .runtime
                .pending_settings_read(&key.session, settings.context)
            {
                settings.bootstrap_read = Some((generation, settings.context, request));
            } else {
                for read in &mut settings.unsent_reads {
                    if read.context == settings.context
                        && read.command == SessionIntent::ReadSelection
                    {
                        read.bootstrap = true;
                    }
                }
            }
        }
        Ok(result)
    }

    pub(in crate::backend) fn refresh_attached_settings(
        &mut self,
        key: &SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.state
            .services
            .runtime
            .revoke_queue_dispatch(&key.session);
        let context = self
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("retained session")
            .settings
            .begin(SettingsStage::Synchronizing, Instant::now());
        self.state
            .services
            .runtime
            .set_settings_context(&key.session, context);
        let result = self.send_settings_read(&key.session, SessionIntent::ReadSelection);
        self.publish_session(&key.session)?;
        result?;
        Ok(CommandResult::Applied { revision: 0 })
    }

    fn fail_settings_projection(&mut self, id: &SessionId, detail: impl Into<String>) {
        self.state.services.runtime.revoke_queue_dispatch(id);
        if let Some(resource) = self.state.sessions.get_mut(id) {
            let kind = match resource.settings.operation.as_ref().map(|op| op.stage) {
                Some(SettingsStage::Setting) => SettingsFailureKind::Rejected,
                Some(SettingsStage::Synchronizing) => SettingsFailureKind::Sync,
                _ => SettingsFailureKind::Read,
            };
            resource.settings.fail(kind, detail);
        }
    }

    pub(in crate::backend) fn fail_history_projection(
        &mut self,
        id: &SessionId,
        current: bool,
        detail: impl Into<String>,
    ) {
        let detail = detail.into();
        // Only attachment explicitly includes history in its synchronization fence.
        // A separate history read must not revoke a model/thinking confirmation.
        if current
            && self.state.sessions.get(id).is_some_and(|resource| {
                resource
                    .settings
                    .operation
                    .as_ref()
                    .is_some_and(|op| !op.history_done)
            })
        {
            self.fail_settings_projection(id, detail.clone());
        }
        self.apply_settings_diagnostic(id, detail);
    }

    fn send_settings_read(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<(), BackendError> {
        match self
            .state
            .services
            .runtime
            .try_send_command(id, command.clone())
        {
            Ok(request) => {
                let context = self.state.sessions.sessions[id].settings.context;
                self.note_prompt_bootstrap_history(id, context, &request, &command);
                Ok(())
            }
            Err(CommandAttemptError::MutexWouldBlock) => {
                let lease = self.state.services.runtime.lease(id).ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::NotRunning,
                        "Agent runtime ended before settings read",
                    )
                })?;
                let settings = &mut self
                    .state
                    .sessions
                    .sessions
                    .get_mut(id)
                    .expect("retained session")
                    .settings;
                let operation = settings.operation.as_ref().ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::SynchronizationFailed,
                        "Settings read has no retained operation",
                    )
                })?;
                if !settings
                    .unsent_reads
                    .iter()
                    .any(|read| read.context == settings.context && read.command == command)
                {
                    // History has independent deferred custody.
                    debug_assert!(matches!(
                        command,
                        SessionIntent::ReadSelection | SessionIntent::ReadThinkingLevels
                    ));
                    settings.unsent_reads.push(DeferredSettingsRead {
                        lease,
                        context: settings.context,
                        deadline: operation.deadline,
                        command,
                        bootstrap: false,
                    });
                }
                Ok(())
            }
            Err(CommandAttemptError::Refused(feedback)) => {
                self.refuse_settings_read(id, &command, feedback)
            }
        }
    }

    fn refuse_settings_read(
        &mut self,
        id: &SessionId,
        _command: &SessionIntent,
        feedback: ExecutionFeedback,
    ) -> Result<(), BackendError> {
        let detail = format!("Could not read agent settings: {feedback:?}");
        if feedback == ExecutionFeedback::Busy {
            if let Some(resource) = self.state.sessions.get_mut(id) {
                resource.settings.fail(SettingsFailureKind::Busy, &detail);
            }
            Err(BackendError::new(ErrorCode::Busy, detail))
        } else {
            self.fail_settings_projection(id, &detail);
            Err(BackendError::new(ErrorCode::SynchronizationFailed, detail))
        }
    }

    pub(in crate::backend) fn advance_settings_reads(
        &mut self,
        now: Instant,
        changed: &mut Vec<SessionId>,
    ) {
        let work = self
            .state
            .sessions
            .sessions
            .iter_mut()
            .flat_map(|(id, resource)| {
                std::mem::take(&mut resource.settings.unsent_reads)
                    .into_iter()
                    .map(|read| (id.clone(), read))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (id, read) in work {
            let current = self
                .state
                .services
                .runtime
                .validate_lease(&read.lease)
                .is_ok()
                && self.state.services.runtime.extension_lifecycle_open(&id)
                && !self.state.services.runtime.retirement_started()
                && self.state.sessions.get(&id).is_some_and(|resource| {
                    resource.runtime_generation() == Some(read.lease.generation)
                        && resource.settings.context == read.context
                        && resource
                            .settings
                            .operation
                            .as_ref()
                            .is_some_and(|op| op.deadline == read.deadline)
                        && matches!(
                            resource.close_phase(),
                            morino_domain::session::presentation::ClosePhase::Open
                        )
                        && !matches!(resource.runtime_state(), RuntimeState::Crashed { .. })
                        && !resource.workspace_switch_prepared()
                });
            if !current {
                continue;
            }
            if now >= read.deadline {
                self.fail_settings_projection(&id, "Agent settings timed out");
                if !changed.contains(&id) {
                    changed.push(id);
                }
                continue;
            }
            match self
                .state
                .services
                .runtime
                .try_send_command(&id, read.command.clone())
            {
                Ok(receipt) => {
                    self.note_prompt_bootstrap_history(&id, read.context, &receipt, &read.command);
                    if read.bootstrap {
                        self.state
                            .sessions
                            .sessions
                            .get_mut(&id)
                            .expect("retained session")
                            .settings
                            .bootstrap_read = Some((read.lease.generation, read.context, receipt));
                    }
                }
                Err(CommandAttemptError::MutexWouldBlock) => {
                    self.state
                        .sessions
                        .sessions
                        .get_mut(&id)
                        .expect("retained session")
                        .settings
                        .unsent_reads
                        .push(read);
                }
                Err(CommandAttemptError::Refused(feedback)) => {
                    let _ = self.refuse_settings_read(&id, &read.command, feedback);
                    if !changed.contains(&id) {
                        changed.push(id);
                    }
                }
            }
        }
    }

    pub(in crate::backend) fn refresh_settings_history(&mut self, id: &SessionId) {
        if self.state.services.runtime.history_pending(id)
            || self.state.history.deferred_history_reads.contains_key(id)
        {
            self.state.history.history_refresh.insert(id.clone());
            return;
        }
        let requires_runtime_history = self
            .state
            .services
            .runtime
            .session_catalog(id)
            .is_ok_and(|catalog| catalog.requires_runtime_history(id));
        let attach_mode = self
            .state
            .services
            .runtime
            .negotiated_recovery(id)
            .map(SessionRecoverySupport::attach_history_mode);
        let no_replay_runtime = matches!(
            attach_mode,
            Some(AttachHistoryMode::NoReplayResume | AttachHistoryMode::AdoptedLiveProcess)
        );
        let force_full = if no_replay_runtime {
            self.state.sessions.sessions.get(id).is_some_and(|r| {
                r.settings
                    .operation
                    .as_ref()
                    .is_some_and(|op| !op.history_done)
            })
        } else {
            self.state
                .sessions
                .opening
                .sessions
                .get(id)
                .is_some_and(|opening| opening.needs_full_reconciliation)
                || (requires_runtime_history
                    && self.state.sessions.sessions.get(id).is_some_and(|r| {
                        r.settings
                            .operation
                            .as_ref()
                            .is_some_and(|op| !op.history_done)
                            || r.conversation()
                                .history_entries
                                .first()
                                .is_some_and(|entry| entry.parent_id.is_some())
                    }))
        };
        let since = if force_full {
            None
        } else {
            self.state
                .sessions
                .sessions
                .get(id)
                .and_then(|r| r.conversation().last_entry_id.clone())
        };
        let command = SessionIntent::ReadHistory {
            anchor: since
                .map(HistoryAnchor::After)
                .unwrap_or(HistoryAnchor::Head),
        };
        let _ = self.send_history_read(id, command);
    }

    pub(in crate::backend) fn tick_settings(&mut self, now: Instant, changed: &mut Vec<SessionId>) {
        for (id, resource) in &mut self.state.sessions.sessions {
            if let Some(stage) = resource
                .settings
                .operation
                .as_ref()
                .filter(|op| now >= op.deadline)
                .map(|op| op.stage)
            {
                let kind = match stage {
                    SettingsStage::Setting => SettingsFailureKind::UnknownOutcome,
                    SettingsStage::Synchronizing => SettingsFailureKind::Sync,
                    SettingsStage::Loading => SettingsFailureKind::Read,
                };
                resource.settings.fail(kind, "Agent settings timed out");
                // Invalidate selection replies, retaining accepted history receipts.
                resource.settings.context = resource.settings.context.wrapping_add(1).max(1);
                if !changed.contains(id) {
                    changed.push(id.clone());
                }
            }
        }
    }

    #[cfg(test)]
    pub(in crate::backend) fn project_session_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        response: impl Into<AgentResponse>,
    ) -> bool {
        self.project_observed_session_response(id, generation, response.into(), None)
    }
    pub(in crate::backend) fn project_observed_session_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        response: AgentResponse,
        observation: Option<&AgentObservation>,
    ) -> bool {
        let logger = self.state.services.runtime.logger().cloned();
        let rejected = |reason, command: &str| {
            if let Some(observation) = observation {
                observation.response_rejected(logger.as_ref(), &id.0, generation, command, reason);
            }
        };
        if self
            .state
            .sessions
            .sessions
            .get(id)
            .is_some_and(|r| matches!(r.runtime_state(), RuntimeState::Crashed { .. }))
        {
            rejected(
                "runtime_crashed",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        let Some(request) = response.id.as_deref() else {
            rejected(
                "missing_id",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        };
        if !self.state.services.runtime.queue_response_matches(
            id,
            request,
            response.command.as_deref(),
        ) || !self
            .state
            .services
            .runtime
            .queue_payload_matches(id, request, &response)
        {
            rejected(
                "queue_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        if !self.permission_response_matches(id, generation, request, response.command.as_deref()) {
            rejected(
                "permission_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        if !self.rename_response_matches(id, generation, request, &response) {
            rejected(
                "rename_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        if !self.native_response_matches(id, generation, request, response.command.as_deref()) {
            rejected(
                "native_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        if !self.command_discovery_response_matches(
            id,
            generation,
            request,
            response.command.as_deref(),
        ) {
            rejected(
                "discovery_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        if !self.observe_reserved_acceptance(id, generation, request, &response) {
            rejected(
                "reserved_prompt_correlation",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        }
        let Some(receipt) = self.state.services.runtime.correlate(id, request) else {
            rejected(
                "unowned_request",
                response.command.as_deref().unwrap_or("unknown"),
            );
            return false;
        };
        if receipt.kind == "get_entries"
            && !self.complete_history_read_source(id, generation, request)
        {
            // The runtime correlation is consumed, but the source fence owns
            // every projection effect. Stale scope never reaches settings,
            // history, recovery, cache-first or bootstrap code.
            rejected("stale_history_source", "get_entries");
            if self.state.history.history_refresh.remove(id) {
                self.refresh_settings_history(id);
            }
            return false;
        }
        if matches!(
            receipt.kind.as_str(),
            "clear_queue" | "resume_queue" | "abort"
        ) || (receipt.kind == "prompt"
            && self
                .state
                .queue
                .queue_controls
                .get(id)
                .is_some_and(|s| s.deadline == receipt.deadline))
        {
            self.project_queue_response(id, generation, receipt, response);
            return true;
        }
        if receipt.kind == "decide_permission" {
            self.complete_permission_decision(id, generation, request, &response);
            return true;
        }
        if receipt.kind == "set_session_name" {
            self.complete_rename(id, generation, request, &response);
            return false;
        }
        if receipt.kind == "compact" {
            self.complete_compact(id, generation, request, &response);
            return true;
        }
        if receipt.kind == "get_commands" {
            self.complete_command_discovery(id, generation, request, &response);
            self.complete_inspection_discovery(id, generation, request, &response);
            return false;
        }
        let kind = receipt.kind.as_str();
        if kind == "prompt" {
            if let Some(payload) = self
                .state
                .services
                .runtime
                .prompt_image_response(id, &response)
                && let Some(resource) = self.state.sessions.get_mut(id)
            {
                resource
                    .drafts_mut()
                    .restore_payload(payload.slot, payload.text, payload.images);
                return true;
            }
            return true;
        }
        // Identity checks precede selection-context checks, including stale reads.
        let expected_native = self
            .state
            .services
            .runtime
            .native_session_id(id)
            .map(|id| id.0.clone());
        if kind == "get_state"
            && response.success
            && (response
                .selection_metadata
                .as_ref()
                .and_then(|m| m.session_id.as_deref())
                .is_some_and(|actual| expected_native.as_deref() != Some(actual))
                || matches!(&response.payload, ResponsePayload::Selection(Ok(selection))
                    if expected_native.as_deref() != Some(selection.session_id.as_str())))
        {
            self.state.services.runtime.quarantine(id, generation);
            if let Some(resource) = self.state.sessions.get_mut(id) {
                resource.settings.invalidate_runtime();
                resource.set_runtime_state(RuntimeState::Crashed {
                    reason: "Agent returned a different session identity".into(),
                });
            }
            self.apply_settings_diagnostic(
                id,
                "Agent returned a different session identity".into(),
            );
            self.state
                .services
                .runtime
                .stop_generation(id.clone(), generation);
            return true;
        }
        let current = self
            .state
            .sessions
            .sessions
            .get(id)
            .is_some_and(|r| r.settings.context == receipt.context);
        // The accepted receipt owns the verb. A reply's claimed command must
        // neither relabel a failure nor select another command's projection.
        let diagnostic_changed =
            (current || kind == "bash") && !response.success && kind != "get_entries";
        if diagnostic_changed {
            self.apply_settings_diagnostic(
                id,
                format!(
                    "Agent command {kind} failed: {}",
                    response
                        .error
                        .as_deref()
                        .unwrap_or("Agent rejected the request")
                ),
            );
        }
        // Bash completion belongs to the accepted runtime request, independent
        // of a subsequent selection refresh. Selection reads remain fenced below.
        if kind == "bash" {
            if let Some(activity) = self
                .state
                .sessions
                .sessions
                .get_mut(id)
                .expect("retained")
                .conversation_mut()
                .activities
                .get_mut(request)
            {
                activity.state = if response.success {
                    ActivityState::Succeeded
                } else {
                    ActivityState::Failed
                };
                activity.latest = response.output.clone();
                if let ResponsePayload::Bash { blocks } = &response.payload {
                    activity.output = Some(blocks.clone());
                }
            }
            return true;
        }
        let mut history_source_rotated = false;
        if current && kind == "get_state" && response.success {
            let typed_file = match &response.payload {
                ResponsePayload::Selection(Ok(snapshot)) => {
                    snapshot.session_file.as_ref().map(PathBuf::from)
                }
                _ => None,
            };
            let metadata_file = response
                .selection_metadata
                .as_ref()
                .and_then(|metadata| metadata.file.clone());
            let files_agree = typed_file == metadata_file
                || match (&typed_file, &metadata_file) {
                    (Some(left), Some(right)) => {
                        matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right)
                    }
                    _ => true,
                };
            let projected_file = self
                .state
                .sessions
                .sessions
                .get(id)
                .and_then(|resource| resource.summary().session_file.clone());
            let source = if !files_agree {
                Err("Agent returned conflicting native session locators".to_owned())
            } else if let Some(path) = typed_file.as_ref().or(metadata_file.as_ref()) {
                self.state
                    .services
                    .runtime
                    .confirm_native_source_continuity(
                        id,
                        generation,
                        path,
                        projected_file.as_deref(),
                    )
            } else {
                Ok(false)
            };
            let continuity = match source {
                Ok(continuity) => continuity,
                Err(detail) => {
                    self.state.services.runtime.quarantine(id, generation);
                    self.fail_settings_projection(id, detail.clone());
                    self.apply_settings_diagnostic(id, detail);
                    self.state
                        .services
                        .runtime
                        .stop_generation(id.clone(), generation);
                    return true;
                }
            };
            let (name, file) = if let ResponsePayload::Selection(Ok(snapshot)) = &response.payload {
                (
                    Some(snapshot.session_name.clone()),
                    snapshot.session_file.as_ref().map(PathBuf::from),
                )
            } else {
                let metadata = response.selection_metadata.as_ref();
                (
                    metadata.and_then(|metadata| metadata.name.clone()),
                    metadata.and_then(|metadata| metadata.file.clone()),
                )
            };
            // A projection keeps its normal name/file update in every case.
            // Only a receipt that already matched this resource's source before
            // the update follows the source the projection rotates to here; a
            // pre-existing mismatch stays fenced on its original source.
            let receipt_matched = continuity
                && self
                    .state
                    .history
                    .preview_receipt_scopes
                    .get(id)
                    .is_some_and(|scope| {
                        self.state
                            .sessions
                            .sessions
                            .get(id)
                            .is_some_and(|resource| scope.matches(resource))
                    });
            let rotated = {
                let resource = self.state.sessions.get_mut(id).expect("retained");
                if let Some(name) = name {
                    resource.set_observed_name(name);
                }
                file.and_then(|path| {
                    let before = resource.history_source();
                    if continuity {
                        resource.set_continuous_session_file(path);
                    } else {
                        resource.set_session_file(Some(path));
                    }
                    let after = resource.history_source();
                    (!before.same_source(&after)).then_some(after)
                })
            };
            history_source_rotated = rotated.is_some();
            if receipt_matched
                && let Some(source) = rotated
                && let Some(scope) = self.state.history.preview_receipt_scopes.get_mut(id)
            {
                scope.refine(source);
            }
        }
        if kind == "get_entries" {
            if !response.success {
                if receipt.cursor && self.state.history.history_recovery.insert(id.clone()) {
                    let _ = self.send_history_read(
                        id,
                        SessionIntent::ReadHistory {
                            anchor: HistoryAnchor::Head,
                        },
                    );
                    return true;
                }
                self.state.history.history_recovery.remove(id);
                self.fail_history_projection(
                    id,
                    current,
                    response
                        .error
                        .unwrap_or_else(|| "Could not refresh agent history".into()),
                );
            } else if let ResponsePayload::History(Some(batch)) = response.payload.clone() {
                let recovering = self.state.history.history_recovery.remove(id);
                let refresh_pending = self.state.history.history_refresh.contains(id);
                let bootstrap_source = (!recovering && current && !refresh_pending)
                    .then(|| {
                        self.prompt_bootstrap_history_source(
                            id,
                            generation,
                            receipt.context,
                            request,
                            receipt.cursor,
                        )
                    })
                    .flatten();
                let attach_mode = self
                    .state
                    .services
                    .runtime
                    .negotiated_recovery(id)
                    .map(SessionRecoverySupport::attach_history_mode);
                let no_replay_runtime = matches!(
                    attach_mode,
                    Some(AttachHistoryMode::NoReplayResume | AttachHistoryMode::AdoptedLiveProcess)
                );
                let preserve_without_replay = current
                    && !recovering
                    && !refresh_pending
                    && !receipt.cursor
                    && batch.entries.is_empty()
                    && batch.leaf_id.is_none()
                    && self.state.services.runtime.native_session_id(id).is_some()
                    && no_replay_runtime
                    && self.state.sessions.get(id).is_some_and(|resource| {
                        resource
                            .settings
                            .operation
                            .as_ref()
                            .is_some_and(|op| !op.history_done)
                            && (!resource.conversation().history_entries.is_empty()
                                || !resource.conversation().timeline.is_empty())
                    });
                if preserve_without_replay {
                    if current
                        && !refresh_pending
                        && let Some(resource) = self.state.sessions.get_mut(id)
                        && let Some(op) = resource.settings.operation.as_mut()
                    {
                        op.history_done = true;
                    }
                    self.finish_settings_read(id);
                    self.handoff_prompt_bootstrap_source(id, bootstrap_source, true);
                } else {
                    let no_replay_append = no_replay_runtime
                        && self
                            .state
                            .sessions
                            .get(id)
                            .is_some_and(|r| !r.conversation().history_entries.is_empty());
                    let first_turn_live_catchup = !recovering
                        && !receipt.cursor
                        && !batch.entries.is_empty()
                        && !self
                            .state
                            .sessions
                            .opening
                            .sessions
                            .get(id)
                            .is_some_and(|opening| opening.needs_full_reconciliation)
                        && self.state.sessions.get(id).is_some_and(|r| {
                            r.settings.synchronized
                                && r.settings
                                    .operation
                                    .as_ref()
                                    .is_none_or(|op| op.history_done)
                                && r.conversation().history_entries.is_empty()
                                && r.conversation().hidden_history_entries.is_empty()
                                && r.conversation().last_entry_id.is_none()
                                && r.conversation().leaf_id.is_none()
                                && r.conversation().timeline.iter().any(|item| {
                                    matches!(item, morino_domain::TimelineItem::Message(_))
                                })
                        });
                    let mode = if no_replay_append || first_turn_live_catchup {
                        HistoryApplyMode::Incremental
                    } else if recovering || !receipt.cursor {
                        HistoryApplyMode::Full
                    } else {
                        HistoryApplyMode::Incremental
                    };
                    if let Some(resource) = self.state.sessions.get_mut(id) {
                        for entry in &batch.entries {
                            if let SessionEntryKind::Message(message) = &entry.kind {
                                resource.cache_first_message(message);
                            }
                        }
                        for effect in resource.apply_labeled_history_batch(batch, mode) {
                            match effect {
                                HistoryEffect::SessionName(name) => {
                                    resource.set_observed_name(name)
                                }
                            }
                        }
                        if current
                            && !refresh_pending
                            && let Some(op) = resource.settings.operation.as_mut()
                        {
                            op.history_done = true;
                        }
                    }
                    if mode == HistoryApplyMode::Full
                        && let Some(opening) = self.state.sessions.opening.sessions.get_mut(id)
                    {
                        opening.needs_full_reconciliation = false;
                        if matches!(
                            opening.reading,
                            Some(crate::backend::lifecycle::ColdReadingState::DurableWindow(
                                _
                            ))
                        ) {
                            opening.reading = None;
                        }
                    }
                    self.finish_settings_read(id);
                    self.handoff_prompt_bootstrap_source(id, bootstrap_source, true);
                    self.schedule_durable_history_save(id);
                    self.trim_session_hot_window(id);
                }
            } else {
                self.fail_history_projection(id, current, "Agent omitted history data");
            }
            if self.state.history.history_refresh.remove(id) {
                self.refresh_settings_history(id);
            }
            return true;
        }
        if !current {
            rejected("stale_settings_context", kind);
            return false;
        }
        if !matches!(
            kind,
            "set_model"
                | "set_thinking_level"
                | "set_option"
                | "get_state"
                | "get_available_models"
                | "get_available_thinking_levels"
        ) {
            return diagnostic_changed;
        }
        if !response.success {
            let detail = response
                .error
                .unwrap_or_else(|| "Agent rejected the request".into());
            if matches!(response.payload, ResponsePayload::UnknownOutcome) {
                if let Some(resource) = self.state.sessions.get_mut(id) {
                    resource
                        .settings
                        .fail(SettingsFailureKind::UnknownOutcome, detail);
                }
            } else {
                self.fail_settings_projection(id, detail);
            }
            return true;
        }
        match kind {
            "set_model" | "set_thinking_level" | "set_option" => {
                let settings = &mut self.state.sessions.get_mut(id).expect("retained").settings;
                if let Some(op) = settings.operation.as_mut() {
                    op.stage = SettingsStage::Synchronizing;
                    op.deadline = Instant::now() + Duration::from_secs(30);
                }
                if kind == "set_model" {
                    match response.payload {
                        ResponsePayload::Model(Ok(_)) => {}
                        ResponsePayload::Model(Err(error)) => {
                            self.fail_settings_projection(id, error);
                            return true;
                        }
                        _ => {
                            self.fail_settings_projection(id, "missing normalized selected model");
                            return true;
                        }
                    }
                }
                let _ = self.send_settings_read(id, SessionIntent::ReadSelection);
            }
            "get_state" => {
                // Missing profile retains the direct-host compatibility contract;
                // registered agents declare optional reasoning support explicitly.
                let thinking_supported = self
                    .state
                    .services
                    .runtime
                    .session_profile(id)
                    .as_ref()
                    .is_none_or(|profile| {
                        profile.capabilities().supports(Capability::ThinkingLevels)
                    });
                let model_required = self
                    .state
                    .services
                    .runtime
                    .session_profile(id)
                    .as_ref()
                    .is_none_or(|profile| {
                        let capabilities = profile.capabilities();
                        capabilities.supports(Capability::ModelSwitch)
                            || capabilities.supports(Capability::ThinkingLevels)
                    });
                let selection = match response.payload {
                    ResponsePayload::Selection(result) => result,
                    _ => Err("missing normalized selection".into()),
                };
                let selection = match selection {
                    Ok(selection)
                        if (!selection
                            .settings
                            .as_ref()
                            .map_or(model_required, |facts| facts.model_available)
                            || selection.model.is_some())
                            && (!selection
                                .settings
                                .as_ref()
                                .map_or(thinking_supported, |facts| facts.thinking_available)
                                || selection.thinking_level.is_some()) =>
                    {
                        selection
                    }
                    Ok(_) => {
                        self.fail_settings_projection(
                            id,
                            "Agent did not return the effective selection",
                        );
                        return true;
                    }
                    Err(error) => {
                        self.fail_settings_projection(id, error);
                        return true;
                    }
                };
                if !self
                    .state
                    .sessions
                    .sessions
                    .get(id)
                    .expect("retained")
                    .settings
                    .accepts_selection(&selection, false)
                {
                    // A newer notification overtook this read. Keep the newest
                    // observation and ask again under the original deadline.
                    let _ = self.send_settings_read(id, SessionIntent::ReadSelection);
                    return history_source_rotated;
                }
                let levels_included = selection.settings.is_some();
                let resource = self.state.sessions.get_mut(id).expect("retained");
                // A runtime started for metadata (e.g. rename) has no AgentEnd
                // to retire Starting. Only a correlated, current idle snapshot
                // may settle it; never overwrite a turn that has since begun.
                if resource.runtime_state() == &RuntimeState::Starting
                    && selection.is_streaming == Some(false)
                    && selection.is_compacting == Some(false)
                    && resource.conversation().phase.is_finished()
                {
                    resource.set_runtime_state(RuntimeState::Idle);
                }
                let settings = &mut resource.settings;
                settings.observe_selection(selection);
                if !levels_included {
                    settings.levels.clear();
                    settings.levels_model = None;
                }
                if let Some(op) = settings.operation.as_mut() {
                    op.state_done = true;
                    op.levels_done = levels_included || !thinking_supported;
                }
                let history_required = settings
                    .operation
                    .as_ref()
                    .is_some_and(|op| !op.history_done);
                let levels_requested = levels_included
                    || !thinking_supported
                    || self
                        .send_settings_read(id, SessionIntent::ReadThinkingLevels)
                        .is_ok();
                if history_required && levels_requested {
                    self.refresh_settings_history(id);
                }
                self.finish_settings_read(id);
            }
            "get_available_thinking_levels" => match match response.payload {
                ResponsePayload::ThinkingLevels(result) => result,
                _ => Err("missing normalized thinking levels".into()),
            } {
                Ok(levels) => {
                    let settings = &mut self.state.sessions.get_mut(id).expect("retained").settings;
                    settings.levels = levels;
                    settings.levels_model = settings
                        .confirmed
                        .as_ref()
                        .and_then(|s| s.model.as_ref())
                        .map(|m| m.identity());
                    if let Some(op) = settings.operation.as_mut() {
                        op.levels_done = true;
                    }
                    self.finish_settings_read(id);
                }
                Err(error) => self.fail_settings_projection(id, error),
            },
            "get_available_models" => match match response.payload {
                ResponsePayload::Models(result) => result,
                _ => Err("missing normalized models".into()),
            } {
                Ok(models) => {
                    let settings = &mut self.state.sessions.get_mut(id).expect("retained").settings;
                    settings.models = models;
                    settings.catalog_loaded = true;
                    settings.catalog_loading = false;
                }
                Err(error) => self.fail_settings_projection(id, error),
            },
            _ => unreachable!(),
        }
        true
    }

    /// Keep daemon-side `ConversationState` bounded for sessions backed by disk
    /// or durable history pages. Uses hysteresis so normal streaming turns do
    /// not drain on every single event.
    pub(in crate::backend) fn trim_session_hot_window(&mut self, id: &SessionId) {
        const HOT_TIMELINE_ITEMS: usize = 512;
        const HOT_TIMELINE_HYSTERESIS: usize = 64;
        const HOT_HIDDEN_HISTORY_ENTRIES: usize = 256;

        let needs_trim = self.state.sessions.get(id).is_some_and(|resource| {
            let conv = resource.conversation();
            conv.timeline.len() > HOT_TIMELINE_ITEMS + HOT_TIMELINE_HYSTERESIS
                || conv.hidden_history_entries.len()
                    > HOT_HIDDEN_HISTORY_ENTRIES + HOT_TIMELINE_HYSTERESIS
        });
        if !needs_trim {
            return;
        }
        let requires_runtime = self
            .state
            .services
            .runtime
            .session_catalog(id)
            .is_ok_and(|catalog| catalog.requires_runtime_history(id));
        let has_native_locator = self.session_native_locator(id).is_some();
        let can_page_from_disk = if requires_runtime {
            self.state.history.durable_fingerprints.contains_key(id)
        } else {
            has_native_locator
        };
        if !can_page_from_disk {
            return;
        }
        let strip_old_entry_raw = !requires_runtime && has_native_locator;
        if let Some(resource) = self.state.sessions.get_mut(id) {
            let _ = resource.trim_hot_window(
                HOT_TIMELINE_ITEMS,
                HOT_HIDDEN_HISTORY_ENTRIES,
                strip_old_entry_raw,
            );
        }
    }
}

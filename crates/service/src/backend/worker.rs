#[cfg(test)]
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, QueryResult,
    events::BackendEvent,
    files::SaveTarget,
    identity::{RequestId, SessionKey, WorkspaceKey},
    requests::RequestReceiver,
};

use super::{OwnedQuery, provisioning, session, terminal};
use crate::REQUEST_CAPACITY;
use crate::backend::handle::Inner;
use crate::backend::queue::completion::CommandCompletion;
use crate::backend::state::BackendState;
use crate::domain::SessionId;
use crate::workspaces::WorkspaceRegistryAdapter;

/// Owns the worker thread and the exclusive mutable state.
pub struct LocalBackendWorker<A: RuntimeAdapter + 'static> {
    pub(super) terminal_rx: terminal::Inbox,
    pub(super) reserved_rx: provisioning::Inbox,
    pub(super) inner: Arc<Inner>,
    pub(super) sequence: octarium_api::requests::RequestSequence,
    pub(super) state: BackendState<A>,
    pub(super) command_rx: RequestReceiver<Command, CommandResult>,
    pub(super) query_rx: RequestReceiver<OwnedQuery, QueryResult>,
    pub(super) retain_until_close: bool,
    #[cfg(test)]
    pub(super) settled_clock: Option<std::time::Instant>,
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    /// Install the coalescing wake that ends the owner thread's idle wait.
    ///
    /// Admission and runtime events then drain immediately instead of waiting
    /// for a poll interval; the owner still waits on [`Self::next_wake`] so
    /// short internal deadlines keep their cadence.
    pub fn set_worker_wake(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) {
        self.sequence.set_wake(Some(std::sync::Arc::clone(&wake)));
        self.state.services.runtime.set_worker_wake(wake);
    }

    /// The earliest internal deadline that must interrupt an idle wait.
    /// `None` means only admission, runtime events or the caller's stop can
    /// advance the worker.
    pub fn next_wake(&self) -> Option<std::time::Instant> {
        let probe = self.state.lifecycle.preparations.next_probe();
        let refresh = self
            .state
            .services
            .reading
            .last_refresh
            .map(|last| last + session::reading::READ_REFRESH_INTERVAL);
        let recovery = self.state.services.runtime.next_recovery_deadline();
        let coalesce = self.state.history.live_coalescer.next_flush_deadline();
        [probe, refresh, recovery, coalesce]
            .into_iter()
            .flatten()
            .min()
    }

    pub(super) fn log_command_result(
        &self,
        request: &RequestId,
        result: &Result<CommandResult, BackendError>,
        kind: &'static str,
        prompt: bool,
        won: bool,
    ) {
        use crate::instrumentation as log;
        let completion = self
            .inner
            .command_completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(request)
            .cloned();
        if !won && completion.is_none() {
            return;
        }
        // A lost completion cannot re-label cancellation using a proposed late error.
        let original = if !won {
            completion
                .as_ref()
                .and_then(|completion| match completion.handle().try_poll() {
                    Ok(octarium_api::RequestPoll::Ready(result)) => Some(result),
                    _ => None,
                })
        } else {
            None
        };
        if !won && original.is_none() {
            return;
        }
        let result = original.as_ref().unwrap_or(result);
        if let Some(completion) = &completion
            && !completion.observe_once()
        {
            return;
        }
        let duration = completion
            .as_ref()
            .and_then(CommandCompletion::take_duration);
        if completion.as_ref().is_some_and(CommandCompletion::is_quiet) {
            return;
        }
        let Some(logger) = self.state.services.runtime.logger() else {
            return;
        };
        let failure = log::command_failure(result);
        let reason = failure.map(log::reason).unwrap_or("none");
        let spec = if !won {
            &log::DISPOSITION
        } else if prompt && (result.is_err() || matches!(result, Ok(CommandResult::Delivered(_)))) {
            match reason {
                "none" => &log::PROMPT_DELIVERED,
                "cancelled" => &log::PROMPT_CANCELLED,
                "superseded" => &log::PROMPT_SUPERSEDED,
                _ => &log::PROMPT_FAILED,
            }
        } else if matches!(reason, "cancelled" | "superseded") {
            &log::DISPOSITION
        } else if failure.is_none()
            && completion
                .as_ref()
                .is_some_and(|c| c.is_restore() && c.operation() == "open_session")
        {
            &log::RESTORE_OPENED
        } else if failure.is_none() {
            &log::OP_COMPLETED
        } else {
            &log::OP_FAILED
        };
        let context = match result {
            Ok(CommandResult::Delivered(receipt)) => log::delivered_context(logger, receipt),
            Ok(CommandResult::RuntimeAttached { lease }) => {
                log::attached_context(logger, request, lease)
            }
            _ => log::request_context(logger, request),
        };
        let operation = self
            .inner
            .command_completions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(request)
            .map(CommandCompletion::operation)
            .unwrap_or("unknown");
        octarium_logging::LogScope::new(logger.clone(), context).run(|| {
            octarium_logging::event!(spec, |f: &mut octarium_logging::EventFields| {
                if let Some(duration) = duration {
                    f.unsigned(
                        "duration_ms",
                        duration.as_millis().min(u64::MAX as u128) as u64,
                    );
                }
                f.label("reason", reason);
                f.label("kind", kind);
                f.label("operation", operation);
                f.label("result", log::result_kind(result));
                f.label(
                    "phase",
                    if completion
                        .as_ref()
                        .is_some_and(|completion| !completion.execution_started())
                    {
                        "admission"
                    } else if prompt {
                        "transport_admission"
                    } else {
                        match kind {
                            "queue" => "queue",
                            "release" => "release",
                            "compaction" => "compaction",
                            "runtime_attachment" => "attachment",
                            _ => "execute",
                        }
                    },
                );
                f.label(
                    "effect",
                    if completion
                        .as_ref()
                        .is_some_and(CommandCompletion::effect_is_none)
                    {
                        "none"
                    } else if failure.is_none() {
                        "confirmed"
                    } else {
                        "uncertain"
                    },
                );
            });
            if failure.is_some_and(|err| err.code == ErrorCode::UnknownOutcome) {
                octarium_logging::event!(
                    &log::RUNTIME_OPERATION_UNKNOWN_OUTCOME,
                    |f: &mut octarium_logging::EventFields| {
                        f.label("operation", operation);
                        f.label("reason", "unknown_outcome");
                        f.label("result", "unknown_outcome");
                    }
                );
            }
        });
    }
    /// Application-owned scopes retain healthy processes through quiet turns.
    /// Explicit release and physical retirement keep their existing authority.
    pub fn retain_until_explicit_close(&mut self) {
        self.retain_until_close = true;
    }

    /// Advancess the service by one bounded step: apply completed start/stop
    /// lifecycle outcomes, claim one runtime poll batch, route its events
    /// through the owning retained resources, and republish changed session
    /// projections. Returns how many requests were executed, mirroring
    /// [`Self::run_once`], so a caller can loop until both are zero.
    ///
    /// This is the production worker step; the process driver (start/poll/stop
    /// scheduling) lives in the runtime service, and this method only applies
    /// its completed outcomes. It never blocks on the runtime mutex.
    pub fn pump(&mut self) -> usize {
        self.drain_terminal_agents();
        let budget = std::time::Duration::from_millis(4);
        self.advance_queue_controls(std::time::Instant::now());
        self.state.services.runtime.pause_prompt_delivery(true);
        self.check_prompt_ownership();
        let now = std::time::Instant::now();
        self.state.services.runtime.tick_startups(now);
        self.tick_session_recoveries(now);
        let drain = self.state.services.runtime.drain(budget);
        self.collect_prompt_delivery();
        let mut changed = self.sync_session_runtimes();
        if drain.received_events {
            // One poll batch at a time replaces the whole map, so quota moves
            // and repeated pumps cannot refresh a captured receipt.
            let scopes = self
                .state
                .sessions
                .sessions
                .iter()
                .filter_map(|(id, resource)| {
                    crate::backend::preview::PreviewReceiptScope::capture(resource)
                        .map(|scope| (id.clone(), scope))
                })
                .collect();
            self.state.history.preview_receipt_scopes = scopes;
        }
        // Reuse the existing worker tick, not a separate catalog poller. All
        // resident scopes share this in-memory durable registry authority.
        if self.state.services.runtime.agent_directory().is_some()
            && let Ok(crate::workspaces::RegistryAccess::Ready((revision, snapshot))) =
                self.state.services.registry.try_snapshot_with_revision()
            && self.state.services.published_registry_revision != Some(revision)
            && self.publish_registry_snapshot(snapshot).is_ok()
        {
            let mut published = true;
            for id in self.state.sessions.ids().cloned().collect::<Vec<_>>() {
                published &= self.publish_session(&id).is_ok();
            }
            if published {
                self.state.services.published_registry_revision = Some(revision);
            }
        }
        self.collect_reserved_acceptance();
        self.refresh_session_read_registry(std::time::Instant::now());
        let mut history_probes = 8;
        let mut history_scan = 64;
        let mut ended_history_checks: Vec<(SessionId, u64)> = Vec::new();
        let mut durable_save_sessions: Vec<SessionId> = Vec::new();
        let mut delta_only_changed: Vec<SessionId> = Vec::new();
        while let Some(event) =
            self.take_admitted_runtime_event(&mut history_probes, &mut history_scan)
        {
            if let crate::runtime::RuntimeEventKind::PromptDispatched { receipt } = &event.kind {
                // A commit predating close/quarantine must retire unsent-payload
                // custody even when its presentation event is no longer admitted.
                // This helper independently fences exact service-owned generation.
                let id = &event.session_id;
                if self.state.services.runtime.consume_dispatched_prompt(
                    id,
                    event.generation,
                    receipt,
                ) && !changed.contains(id)
                {
                    changed.push(id.clone());
                }
                continue;
            }
            if let crate::runtime::RuntimeEventKind::Response(response) = &event.kind
                && self.project_detached_queue_response(
                    &event.session_id,
                    event.generation,
                    response,
                )
            {
                continue;
            }
            match self.state.services.runtime.route_event(event) {
                crate::sessions::service::RoutedExecutionEvent::Delivered(event) => {
                    let event = *event;
                    let id = event.session_id.clone();
                    let generation = event.generation;
                    if !self.admit_child_reply(&event) {
                        event.observation.trace(
                            self.state.services.runtime.logger(),
                            &id.0,
                            generation,
                            "worker",
                            "rejected",
                            ("unknown", "unknown"),
                        );
                        continue;
                    }
                    if !self.state.sessions.contains(&id) {
                        event.observation.trace(
                            self.state.services.runtime.logger(),
                            &id.0,
                            generation,
                            "worker",
                            "rejected",
                            ("unknown", "unknown"),
                        );
                    }
                    let bootstrap_source = matches!(
                        &event.kind,
                        crate::runtime::RuntimeEventKind::HistoryBootstrapEntryUpdated(_)
                    )
                    .then(|| self.prompt_bootstrap_source(&id, generation))
                    .flatten();
                    if let Some(resource) = self.state.sessions.get_mut(&id) {
                        if matches!(
                            resource.runtime_state(),
                            crate::domain::RuntimeState::Crashed { .. }
                        ) {
                            event.observation.trace(
                                self.state.services.runtime.logger(),
                                &id.0,
                                generation,
                                "worker",
                                "rejected",
                                ("unknown", "unknown"),
                            );
                            continue;
                        }
                        let extension_arrived = matches!(&event.kind,
                            crate::runtime::RuntimeEventKind::Session(pi_event)
                                if matches!(pi_event, octarium_domain::session::event::SessionEvent::ExtensionRequest(_)));
                        let selection_feedback = matches!(&event.kind,
                            crate::runtime::RuntimeEventKind::Session(pi_event)
                                if matches!(pi_event, octarium_domain::session::event::SessionEvent::ThinkingLevelChanged { .. }))
                            && resource.settings.operation.as_ref().is_some_and(|op| {
                                op.stage == crate::sessions::SettingsStage::Synchronizing
                                    && op.state_done
                            });
                        let settled = matches!(&event.kind,
                            crate::runtime::RuntimeEventKind::Session(pi_event)
                                if (matches!(pi_event, octarium_domain::session::event::SessionEvent::AgentSettled
                                    | octarium_domain::session::event::SessionEvent::ToolProcessExitPending { pending: false, .. })
                                    || matches!(pi_event, octarium_domain::session::event::SessionEvent::SessionLiveness(value) if !value.active && value.subagents_registered)));
                        let ended = matches!(&event.kind,
                            crate::runtime::RuntimeEventKind::Session(pi_event)
                                if matches!(pi_event, octarium_domain::session::event::SessionEvent::MessageEnd { .. }));
                        let is_pure_delta = matches!(
                            &event.kind,
                            crate::runtime::RuntimeEventKind::Session(
                                octarium_domain::session::event::SessionEvent::MessageUpdate { .. }
                                    | octarium_domain::session::event::SessionEvent::ToolUpdate { .. }
                                    | octarium_domain::session::event::SessionEvent::ToolOutputUpdated {
                                        final_output: false,
                                        ..
                                    }
                            )
                        );
                        let history_updated = matches!(
                            &event.kind,
                            crate::runtime::RuntimeEventKind::HistoryEntryUpdated(_)
                                | crate::runtime::RuntimeEventKind::HistoryBootstrapEntryUpdated(_)
                        );
                        let editor_text = match &event.kind {
                            crate::runtime::RuntimeEventKind::Session(
                                octarium_domain::session::event::SessionEvent::ExtensionEditorText {
                                    text,
                                    ..
                                },
                            ) => Some(text.clone()),
                            _ => None,
                        };
                        let consumed_request = match &event.kind {
                            crate::runtime::RuntimeEventKind::Session(
                                octarium_domain::session::event::SessionEvent::MessageStart {
                                    message,
                                },
                            ) => self
                                .state
                                .services
                                .runtime
                                .matching_prompt_images(&id, message),
                            _ => None,
                        };
                        let manual_event = match &event.kind {
                            crate::runtime::RuntimeEventKind::Session(pi_event) => {
                                Some(pi_event.clone())
                            }
                            _ => None,
                        };
                        let observation = event.observation.clone();
                        let routed = Some(resource.route_runtime_event(event));
                        if let Some(routed) = routed {
                            if matches!(routed, crate::sessions::resource::RoutedEvent::Applied) {
                                self.handoff_prompt_bootstrap_source(&id, bootstrap_source, false);
                                if let Some(event) = manual_event {
                                    self.observe_manual_compact(&id, generation, &event);
                                    self.observe_refresh_snapshot(&id, generation, &event);
                                }
                                if let Some(request) = consumed_request {
                                    self.state
                                        .services
                                        .runtime
                                        .consume_prompt_images(&id, &request);
                                }
                                self.note_applied_settlement(
                                    &id,
                                    generation,
                                    settled,
                                    self.settled_now(),
                                );
                                if ended
                                    && !ended_history_checks.contains(&(id.clone(), generation))
                                {
                                    ended_history_checks.push((id.clone(), generation));
                                }
                                if (settled || history_updated)
                                    && !durable_save_sessions.contains(&id)
                                {
                                    durable_save_sessions.push(id.clone());
                                }
                            }
                            if extension_arrived
                                && matches!(routed, crate::sessions::resource::RoutedEvent::Applied)
                            {
                                self.state
                                    .interaction
                                    .extensions
                                    .arrived(id.clone(), generation);
                            }
                            let editor_updated = editor_text.map(|text| {
                                matches!(routed, crate::sessions::resource::RoutedEvent::Applied)
                                    && self.record_editor_text(&id, generation, text)
                            });
                            let updated = match routed {
                                crate::sessions::resource::RoutedEvent::RpcResponse(response) => {
                                    self.project_observed_session_response(
                                        &id,
                                        generation,
                                        *response,
                                        Some(&observation),
                                    )
                                }
                                crate::sessions::resource::RoutedEvent::SelectionChanged(
                                    selection,
                                ) => self.project_observed_selection_changed(
                                    &id, generation, *selection,
                                ),
                                crate::sessions::resource::RoutedEvent::PromptDispatched(
                                    receipt,
                                ) => self
                                    .state
                                    .services
                                    .runtime
                                    .consume_dispatched_prompt(&id, generation, &receipt),
                                crate::sessions::resource::RoutedEvent::Rejected(_) => false,
                                _ => editor_updated.unwrap_or(true),
                            };
                            if selection_feedback && updated {
                                let key = SessionKey {
                                    workspace: self.state.services.workspace.clone(),
                                    session: id.clone(),
                                };
                                let _ = self.refresh_attached_settings(&key);
                            }
                            if updated {
                                if is_pure_delta {
                                    if !changed.contains(&id) && !delta_only_changed.contains(&id) {
                                        delta_only_changed.push(id);
                                    }
                                } else if !changed.contains(&id) {
                                    changed.push(id);
                                }
                            }
                        }
                    }
                }
                crate::sessions::service::RoutedExecutionEvent::Released {
                    observation,
                    code,
                    session_id,
                    generation,
                } => {
                    // Metadata cleanup must not depend on the resource still
                    // existing; a released generation leaves no accepted scope.
                    self.state
                        .history
                        .accepted_history_reads
                        .remove(&session_id);
                    if let Some(resource) = self.state.sessions.get_mut(&session_id) {
                        let _ = code; // Exit status is transport evidence, not a new crash-classification policy.
                        resource.note_observed_exit(None, &observation);
                        for payload in self
                            .state
                            .services
                            .runtime
                            .take_retained_prompt_images(&session_id)
                        {
                            resource.drafts_mut().restore_payload(
                                payload.slot,
                                payload.text,
                                payload.images,
                            );
                        }
                        self.state.history.history_refresh.remove(&session_id);
                        self.state.history.history_recovery.remove(&session_id);
                        self.state
                            .history
                            .deferred_history_reads
                            .remove(&session_id);
                        let _ = generation;
                        if !changed.contains(&session_id) {
                            changed.push(session_id);
                        }
                    }
                }
                crate::sessions::service::RoutedExecutionEvent::Rejected => {}
            }
        }
        if self.state.services.runtime.queued_events() == 0 {
            // No retained batch can resume, so its receipt ends here.
            self.state.history.preview_receipt_scopes.clear();
        }
        for (id, generation) in ended_history_checks {
            self.observe_ended_history(&id, generation);
        }
        for id in durable_save_sessions {
            self.schedule_durable_history_save(&id);
        }
        self.finish_queue_response_drains();
        if self.state.queue.queue_reconciliation.reclaim_withdrawn() {
            let _ = self.publish_queue_recoveries();
        }
        if self.state.queue.queue_recovery_publication_error.is_some()
            && let Err(error) = self.publish_queue_recoveries()
        {
            self.state.queue.queue_recovery_publication_error = Some(error);
        }
        for id in self.sync_session_runtimes() {
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
        self.tick_settings(std::time::Instant::now(), &mut changed);
        self.advance_settings_reads(std::time::Instant::now(), &mut changed);
        self.advance_history_reads(std::time::Instant::now(), &mut changed);
        self.invalidate_opening_transitions(&mut changed);
        self.receive_opening(&mut changed);
        self.advance_runtime_intents();
        self.check_prompt_ownership();
        for (id, resource) in &self.state.sessions.sessions {
            let input = resource
                .settings
                .runtime_confirmed
                .then_some(resource.settings.confirmed.as_ref())
                .flatten()
                .and_then(|selection| selection.settings.as_ref())
                .and_then(|facts| facts.input);
            let ready = resource.settings.synchronized
                && resource.settings.operation.is_none()
                && resource.settings.failure.is_none();
            let lifecycle_ready = !self.prompt_prepared(&SessionKey {
                workspace: self.state.services.workspace.clone(),
                session: id.clone(),
            });
            self.state.services.runtime.sync_reserved_prompt_settings(
                id,
                resource.runtime_generation(),
                &resource.settings,
                lifecycle_ready,
            );
            self.state.services.runtime.set_prompt_input_policy(
                id,
                resource.runtime_generation(),
                input,
                ready,
            );
            let revision = resource
                .settings
                .confirmed
                .as_ref()
                .filter(|_| resource.settings.runtime_confirmed)
                .and_then(|selection| selection.settings.as_ref())
                .map(|facts| facts.revision);
            self.state.services.runtime.set_queue_dispatch_authority(
                id,
                resource.runtime_generation(),
                revision,
                ready
                    && matches!(
                        resource.close_phase(),
                        octarium_domain::session::presentation::ClosePhase::Open
                    )
                    && !resource.workspace_switch_prepared(),
            );
        }
        self.state.services.runtime.pause_prompt_delivery(false);
        self.advance_prompts(std::time::Instant::now());
        self.drain_reserved_intake();
        // Capture a Prompt-owned attempt before synchronization advances its opening fence.
        self.advance_runtime_intents();
        self.collect_prompt_delivery();
        for id in self.sync_session_runtimes() {
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
        self.reconcile_extensions();
        self.refresh_cold_sources(std::time::Instant::now());
        self.prune_history_pages(false);
        self.expire_inspections(std::time::Instant::now());
        self.tick_child_history(&mut changed);
        self.expire_command_discoveries();
        self.expire_native_commands();
        self.advance_renames(std::time::Instant::now());
        self.expire_permission_decisions();
        for id in self.reconcile_editor_text() {
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
        let publish_now = std::time::Instant::now();
        for id in self.state.history.live_coalescer.take_due(publish_now) {
            if !changed.contains(&id) {
                changed.push(id);
            }
        }
        for id in delta_only_changed {
            if !changed.contains(&id)
                && self
                    .state
                    .history
                    .live_coalescer
                    .record_delta(&id, publish_now)
            {
                changed.push(id);
            }
        }
        for id in changed {
            self.state
                .history
                .live_coalescer
                .mark_published(&id, publish_now);
            let _ = self.publish_session(&id);
        }
        self.advance_releases(std::time::Instant::now());
        self.advance_queue_controls(std::time::Instant::now());
        let processed = self.run_once();
        if !self.retain_until_close {
            self.tick_settled_idle(self.settled_now());
        }
        processed
    }

    fn tick_session_recoveries(&mut self, now: std::time::Instant) {
        let candidates: Vec<SessionId> = self
            .state
            .sessions
            .sessions
            .iter()
            .filter_map(|(id, resource)| {
                (!resource.has_runtime() && self.state.services.runtime.recovery_due(id, now))
                    .then_some(id.clone())
            })
            .collect();
        let mut selections = std::collections::HashMap::new();
        for id in candidates {
            let key = SessionKey {
                workspace: self.state.services.workspace.clone(),
                session: id.clone(),
            };
            if self.prompt_prepared(&key) || !self.is_open(&id) {
                continue;
            }
            if matches!(self.prepare_cold_runtime(&key), Ok(false) | Err(_)) {
                continue;
            }
            selections.insert(id.clone(), self.startup_selection(&id));
        }
        self.state
            .services
            .runtime
            .tick_recoveries(now, |id| selections.get(id).cloned());
    }

    /// Takes the FIFO front only after the resource-local borrowed admission
    /// check accepts it. A refusal leaves the exact original front and every
    /// suffix event in the service queue.
    fn take_admitted_runtime_event(
        &mut self,
        history_probes: &mut usize,
        history_scan: &mut usize,
    ) -> Option<crate::runtime::RuntimeEvent> {
        if self.state.services.runtime.event_dequeue_blocked() {
            // The head is retained while the dispatch result is registered.
            // Preserve any preview pressure already associated with it.
            return None;
        }
        let Some(current) = self.state.services.runtime.queued_event_is_current() else {
            self.state.history.preview_pressure.take();
            return None;
        };
        if !current {
            // Stale ownership, a closed resource or a generation mismatch must
            // reach ordinary rejection/disposal rather than stay pressure-latched.
            let taken = self
                .state
                .services
                .runtime
                .try_take_event(|_| Ok::<(), ()>(()))
                .ok()
                .flatten();
            if let Some(event) = &taken {
                self.log_preview_resumed(event);
            } else {
                self.state.history.preview_pressure.take();
            }
            return taken;
        }

        let result = {
            let pressure = &mut self.state.history.preview_pressure;
            let receipt_scopes = &self.state.history.preview_receipt_scopes;
            let sessions = &self.state.sessions;
            self.state.services.runtime.try_take_event(|event| {
                let Some(resource) = sessions.get(&event.session_id) else {
                    pressure.take();
                    return Ok(());
                };
                if !resource.requires_preview_admission(event) {
                    pressure.take();
                    return Ok(());
                }
                if !receipt_scopes
                    .get(&event.session_id)
                    .is_some_and(|scope| scope.matches(resource))
                {
                    // This receipt no longer names the resource's current
                    // source (or the batch that carried this head is gone). The
                    // exact envelope and every suffix stay in FIFO order.
                    match pressure
                        .as_mut()
                        .filter(|blocked| blocked.matches_head(event))
                    {
                        Some(blocked) => blocked.source_changed(),
                        None => {
                            *pressure = Some(crate::backend::preview::PreviewPressure::capture(
                                event, resource, None,
                            ));
                        }
                    }
                    return Err(());
                }
                if let Some(blocked) = pressure.as_mut()
                    && blocked.matches_head(event)
                {
                    if !blocked.source_matches(resource) {
                        blocked.source_changed();
                        return Err(());
                    }
                    if blocked.is_source_changed() {
                        return Err(());
                    }
                    if blocked.facts_match(resource) {
                        return Err(());
                    }
                    match resource.check_runtime_event_admission(event) {
                        Ok(()) => return Ok(()),
                        Err(required) => {
                            blocked.record_recheck(resource, required);
                            return Err(());
                        }
                    }
                }
                match resource.check_runtime_event_admission(event) {
                    Ok(()) => Ok(()),
                    Err(required) => {
                        *pressure = Some(crate::backend::preview::PreviewPressure::capture(
                            event,
                            resource,
                            Some(required),
                        ));
                        Err(())
                    }
                }
            })
        };
        match result {
            Ok(Some(event)) => {
                self.log_preview_resumed(&event);
                Some(event)
            }
            Ok(None) => {
                self.state.history.preview_pressure.take();
                None
            }
            Err(()) => {
                self.log_preview_blocked();
                let history_reads = &self.state.history.accepted_history_reads;
                let sessions = &self.state.sessions;
                let now = std::time::Instant::now();
                let reply = self
                    .state
                    .services
                    .runtime
                    .take_independent_history_response(now, history_scan, |event, request| {
                        history_reads
                            .get(&event.session_id)
                            .and_then(|pending| pending.get(request))
                            .is_some_and(|captured| {
                                captured.lease.generation == event.generation
                                    && sessions.get(&event.session_id).is_some_and(|resource| {
                                        resource.read_scope_is_current(
                                            event.generation,
                                            &captured.owner,
                                            &captured.source,
                                        )
                                    })
                            })
                    });
                reply.or_else(|| self.probe_waiting_history_response(now, history_probes))
            }
        }
    }

    fn probe_waiting_history_response(
        &mut self,
        now: std::time::Instant,
        remaining: &mut usize,
    ) -> Option<crate::runtime::RuntimeEvent> {
        if *remaining == 0 {
            return None;
        }
        let reads = &self.state.history.accepted_history_reads;
        let count: usize = reads.values().map(|receipts| receipts.len()).sum();
        if count == 0 {
            return None;
        }
        let start = self.state.history.history_probe_offset % count;
        let mut probes = reads
            .iter()
            .flat_map(|(session, receipts)| {
                receipts
                    .iter()
                    .map(move |(request, captured)| (session, request, captured))
            })
            .cycle()
            .skip(start);
        for index in 0..count.min(*remaining) {
            let (session, request, captured) = probes.next()?;
            self.state.history.history_probe_offset = (start + index + 1) % count;
            *remaining -= 1;
            let generation = captured.lease.generation;
            if self.history_read_source_is_current(session, captured)
                && let Some(reply) = self
                    .state
                    .services
                    .runtime
                    .probe_independent_history_response(session, generation, request, now)
            {
                return Some(reply);
            }
        }
        None
    }

    fn log_preview_blocked(&mut self) {
        let queued_events = self.state.services.runtime.queued_events();
        let logger = self.state.services.runtime.logger();
        if let Some(pressure) = self.state.history.preview_pressure.as_mut()
            && pressure.should_announce()
        {
            pressure.log_blocked(logger, queued_events);
        }
    }

    fn log_preview_resumed(&mut self, event: &crate::runtime::RuntimeEvent) {
        let Some(pressure) = self.state.history.preview_pressure.take() else {
            return;
        };
        if pressure.matches_head(event) {
            let queued_events = self.state.services.runtime.queued_events();
            pressure.log_resumed(self.state.services.runtime.logger(), queued_events);
        }
    }

    /// Mirrors each retained resource's runtime slot onto the generation the
    /// runtime service currently owns, so the projected snapshot reports the
    /// exact generation the execution owner attached or released. The resource
    /// remains the projection owner; the service remains the authority.
    pub(super) fn sync_session_runtimes(&mut self) -> Vec<SessionId> {
        let mut changed = Vec::new();
        let mut attached = Vec::new();
        let mut exited = Vec::new();
        let mut native_adopted = false;
        let ids: Vec<SessionId> = self.state.sessions.ids().cloned().collect();
        for id in ids {
            let service_generation = self.state.services.runtime.generation(&id);
            let native_session_id = self.state.services.runtime.native_session_id(&id).cloned();
            let Some(resource) = self.state.sessions.get_mut(&id) else {
                continue;
            };
            let native_changed = native_session_id
                .as_ref()
                .is_some_and(|native| resource.native_session_id() != Some(native));
            if let Some(native) = native_session_id {
                resource.adopt_native_session_id(native);
            }
            native_adopted |= native_changed;
            match (resource.runtime_generation(), service_generation) {
                (Some(current), Some(live)) if current == live => {
                    if native_changed {
                        changed.push(id.clone());
                    }
                }
                (_, Some(live)) => {
                    // History admission/recovery belongs to one runtime lease.
                    // Clear the former generation before bootstrap can coalesce.
                    self.state.history.deferred_history_reads.remove(&id);
                    self.state.history.history_refresh.remove(&id);
                    self.state.history.history_recovery.remove(&id);
                    self.state.history.accepted_history_reads.remove(&id);
                    if resource.runtime_generation().is_some() {
                        resource.note_exit(None);
                    }
                    if resource.attach_runtime(live).is_ok() {
                        attached.push(id.clone());
                    }
                    changed.push(id.clone());
                }
                (Some(current), None) => {
                    resource.settings.invalidate_runtime();
                    if !resource.note_stopped(current) {
                        resource.note_exit(None);
                    }
                    self.state.history.history_refresh.remove(&id);
                    self.state.history.history_recovery.remove(&id);
                    self.state.history.deferred_history_reads.remove(&id);
                    self.state.history.accepted_history_reads.remove(&id);
                    exited.push(id.clone());
                    changed.push(id.clone());
                }
                (None, None) => {}
            }
        }
        for session in exited {
            let key = SessionKey {
                workspace: self.state.services.workspace.clone(),
                session,
            };
            if self.prompt_prepared(&key) {
                self.state.services.runtime.cancel_recovery(&key.session);
            }
        }
        for session in attached {
            let key = SessionKey {
                workspace: self.state.services.workspace.clone(),
                session,
            };
            // Attachment invalidates offline/previous-generation capabilities.
            // Begin and stamp the current context before issuing any read; the
            // existing projection owns state -> levels -> coalesced history.
            let _ = self.bootstrap_attached_settings(&key);
        }
        if native_adopted {
            self.invalidate_read_registry_cache();
        }
        changed
    }
    /// Drain and execute every currently-admitted request. Returns how many
    /// requests were executed.
    pub fn run_once(&mut self) -> usize {
        let mut processed = self.abandon_session_closes();
        processed += self.advance_preparation_admission(std::time::Instant::now());
        for _ in 0..REQUEST_CAPACITY {
            let Ok(admitted) = self.command_rx.try_recv() else {
                break;
            };
            self.execute_command(admitted);
            processed += 1;
        }
        for _ in 0..REQUEST_CAPACITY {
            let Ok(admitted) = self.query_rx.try_recv() else {
                break;
            };
            self.execute_query(admitted);
            processed += 1;
        }
        processed += self.abandon_session_closes();
        self.evict_preparation_outcomes();
        // A caller with the original handle keeps its result. Cancellation
        // needs only the terminal identity, not an extra owner of the payload.
        if let Ok(mut queries) = self.inner.query_completions.try_lock() {
            queries.reclaim();
        }
        processed
    }

    /// Runs one durable registry mutation on the worker and republishes the
    /// registry snapshot to observers under the hub's revision barrier. The
    /// adapter persists each mutation before returning, so a reported identity
    /// is already durable when the event is published.
    pub(super) fn registry_command(
        &mut self,
        change: impl FnOnce(&WorkspaceRegistryAdapter) -> Result<CommandResult, BackendError>,
    ) -> Result<CommandResult, BackendError> {
        let result = change(&self.state.services.registry)?;
        // The adapter already committed. Observer publication cannot replace
        // that exact receipt with a failure or invite mutation replay. Retire
        // the stale stream instead; retained request outcomes stay readable.
        if self.publish_registry().is_err() {
            let _ = self.inner.hub.close();
        }
        Ok(result)
    }

    /// Publishes the current durable registry projection to every observer.
    pub(super) fn publish_registry(&mut self) -> Result<(), BackendError> {
        self.publish_registry_snapshot(self.state.services.registry.snapshot())
    }

    fn publish_registry_snapshot(
        &mut self,
        snapshot: octarium_api::snapshots::RegistrySnapshot,
    ) -> Result<(), BackendError> {
        self.inner.hub.publish(|state| {
            state.registry = snapshot.clone();
            BackendEvent::RegistryChanged(snapshot.clone())
        })?;
        Ok(())
    }

    /// Saves through the composed contained file service. A successful save
    /// advances the file generation so a later stale save is refused; the
    /// result echoes the file, its new generation and the on-disk fingerprint.
    pub(super) fn save_file(
        &mut self,
        file: octarium_api::identity::FileKey,
        generation: u64,
        text: &str,
        target: &SaveTarget,
        _line_ending: octarium_domain::files::LineEnding,
    ) -> Result<CommandResult, BackendError> {
        self.validate_workspace(&file.workspace)?;
        let fingerprint = self
            .state
            .services
            .files
            .save(&file, generation, text, target)?;
        Ok(CommandResult::FileSaved {
            file,
            generation: generation + 1,
            fingerprint,
        })
    }

    /// Rejects a resource reference that does not belong to this backend's
    /// workspace scope before any service call.
    pub(super) fn validate_workspace(&self, key: &WorkspaceKey) -> Result<(), BackendError> {
        self.inner.identity.service.validate_workspace(key)?;
        if key != &self.state.services.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "resource belongs to another workspace scope",
            ));
        }
        Ok(())
    }

    /// Whether the composed runtime service retained this identity.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_idle_stop_pending(&self, session: &SessionKey, generation: u64) -> bool {
        self.validate_session(session).is_ok()
            && self
                .state
                .services
                .runtime
                .test_idle_stop_pending(&session.session, generation)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_observe_stop(
        &self,
        lease: &octarium_api::identity::RuntimeLease,
    ) -> Option<crate::sessions::service::TestStopObservation> {
        self.validate_session(&lease.session).ok()?;
        self.state.services.runtime.test_observe_stop(lease)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_capture_next_stop(
        &mut self,
        lease: octarium_api::identity::RuntimeLease,
        sender: std::sync::mpsc::SyncSender<crate::sessions::service::WorkerJob>,
    ) {
        self.validate_session(&lease.session)
            .expect("actual retained session");
        self.state
            .services
            .runtime
            .test_capture_next_stop(lease, sender);
    }

    /// Whether the composed runtime service retained this identity.
    #[cfg(test)]
    pub(crate) fn is_session_open(&self, key: &SessionKey) -> bool {
        self.state.services.runtime.is_open(&key.session)
    }

    /// Root the composed service captured for an open identity, if any.
    #[cfg(test)]
    pub(crate) fn session_root_of(&self, key: &SessionKey) -> Option<PathBuf> {
        self.state
            .sessions
            .sessions
            .get(&key.session)
            .map(|resource| resource.summary().workspace_root.clone())
    }

    /// Generation currently attached by the composed runtime service.
    #[cfg(test)]
    pub(crate) fn attached_generation(&self, key: &SessionKey) -> Option<u64> {
        self.state.services.runtime.generation(&key.session)
    }

    /// Test inspection: whether the session's retained conversation projects a
    /// delivered turn or a deferred prompt version.
    #[cfg(test)]
    pub(crate) fn pending_preview_count(&self, id: &SessionId) -> usize {
        self.state
            .services
            .runtime
            .test_retained_events()
            .filter(|event| {
                event.session_id == *id && crate::backend::preview::is_preview_growth(event)
            })
            .count()
    }

    #[cfg(test)]
    pub(crate) fn deferred_prompt_version(&self, key: &SessionKey) -> Option<u64> {
        self.state
            .services
            .runtime
            .deferred_prompt(&key.session)
            .map(|receipt| receipt.version)
    }

    /// Test seam: replace the offline catalog reader so a failing read path can
    /// be driven deterministically.
    #[cfg(test)]
    pub(crate) fn set_offline_reader(
        &mut self,
        reader: octarium_agent_protocol::ModelCatalogReader,
    ) {
        self.state.services.offline_reader = reader;
    }
}

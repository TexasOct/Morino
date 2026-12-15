//! Original API observers for the runtime host's single unsent prompt slot.
use std::time::Instant;

use octarium_api::{
    BackendError, CommandResult, ErrorCode,
    commands::{DeliveryReceipt, PromptMode},
    identity::SessionKey,
    requests::{RequestPhase, RetainedOutcome},
};

use super::{composer_for, feedback_error};
use crate::backend::lifecycle::session_error;
use crate::backend::{LocalBackendWorker, queue::completion::CommandCompletion};
use crate::domain::SessionId;
use crate::sessions::SettingsFailureKind;
use crate::sessions::service::ExecutionFeedback;
use crate::sessions::service::PromptFailure;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_domain::session::presentation::ClosePhase;

mod naming;
pub(in crate::backend) use naming::{NativePromptNaming, PromptNamingCandidate};
mod runtime_intent;
pub(in crate::backend) use runtime_intent::PendingRuntimeIntent;

pub(in crate::backend) struct PendingPrompt {
    key: SessionKey,
    version: u64,
    naming: Option<PromptNamingCandidate>,
    opening: Option<(u64, u64)>,
    reads_required: bool,
    source: Option<u64>,
    queue_source: Option<u64>,
    mode: PromptMode,
    generation: Option<u64>,
    retirement: Option<u64>,
    draining: Option<u64>,
    bootstrap: Option<PromptBootstrap>,
    deadline: Option<Instant>,
    observers: Vec<CommandCompletion>,
}

/// Single-use authority for the history loaded by this unsent startup. It is
/// never recreated by replacing the input or by refreshing an attached session.
struct PromptBootstrap {
    attached: Option<(u64, u64)>,
    history: Option<(String, bool)>,
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn bind_prompt_bootstrap(
        &mut self,
        id: &SessionId,
        generation: u64,
        context: u64,
    ) {
        let source = self.state.sessions.get(id).map(|resource| {
            (
                resource.prompt_history_revision(),
                resource.queue_source_revision(),
            )
        });
        let Some((prompt_source, queue_source)) = source else {
            return;
        };
        let Some(slot) = self.state.sessions.prompts.get_mut(id) else {
            return;
        };
        if let Some(bootstrap) = &mut slot.bootstrap
            && bootstrap.attached.is_none()
            && slot.generation.is_none()
        {
            bootstrap.attached = Some((generation, context));
            slot.generation = Some(generation);
            slot.source = Some(prompt_source);
            slot.queue_source = Some(queue_source);
        }
    }

    pub(in crate::backend) fn note_prompt_bootstrap_history(
        &mut self,
        id: &SessionId,
        context: u64,
        request: &str,
        command: &octarium_agent_protocol::SessionIntent,
    ) {
        let octarium_agent_protocol::SessionIntent::ReadHistory { anchor } = command else {
            return;
        };
        let Some(slot) = self.state.sessions.prompts.get_mut(id) else {
            return;
        };
        if let Some(bootstrap) = &mut slot.bootstrap
            && bootstrap.attached == slot.generation.map(|generation| (generation, context))
            && bootstrap.history.is_none()
        {
            bootstrap.history = Some((
                request.into(),
                matches!(anchor, octarium_agent_protocol::HistoryAnchor::After(_)),
            ));
        }
    }

    /// Capture before the exact producer mutation, not when settings eventually
    /// become ready: an unrelated append, clear or replay must still supersede
    /// this input. Only its original startup generation/context can hand off.
    pub(in crate::backend) fn prompt_bootstrap_source(
        &self,
        id: &SessionId,
        generation: u64,
    ) -> Option<(u64, u64)> {
        let slot = self.state.sessions.prompts.get(id)?;
        let resource = self.state.sessions.get(id)?;
        let bootstrap = slot.bootstrap.as_ref()?;
        let source = (
            resource.prompt_history_revision(),
            resource.queue_source_revision(),
        );
        (bootstrap.attached == Some((generation, resource.settings.context))
            && slot.generation == Some(generation)
            && self.state.services.runtime.generation(id) == Some(generation)
            && resource.runtime_generation() == Some(generation)
            && slot.source == Some(source.0)
            && slot.queue_source == Some(source.1)
            && !self.prompt_prepared(&slot.key)
            && slot.opening.map(|guard| guard.1)
                == self.prompt_opening_guard(id).map(|guard| guard.1)
            && slot
                .deadline
                .is_none_or(|deadline| Instant::now() < deadline))
        .then_some(source)
    }

    pub(in crate::backend) fn prompt_bootstrap_history_source(
        &self,
        id: &SessionId,
        generation: u64,
        context: u64,
        request: &str,
        cursor: bool,
    ) -> Option<(u64, u64)> {
        let bootstrap = self.state.sessions.prompts.get(id)?.bootstrap.as_ref()?;
        if bootstrap.attached != Some((generation, context))
            || bootstrap
                .history
                .as_ref()
                .is_none_or(|(expected, after)| expected != request || *after != cursor)
        {
            return None;
        }
        self.prompt_bootstrap_source(id, generation)
    }

    pub(in crate::backend) fn handoff_prompt_bootstrap_source(
        &mut self,
        id: &SessionId,
        before: Option<(u64, u64)>,
        history_complete: bool,
    ) {
        let Some(before) = before else { return };
        let resource = &self.state.sessions.sessions[id];
        let Some(slot) = self.state.sessions.prompts.get_mut(id) else {
            return;
        };
        if slot.source == Some(before.0) && slot.queue_source == Some(before.1) {
            slot.source = Some(resource.prompt_history_revision());
            slot.queue_source = Some(resource.queue_source_revision());
            if history_complete {
                slot.bootstrap = None;
            }
        }
    }

    pub(in crate::backend) fn apply_settings_diagnostic(
        &mut self,
        id: &SessionId,
        message: String,
    ) {
        let Some(resource) = self.state.sessions.get_mut(id) else {
            return;
        };
        resource.apply_session_event(octarium_domain::session::event::SessionEvent::Diagnostic {
            message,
            origin: crate::domain::DiagnosticOrigin::Unspecified,
        });
    }

    pub(in crate::backend) fn preparation_prompt_version(&self, id: &SessionId) -> Option<u64> {
        self.state.sessions.prompts.get(id).map(|slot| slot.version)
    }

    pub(in crate::backend) fn pending_prompt_outcome(
        &self,
        request: &octarium_api::identity::RequestId,
    ) -> Option<RetainedOutcome> {
        self.state
            .sessions
            .prompts
            .values()
            .any(|slot| {
                slot.observers
                    .iter()
                    .any(|observer| observer.id() == request)
            })
            .then_some(RetainedOutcome::Pending(RequestPhase::Executing))
    }

    pub(in crate::backend) fn prompt_waits_for_reads(&self, id: &SessionId) -> bool {
        self.state
            .sessions
            .prompts
            .get(id)
            .is_some_and(|slot| slot.source.is_none())
    }

    pub(in crate::backend) fn admit_prompt(
        &mut self,
        key: SessionKey,
        text: String,
        images: Vec<octarium_domain::session::PromptImage>,
        mode: PromptMode,
        completion: CommandCompletion,
    ) {
        self.collect_prompt_delivery();
        let validation = self.validate_session(&key).and_then(|()| {
            if text.trim().is_empty() && images.is_empty() {
                Err(session_error(
                    &key,
                    ErrorCode::InvalidInput,
                    "prompt text is empty",
                ))
            } else if !self.state.sessions.contains(&key.session)
                || !self.state.services.runtime.is_open(&key.session)
            {
                Err(session_error(
                    &key,
                    ErrorCode::NotOpen,
                    "session is not open",
                ))
            } else if self.reserved_start_pending(&key.session) {
                Err(session_error(
                    &key,
                    ErrorCode::Busy,
                    "reserved original owns startup",
                ))
            } else if self.prompt_prepared(&key) {
                Err(session_error(
                    &key,
                    ErrorCode::Rejected,
                    "session release is prepared",
                ))
            } else if !self
                .state
                .services
                .runtime
                .extension_lifecycle_open(&key.session)
                && self
                    .state
                    .services
                    .runtime
                    .pending_automatic_retirement(&key.session)
                    .is_none()
            {
                Err(session_error(
                    &key,
                    ErrorCode::Stopping,
                    "session runtime ownership is stopping",
                ))
            } else if self.prompt_settings_uncertain(&key.session) {
                Err(session_error(
                    &key,
                    ErrorCode::Busy,
                    "Refresh or retry settings before submitting",
                ))
            } else {
                let delivery = match mode {
                    PromptMode::Prompt => octarium_agent_protocol::PromptDelivery::Now,
                    PromptMode::Steer => octarium_agent_protocol::PromptDelivery::Steer,
                    PromptMode::FollowUp => octarium_agent_protocol::PromptDelivery::FollowUp,
                };
                self.state
                    .services
                    .runtime
                    .validate_intent(
                        &key.session,
                        &octarium_agent_protocol::SessionIntent::Prompt {
                            text: text.clone(),
                            images: Vec::new(),
                            delivery,
                        },
                    )
                    .map_err(|error| feedback_error(&key, error.into()))
            }
        });
        if let Err(error) = validation {
            completion.mark_no_effect();
            self.finish_prompt_observer(completion, Err(error));
            return;
        }
        let mut naming = match self.capture_prompt_naming(&key, &text) {
            Ok(candidate) => candidate,
            Err(error) => {
                completion.mark_no_effect();
                self.finish_prompt_observer(completion, Err(error));
                return;
            }
        };
        self.lock_draft_agent(&key);
        // The display label belongs to this exact unsent slot; a superseded
        // predecessor withdraws its own label before the replacement is noted.
        let command = crate::sessions::resource::command_name(&text).map(str::to_owned);
        let (queue, composer) = composer_for(mode);
        self.state.services.runtime.hold_prompt_with_images(
            &key.session,
            text,
            images,
            queue,
            composer,
        );
        let version = self
            .state
            .services
            .runtime
            .deferred_prompt(&key.session)
            .expect("retained prompt slot")
            .version;
        if self
            .state
            .sessions
            .prompts
            .get(&key.session)
            .is_some_and(|slot| slot.version != version)
        {
            // Supersede observers, preserving the replacement host intent and
            // any already-captured startup selection/reservation.
            let old = self
                .state
                .sessions
                .prompts
                .remove(&key.session)
                .expect("old intent");
            if let Some(resource) = self.state.sessions.get_mut(&key.session) {
                resource.withdraw_command_submission(old.version);
            }
            for observer in old.observers {
                self.finish_superseded_prompt_observer(
                    observer,
                    Err(session_error(
                        &key,
                        ErrorCode::Cancelled,
                        "unsent prompt superseded",
                    )),
                );
            }
            self.state.sessions.prompts.insert(
                key.session.clone(),
                PendingPrompt {
                    key: key.clone(),
                    version,
                    naming: naming.take(),
                    mode,
                    observers: vec![],
                    ..old
                },
            );
        }
        let opening = self.prompt_opening_guard(&key.session);
        self.state
            .services
            .runtime
            .reset_recovery_budget(&key.session);
        let retirement = self
            .state
            .services
            .runtime
            .pending_automatic_retirement(&key.session);
        let draining = self
            .state
            .services
            .runtime
            .draining_generation(&key.session);
        if draining.is_some() {
            let _ = self.state.services.runtime.request_poll();
        }
        let reads_required = draining.is_some()
            || self
                .state
                .services
                .runtime
                .generation(&key.session)
                .is_none()
            || !matches!(self.prompt_reads_ready(&key), Ok(true));
        self.state
            .sessions
            .prompts
            .entry(key.session.clone())
            .or_insert_with(|| PendingPrompt {
                key: key.clone(),
                version,
                naming: naming.take(),
                opening,
                reads_required,
                source: None,
                queue_source: None,
                mode,
                generation: None,
                retirement,
                draining,
                bootstrap: None,
                deadline: retirement
                    .or(draining)
                    .map(|_| Instant::now() + crate::sessions::service::START_TIMEOUT),
                observers: vec![],
            })
            .observers
            .push(completion.clone());
        if let Some(name) = &command
            && let Some(resource) = self.state.sessions.get_mut(&key.session)
        {
            resource.note_command_submission(version, name);
        }
        self.state.retain(
            completion.id().clone(),
            RetainedOutcome::Pending(RequestPhase::Executing),
        );
        self.advance_prompts(Instant::now());
    }

    pub(in crate::backend) fn prompt_prepared(&self, key: &SessionKey) -> bool {
        self.opening_workspace_prepared(&key.workspace)
            || self
                .state
                .lifecycle
                .session_closes
                .values()
                .any(|p| p.session == *key)
            || self.state.sessions.get(&key.session).is_some_and(|r| {
                !matches!(r.close_phase(), ClosePhase::Open) || r.workspace_switch_prepared()
            })
    }

    fn prompt_settings_uncertain(&self, id: &SessionId) -> bool {
        self.state.sessions.get(id).is_some_and(|resource| {
            resource.settings.failure.as_ref().is_some_and(|failure| {
                matches!(
                    failure.kind,
                    SettingsFailureKind::Sync | SettingsFailureKind::UnknownOutcome
                )
            })
        })
    }

    pub(in crate::backend) fn check_prompt_ownership(&mut self) {
        self.collect_prompt_delivery();
        let ids: Vec<_> = self.state.sessions.prompts.keys().cloned().collect();
        for id in ids {
            let slot = &self.state.sessions.prompts[&id];
            if slot.generation.is_some()
                && self.state.services.runtime.generation(&id).is_none()
                && self
                    .state
                    .services
                    .runtime
                    .deferred_prompt(&id)
                    .is_some_and(|pending| pending.version == slot.version)
                && self
                    .state
                    .services
                    .runtime
                    .last_exit_reason(&id)
                    .is_some_and(|reason| reason.allows_automatic_recovery())
                && self.state.services.runtime.supports_exact_recovery(&id)
                && !self.prompt_prepared(&slot.key)
                && !self.prompt_settings_uncertain(&id)
            {
                let slot = self
                    .state
                    .sessions
                    .prompts
                    .get_mut(&id)
                    .expect("pending prompt");
                slot.generation = None;
                slot.source = None;
                slot.queue_source = None;
                slot.bootstrap = None;
                slot.reads_required = true;
                slot.deadline
                    .get_or_insert(Instant::now() + crate::sessions::service::START_TIMEOUT);
                continue;
            }
            let slot = &self.state.sessions.prompts[&id];
            let error = if !self.state.sessions.contains(&id)
                || !self.state.services.runtime.is_open(&id)
            {
                Some((ErrorCode::NotOpen, "session ownership ended"))
            } else if self.prompt_prepared(&slot.key) {
                Some((ErrorCode::Rejected, "session release is prepared"))
            } else if slot.source.is_none() && slot.opening != self.prompt_opening_guard(&id) {
                Some((ErrorCode::Rejected, "opening inputs were superseded"))
            } else if match slot.mode {
                PromptMode::Prompt => slot.source.is_some_and(|revision| {
                    revision != self.state.sessions.sessions[&id].prompt_history_revision()
                }),
                PromptMode::Steer | PromptMode::FollowUp => {
                    slot.queue_source.is_some_and(|revision| {
                        revision != self.state.sessions.sessions[&id].queue_source_revision()
                    })
                }
            } {
                Some((
                    ErrorCode::StaleRevision,
                    "prompt history source advanced before acceptance",
                ))
            } else if slot.source.is_some()
                && slot.opening.map(|g| g.1) != self.prompt_opening_guard(&id).map(|g| g.1)
            {
                Some((ErrorCode::Rejected, "prompt catalog was superseded"))
            } else if slot.generation.is_some()
                && slot.generation != self.state.services.runtime.generation(&id)
            {
                Some((
                    ErrorCode::StaleGeneration,
                    "prompt runtime generation changed",
                ))
            } else if (self.state.services.runtime.extension_lifecycle_open(&id)
                || self
                    .state
                    .services
                    .runtime
                    .pending_automatic_retirement(&id)
                    .is_some())
                && self.prompt_settings_uncertain(&id)
            {
                Some((
                    ErrorCode::Busy,
                    "Refresh or retry settings before submitting",
                ))
            } else {
                None
            };
            if let Some((code, detail)) = error {
                self.reject_prompt(&id, code, detail);
            }
        }
    }

    pub(in crate::backend) fn advance_prompts(&mut self, now: Instant) {
        self.check_prompt_ownership();
        let ids: Vec<_> = self.state.sessions.prompts.keys().cloned().collect();
        for id in ids {
            if self.state.sessions.prompts[&id]
                .deadline
                .is_some_and(|deadline| now >= deadline)
            {
                self.reject_prompt(
                    &id,
                    ErrorCode::DeadlineExceeded,
                    "unsent prompt delivery timed out",
                );
                continue;
            }
            if let Some(generation) = self.state.sessions.prompts[&id].retirement {
                match self.state.services.runtime.release_result(&id, generation) {
                    None => continue,
                    Some(Err(error)) => {
                        self.reject_prompt_error(&id, error);
                        continue;
                    }
                    Some(Ok(())) => {
                        if self.state.services.runtime.generation(&id).is_some() {
                            self.reject_prompt(
                                &id,
                                ErrorCode::StaleGeneration,
                                "retired runtime was replaced before continuation",
                            );
                            continue;
                        }
                        let slot = self
                            .state
                            .sessions
                            .prompts
                            .get_mut(&id)
                            .expect("pending prompt");
                        if let Some(naming) = &mut slot.naming {
                            naming.complete_automatic_retirement(generation);
                        }
                        slot.retirement = None;
                    }
                }
            }
            if let Some(generation) = self.state.sessions.prompts[&id].draining {
                match self.state.services.runtime.generation(&id) {
                    Some(current) if current == generation => {
                        match self.state.services.runtime.classify_ownership(&id) {
                            Ok((crate::sessions::service::RuntimeOwnership::Draining(_), _))
                            | Err(crate::sessions::service::CaptureAttemptError::MutexWouldBlock) =>
                            {
                                let _ = self.state.services.runtime.request_poll();
                                continue;
                            }
                            Ok((
                                crate::sessions::service::RuntimeOwnership::Replaced { .. },
                                _,
                            )) => {
                                self.reject_prompt(
                                    &id,
                                    ErrorCode::StaleGeneration,
                                    "draining runtime was replaced before continuation",
                                );
                                continue;
                            }
                            Ok((crate::sessions::service::RuntimeOwnership::Uncertain(_), _)) => {
                                self.reject_prompt(
                                    &id,
                                    ErrorCode::NotRunning,
                                    "retained runtime disappeared without terminal exit evidence",
                                );
                                continue;
                            }
                            _ => continue,
                        }
                    }
                    Some(_) => {
                        self.reject_prompt(
                            &id,
                            ErrorCode::StaleGeneration,
                            "draining runtime was replaced before continuation",
                        );
                        continue;
                    }
                    None => {
                        let slot = self
                            .state
                            .sessions
                            .prompts
                            .get_mut(&id)
                            .expect("pending prompt");
                        if let Some(naming) = &mut slot.naming {
                            naming.complete_automatic_retirement(generation);
                        }
                        slot.draining = None;
                    }
                }
            }
            if self.state.sessions.prompts[&id].source.is_some() {
                if self.state.services.runtime.generation(&id).is_none()
                    && !self.state.services.runtime.is_starting(&id)
                    && self
                        .state
                        .services
                        .runtime
                        .deferred_prompt(&id)
                        .is_some_and(|p| p.version == self.state.sessions.prompts[&id].version)
                    && self.state.services.runtime.supports_exact_recovery(&id)
                    && !self.prompt_settings_uncertain(&id)
                {
                    let slot = self
                        .state
                        .sessions
                        .prompts
                        .get_mut(&id)
                        .expect("pending prompt");
                    slot.generation = None;
                    slot.source = None;
                    slot.queue_source = None;
                    slot.bootstrap = None;
                    slot.reads_required = true;
                } else {
                    self.state
                        .services
                        .runtime
                        .authorize_prompt(&id, self.state.sessions.prompts[&id].version);
                    self.state.services.runtime.flush_deferred_prompt(&id);
                    continue;
                }
            }
            let key = self.state.sessions.prompts[&id].key.clone();
            if self.state.sessions.prompts[&id].reads_required {
                match self.prompt_reads_ready(&key) {
                    Ok(false) => continue,
                    Err(error) => {
                        self.reject_prompt_error(&id, error);
                        continue;
                    }
                    Ok(true) => {}
                }
            }
            match self.prepare_cold_runtime(&key) {
                Ok(false) => continue,
                Err(error) if error.code == ErrorCode::Busy => continue,
                Err(error) => {
                    self.reject_prompt_error(&id, error);
                    continue;
                }
                Ok(true) => {}
            }
            // Capture both fences once. A later unsent replacement may change
            // delivery mode, but must not rebase either source authority.
            let source = self.state.sessions.sessions[&id].prompt_history_revision();
            let queue_source = self.state.sessions.sessions[&id].queue_source_revision();
            let generation = self.state.services.runtime.generation(&id);
            let session_discovery = self
                .state
                .services
                .runtime
                .session_profile(&id)
                .is_some_and(|profile| {
                    profile.settings_discovery()
                        == octarium_agent_protocol::SettingsDiscovery::Session
                });
            let bootstrap = if !session_discovery {
                None
            } else if generation.is_none() {
                Some(PromptBootstrap {
                    attached: None,
                    history: None,
                })
            } else if let Some(attached_gen) = generation {
                let resource = &self.state.sessions.sessions[&id];
                let active_initial_bootstrap = !resource.settings.synchronized
                    && resource
                        .settings
                        .bootstrap_read
                        .as_ref()
                        .is_some_and(|(bg, bc, _)| {
                            *bg == attached_gen && *bc == resource.settings.context
                        })
                    && resource
                        .settings
                        .operation
                        .as_ref()
                        .is_some_and(|op| !op.history_done);
                active_initial_bootstrap.then_some(PromptBootstrap {
                    attached: Some((attached_gen, resource.settings.context)),
                    history: None,
                })
            } else {
                None
            };
            let slot = self
                .state
                .sessions
                .prompts
                .get_mut(&id)
                .expect("pending prompt");
            slot.source = Some(source);
            slot.queue_source = Some(queue_source);
            slot.generation = generation;
            slot.bootstrap = bootstrap;
            slot.deadline
                .get_or_insert(now + crate::sessions::service::START_TIMEOUT);
            self.state
                .services
                .runtime
                .authorize_prompt(&id, slot.version);
            let selection = self.startup_selection(&id);
            match self.state.services.runtime.ensure_runtime(&id, selection) {
                Ok(_) => self.state.services.runtime.flush_deferred_prompt(&id),
                Err(ExecutionFeedback::Busy | ExecutionFeedback::Starting) => {}
                Err(error) => self.reject_prompt_error(&id, feedback_error(&key, error)),
            }
        }
        self.collect_prompt_delivery();
    }

    pub(in crate::backend) fn collect_prompt_delivery(&mut self) {
        self.clean_prompt_naming();
        let ids: Vec<_> = self.state.sessions.prompts.keys().cloned().collect();
        for id in ids {
            let slot = &self.state.sessions.prompts[&id];
            if let Some((version, lease, native_receipt)) =
                self.state.services.runtime.delivered_prompt_receipt(&id)
                && version == slot.version
            {
                let slot = self
                    .state
                    .sessions
                    .prompts
                    .remove(&id)
                    .expect("accepted prompt");
                self.retain_prompt_naming(slot.naming, &lease, native_receipt);
                for observer in slot.observers {
                    let request = observer.id().clone();
                    if observer.downstream_accepted().is_ok() {
                        self.finish_prompt_observer(
                            observer,
                            Ok(CommandResult::Delivered(DeliveryReceipt {
                                lease: lease.clone(),
                                request,
                                prompt_version: Some(version),
                            })),
                        );
                    }
                }
            } else if self.state.services.runtime.deferred_prompt(&id).is_none() {
                let key = slot.key.clone();
                let failure = self
                    .state
                    .services
                    .runtime
                    .prompt_failure(&id)
                    .filter(|(version, _)| *version == slot.version);
                let diagnose = matches!(
                    &failure,
                    Some((
                        _,
                        PromptFailure::Feedback(_) | PromptFailure::DeadlineExceeded
                    ))
                );
                let error = failure
                    .map(|(_, failure)| match failure {
                        PromptFailure::Feedback(feedback) => feedback_error(&key, feedback),
                        PromptFailure::Input(error) => session_error(
                            &key,
                            ErrorCode::Rejected,
                            format!("prompt input refused: {error:?}"),
                        ),
                        PromptFailure::StaleGeneration => session_error(
                            &key,
                            ErrorCode::StaleGeneration,
                            "prompt runtime generation changed before acceptance",
                        ),
                        PromptFailure::DeadlineExceeded => session_error(
                            &key,
                            ErrorCode::DeadlineExceeded,
                            "Agent session startup timed out",
                        ),
                    })
                    .unwrap_or_else(|| {
                        session_error(&key, ErrorCode::NotOpen, "unsent prompt ownership ended")
                    });
                self.reject_prompt_error(&id, error.clone());
                if diagnose {
                    if let Some(resource) = self.state.sessions.get_mut(&id) {
                        resource.apply_session_event(
                            octarium_domain::session::event::SessionEvent::Diagnostic {
                                message: error.detail.clone(),
                                origin: crate::domain::DiagnosticOrigin::Unspecified,
                            },
                        );
                    }
                    let _ = self.publish_session(&id);
                }
            }
        }
    }

    pub(in crate::backend) fn reject_prompt(
        &mut self,
        id: &SessionId,
        code: ErrorCode,
        detail: &str,
    ) {
        if let Some(slot) = self.state.sessions.prompts.get(id) {
            self.reject_prompt_error(id, session_error(&slot.key, code, detail));
        }
    }

    fn reject_prompt_error(&mut self, id: &SessionId, error: BackendError) {
        if let Some(slot) = self.state.sessions.prompts.remove(id) {
            if let Some(resource) = self.state.sessions.get_mut(id) {
                resource.withdraw_command_submission(slot.version);
            }
            self.state.services.runtime.retire_prompt(id);
            for observer in slot.observers {
                self.finish_prompt_observer(observer, Err(error.clone()));
            }
        }
    }

    fn finish_superseded_prompt_observer(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        self.finish_prompt_observer_classified(completion, result, true);
    }
    pub(in crate::backend) fn finish_prompt_observer(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        self.finish_prompt_observer_classified(completion, result, false);
    }
    pub(in crate::backend) fn finish_runtime_intent_observer(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        self.finish_original_observer(completion, result, false, false);
    }
    fn finish_prompt_observer_classified(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
        superseded: bool,
    ) {
        self.finish_original_observer(completion, result, superseded, true);
    }
    fn finish_original_observer(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
        superseded: bool,
        prompt: bool,
    ) {
        let won = matches!(completion.complete(result.clone()), Ok(true));
        if superseded && won && completion.observe_once() {
            if let Some(logger) = self.state.services.runtime.logger() {
                logger.emit(
                    &crate::instrumentation::PROMPT_SUPERSEDED,
                    &crate::instrumentation::request_context(logger, completion.id()),
                    |f| {
                        f.label("reason", "superseded");
                        f.label("effect", "none");
                        f.label("phase", "transport_admission");
                        f.label("operation", completion.operation());
                        f.label("result", crate::instrumentation::result_kind(&result));
                        if let Some(duration) = completion.take_duration() {
                            f.unsigned(
                                "duration_ms",
                                duration.as_millis().min(u64::MAX as u128) as u64,
                            );
                        }
                    },
                );
            }
            // The original completion already released active timing custody.
            // Consume any timing left when no sink was installed.
            let _ = completion.take_duration();
        } else {
            self.log_command_result(
                completion.id(),
                &result,
                if prompt {
                    "command"
                } else {
                    "runtime_attachment"
                },
                prompt,
                won,
            );
        }
        if won {
            // Terminal retention starts at completion, even if its earlier
            // pending record has already left the bounded inventory.
            self.state.outcomes.order.retain(|id| id != completion.id());
            self.state.outcomes.outcomes.remove(completion.id());
            self.state.retain(
                completion.id().clone(),
                RetainedOutcome::Command(result.map(Box::new)),
            );
        }
    }
}

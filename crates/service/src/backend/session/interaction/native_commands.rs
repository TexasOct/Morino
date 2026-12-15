//! Manual compaction sends an agent intent and retains the exact lease and
//! original completion until the adapter reports the correlated outcome.
use std::time::{Duration, Instant};

use octarium_api::{
    BackendError, CommandResult, ErrorCode, identity::RuntimeLease, requests::RetainedOutcome,
};

use crate::backend::{LocalBackendWorker, queue::completion::CommandCompletion};
use crate::domain::SessionId;
use crate::sessions::service::InspectionAttemptError;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

pub(in crate::backend) struct PendingCompact {
    lease: RuntimeLease,
    owner: crate::sessions::resource::RetainedOwner,
    // New native work invalidates settlement authority even on the same lease.
    owns_work: bool,
    stream_item: Option<u64>,
    // None retains only post-terminal refresh custody, never an observer deadline.
    pub(in crate::backend) observer: Option<CompactObserver>,
}
pub(in crate::backend) struct CompactObserver {
    receipt: String,
    pub(in crate::backend) deadline: Instant,
    // Timeout consumes the observer once, while unknown native work remains owned.
    completion: Option<CommandCompletion>,
}
impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn admit_compact(
        &mut self,
        lease: RuntimeLease,
        instructions: Option<String>,
        completion: CommandCompletion,
    ) {
        let deadline = Instant::now() + Duration::from_secs(300);
        let result = self.validate_command_discovery(&lease).and_then(|()| {
            let id = &lease.session.session;
            if self.state.interaction.native_commands.contains_key(id)
                || self.state.interaction.renames.contains_key(id)
                || self.state.sessions.prompts.contains_key(id)
                || self.state.sessions.runtime_intents.contains_key(id)
                || !matches!(
                    self.state.sessions.sessions[id].runtime_state(),
                    crate::domain::RuntimeState::Idle
                )
                || !self.state.sessions.sessions[id].conversation().is_idle()
                || self.state.sessions.sessions[id]
                    .settings
                    .operation
                    .is_some()
                || !self.state.services.runtime.native_compact_idle(id)
            {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "Stop current work with /abort before compacting",
                ));
            }
            let command = octarium_agent_protocol::SessionIntent::Compact { instructions };
            self.state
                .services
                .runtime
                .try_send_inspection_command(&lease, command, deadline)
                .map_err(|e| match e {
                    InspectionAttemptError::MutexWouldBlock => {
                        BackendError::new(ErrorCode::Busy, "Runtime is busy; retry compaction")
                    }
                    InspectionAttemptError::Refused(error) => error,
                })
        });
        match result {
            Ok(receipt) => {
                self.state.interaction.native_commands.insert(
                    lease.session.session.clone(),
                    PendingCompact {
                        owner: self.state.sessions.sessions[&lease.session.session]
                            .retained_owner(),
                        lease,
                        owns_work: true,
                        stream_item: None,
                        observer: Some(CompactObserver {
                            receipt,
                            deadline,
                            completion: Some(completion),
                        }),
                    },
                );
            }
            Err(error) => {
                completion.mark_no_effect();
                let id = completion.id().clone();
                let result = Err(error.clone());
                let won = matches!(completion.complete(result.clone()), Ok(true));
                self.log_command_result(completion.id(), &result, "compaction", false, won);
                self.state.retain(id, RetainedOutcome::Command(Err(error)));
            }
        }
    }
    pub(in crate::backend) fn observe_manual_compact(
        &mut self,
        id: &SessionId,
        generation: u64,
        event: &octarium_domain::session::event::SessionEvent,
    ) {
        use octarium_domain::session::event::SessionEvent;
        let Some(owner) = self.state.sessions.get(id).map(|r| r.retained_owner()) else {
            return;
        };
        let stream_item = self.state.sessions.get(id).and_then(|resource| {
            resource
                .conversation()
                .timeline
                .iter()
                .rev()
                .find_map(|item| match item {
                    crate::domain::TimelineItem::Compaction(item)
                        if item.state == crate::domain::ActivityState::Running =>
                    {
                        Some(item.id)
                    }
                    _ => None,
                })
        });
        let Some(pending) = self
            .state
            .interaction
            .native_commands
            .get_mut(id)
            .filter(|p| p.lease.generation == generation && p.owner.same_owner(&owner))
        else {
            return;
        };
        match event {
            SessionEvent::CompactionStart { .. } => pending.stream_item = stream_item,
            SessionEvent::AgentStart
            | SessionEvent::TurnStart
            | SessionEvent::RetryStart { .. } => pending.owns_work = false,
            SessionEvent::MessageStart { message }
                if message.role == octarium_domain::session::message::MessageRole::Assistant =>
            {
                pending.owns_work = false
            }
            SessionEvent::CompactionEnd {
                will_retry: false, ..
            } if pending.owns_work => {
                let lease = pending.lease.clone();
                if self
                    .state
                    .interaction
                    .native_commands
                    .get(id)
                    .is_some_and(|p| p.observer.as_ref().is_some_and(|o| o.completion.is_none()))
                {
                    self.state.interaction.native_commands.remove(id);
                }
                self.settle_manual_compact(&lease);
            }
            _ => {}
        }
    }
    fn settle_manual_compact(&mut self, lease: &RuntimeLease) {
        if self.validate_lease(lease).is_err() {
            return;
        }
        let Some(resource) = self
            .state
            .sessions
            .sessions
            .get_mut(&lease.session.session)
            .filter(|r| r.runtime_generation() == Some(lease.generation))
        else {
            return;
        };
        resource.apply_session_event(octarium_domain::session::event::SessionEvent::AgentSettled);
        let id = lease.session.session.clone();
        self.note_applied_settlement(&id, lease.generation, true, self.settled_now());
    }
    pub(in crate::backend) fn native_response_matches(
        &self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        command: Option<&str>,
    ) -> bool {
        !self
            .state
            .interaction
            .native_commands
            .get(id)
            .is_some_and(|p| {
                p.lease.generation == generation
                    && p.observer.as_ref().is_some_and(|o| o.receipt == receipt)
            })
            || command == Some("compact")
    }
    pub(in crate::backend) fn complete_compact(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &octarium_agent_protocol::AgentResponse,
    ) {
        if !self
            .state
            .interaction
            .native_commands
            .get(id)
            .is_some_and(|p| {
                p.lease.generation == generation
                    && p.observer.as_ref().is_some_and(|o| o.receipt == receipt)
            })
        {
            return;
        }
        let mut pending = self
            .state
            .interaction
            .native_commands
            .remove(id)
            .expect("matched compaction");
        let mut observer = pending.observer.take().expect("matched transport observer");
        let result = self.validate_compact_owner(&pending).and_then(|()| {
            if Instant::now() >= observer.deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "Compaction timed out; use /abort before retrying",
                ));
            }
            if response.success {
                Ok(CommandResult::Applied { revision: 0 })
            } else {
                Err(BackendError::new(
                    ErrorCode::Rejected,
                    response
                        .error
                        .clone()
                        .unwrap_or_else(|| "Compaction failed".into()),
                ))
            }
        });
        let owns_current_work = pending.owns_work && self.validate_compact_owner(&pending).is_ok();
        if owns_current_work {
            // The matched producer response can end the observed operation even
            // after our request deadline. It never rewrites the original receipt.
            let summary = match &response.payload {
                octarium_agent_protocol::ResponsePayload::Compaction(summary) => summary.clone(),
                _ => None,
            };
            let resource = self.state.sessions.get_mut(id).expect("validated owner");
            resource.conversation_mut().confirm_compaction_response(
                pending.stream_item,
                summary,
                response.success,
                response.error.clone().filter(|_| !response.success),
            );
            self.settle_manual_compact(&pending.lease);
        }
        if let Some(completion) = observer.completion.take() {
            let request = completion.id().clone();
            let won = completion.complete(result.clone()).unwrap_or(false);
            self.log_command_result(completion.id(), &result, "compaction", false, won);
            if won {
                self.state
                    .retain(request, RetainedOutcome::Command(result.map(Box::new)));
            }
        }
        if response.success && owns_current_work {
            // Even a refused read must pass through refresh reconciliation so
            // settlement is rearmed after settings relinquishes its work.
            let _ = self.refresh_attached_settings(&pending.lease.session);
            // Compact itself changes history; ordinary settings refresh does not.
            self.refresh_settings_history(&pending.lease.session.session);
            self.state
                .interaction
                .native_commands
                .insert(id.clone(), pending);
        }
    }
    fn validate_compact_owner(&self, pending: &PendingCompact) -> Result<(), BackendError> {
        self.validate_command_discovery(&pending.lease)?;
        let resource = &self.state.sessions.sessions[&pending.lease.session.session];
        if !pending.owner.same_owner(&resource.retained_owner())
            || resource.runtime_generation() != Some(pending.lease.generation)
        {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "Compaction owner changed",
            ));
        }
        Ok(())
    }
    pub(in crate::backend) fn expire_native_commands(&mut self) {
        self.advance_native_commands(Instant::now());
    }
    pub(in crate::backend) fn advance_native_commands(&mut self, now: Instant) {
        let pending = std::mem::take(&mut self.state.interaction.native_commands);
        for (id, mut p) in pending {
            let lifecycle = self.validate_compact_owner(&p);
            let Some(observer) = p.observer.as_mut() else {
                // Refresh has its own settings/history terminal state. Neither its
                // completion nor refusal can rewrite the already terminal command.
                if lifecycle.is_err() {
                    continue;
                }
                if self
                    .state
                    .sessions
                    .sessions
                    .get(&id)
                    .is_some_and(|r| r.settings.operation.is_none())
                {
                    if p.owns_work {
                        self.settle_manual_compact(&p.lease);
                        // Settings can fail before its accepted transport reads
                        // terminate. Keep custody until service work also drains;
                        // its own receipt deadlines remain authoritative.
                        let now = self.settled_now();
                        if self.state.history.deferred_history_reads.contains_key(&id)
                            || !self.state.services.runtime.settled_idle_candidate(
                                &id,
                                now,
                                Duration::ZERO,
                            )
                        {
                            self.state.interaction.native_commands.insert(id, p);
                        }
                    }
                } else {
                    self.state.interaction.native_commands.insert(id, p);
                }
                continue;
            };
            let error = lifecycle.err().or_else(|| {
                (now >= observer.deadline).then(|| {
                    BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "Compaction timed out; use /abort",
                    )
                })
            });
            if let Some(error) = error {
                let retain_lifecycle = p.owns_work
                    && self.validate_lease(&p.lease).is_ok()
                    && self.state.sessions.get(&id).is_some_and(|r| {
                        p.owner.same_owner(&r.retained_owner())
                            && r.runtime_generation() == Some(p.lease.generation)
                    });
                if !retain_lifecycle {
                    self.state
                        .services
                        .runtime
                        .forget_inspection_discovery(&id, &observer.receipt);
                }
                if let Some(completion) = observer.completion.take() {
                    let request = completion.id().clone();
                    let result = Err(error.clone());
                    let won = completion.complete(result.clone()).unwrap_or(false);
                    self.log_command_result(completion.id(), &result, "compaction", false, won);
                    if won {
                        self.state
                            .retain(request, RetainedOutcome::Command(Err(error)));
                    }
                }
                if retain_lifecycle {
                    self.state.interaction.native_commands.insert(id, p);
                }
            } else {
                self.state.interaction.native_commands.insert(id, p);
            }
        }
    }
    pub(in crate::backend) fn retire_native_commands(&mut self) {
        for (id, p) in std::mem::take(&mut self.state.interaction.native_commands) {
            if let Some(observer) = p.observer {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&id, &observer.receipt);
                if let Some(completion) = observer.completion {
                    let result = Err(crate::backend::lifecycle::closed());
                    let won = completion.complete(result.clone()).unwrap_or(false);
                    self.log_command_result(completion.id(), &result, "compaction", false, won);
                }
            }
        }
    }
}

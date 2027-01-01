//! Native rename custody is process-local, not a restart-durable saved-name receipt.
use std::time::Instant;

use morino_agent_protocol::{AgentResponse, AgentRuntimeHost, ResponsePayload, SessionIntent};
use morino_api::{
    BackendError, CommandResult, ErrorCode,
    identity::{RequestId, RuntimeLease},
    requests::{RequestPhase, RetainedOutcome},
};
use morino_domain::SessionId;
use morino_sessions::resource::RetainedOwner;

use crate::{
    REQUEST_CAPACITY,
    backend::{LocalBackendWorker, queue::completion::CommandCompletion},
};

pub(in crate::backend) struct PendingRename {
    lease: RuntimeLease,
    owner: RetainedOwner,
    name: String,
    receipt: String,
    verb: &'static str,
    pub(in crate::backend) deadline: Instant,
    // After timeout only exact native/lifetime custody remains; never replay.
    completion: Option<CommandCompletion>,
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn dispatch_rename(
        &mut self,
        lease: RuntimeLease,
        name: String,
        deadline: Instant,
        completion: CommandCompletion,
    ) -> Result<(), BackendError> {
        self.validate_lease(&lease)?;
        let id = &lease.session.session;
        if self.state.interaction.renames.contains_key(id) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "native rename is pending",
            ));
        }
        if self.state.interaction.renames.len() >= REQUEST_CAPACITY {
            return Err(BackendError::new(
                ErrorCode::QueueFull,
                "native rename custody is full",
            ));
        }
        if self.prompt_prepared(&lease.session) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "session is prepared for release",
            ));
        }
        if Instant::now() >= deadline {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "rename startup deadline exceeded",
            ));
        }
        let resource = self
            .state
            .sessions
            .get(id)
            .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
        if resource.runtime_generation() != Some(lease.generation) {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "rename generation changed",
            ));
        }
        let owner = resource.retained_owner();
        self.state
            .services
            .runtime
            .runtime_intent_guard(id)
            .map_err(|feedback| super::feedback_error(&lease.session, feedback))?;
        let command = SessionIntent::RenameSession {
            name: Some(name.clone()),
        };
        self.state
            .services
            .runtime
            .validate_intent(id, &command)
            .map_err(|error| super::feedback_error(&lease.session, error.into()))?;
        let verb = command.name();
        let receipt = self
            .state
            .services
            .runtime
            .send_command(id, command)
            .map_err(|feedback| super::feedback_error(&lease.session, feedback))?;
        let _ = completion.downstream_accepted();
        self.state.interaction.renames.insert(
            id.clone(),
            PendingRename {
                lease,
                owner,
                name,
                receipt,
                verb,
                deadline,
                completion: Some(completion),
            },
        );
        Ok(())
    }

    fn rename_owner_current(&self, pending: &PendingRename) -> bool {
        self.validate_lease(&pending.lease).is_ok()
            && self
                .state
                .sessions
                .get(&pending.lease.session.session)
                .is_some_and(|r| {
                    r.runtime_generation() == Some(pending.lease.generation)
                        && pending.owner.same_owner(&r.retained_owner())
                })
    }

    pub(in crate::backend) fn rename_response_matches(
        &self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &AgentResponse,
    ) -> bool {
        self.state.interaction.renames.get(id).is_none_or(|p| {
            p.receipt != receipt
                || (p.lease.generation == generation
                    && self.rename_owner_current(p)
                    && response.command.as_deref() == Some(p.verb)
                    && ((!response.success
                        && !matches!(response.payload, ResponsePayload::UnknownOutcome))
                        || matches!(response.payload, ResponsePayload::Ack)))
        })
    }

    pub(in crate::backend) fn complete_rename(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &AgentResponse,
    ) {
        if !self.state.interaction.renames.get(id).is_some_and(|p| {
            p.receipt == receipt
                && p.lease.generation == generation
                && self.rename_owner_current(p)
                && response.command.as_deref() == Some(p.verb)
        }) {
            return;
        }
        let mut pending = self
            .state
            .interaction
            .renames
            .remove(id)
            .expect("matched rename");
        let result = if response.success && matches!(response.payload, ResponsePayload::Ack) {
            self.cancel_session_naming(id);
            let _ = self
                .state
                .services
                .registry
                .set_session_title(id, Some(pending.name.clone()));
            let summary = {
                let resource = self.state.sessions.get_mut(id).expect("matched owner");
                resource.set_user_title(Some(pending.name.clone()));
                resource.set_observed_name(Some(pending.name.clone()));
                resource.summary().clone()
            };
            if let Some(existing) = self.state.services.catalog.sessions.get_mut(id) {
                *existing = summary;
            }
            // Publication cannot undo an acknowledged native effect or cause resubmission.
            if self.publish_session(id).is_err() {
                let _ = self.inner.hub.close();
            }
            if let Some(observer) = &self.state.services.session_title_observer {
                observer(&pending.lease.session, &pending.name);
            }
            Ok(CommandResult::Applied { revision: 0 })
        } else {
            Err(BackendError::new(
                ErrorCode::Rejected,
                response
                    .error
                    .clone()
                    .unwrap_or_else(|| "Agent rejected the request".into()),
            ))
        };
        if let Some(completion) = pending.completion.take() {
            let result = if Instant::now() >= pending.deadline {
                Err(rename_unknown())
            } else {
                result
            };
            self.finish_runtime_intent_observer(completion, result);
        }
    }

    pub(in crate::backend) fn advance_renames(&mut self, now: Instant) {
        for (id, mut pending) in std::mem::take(&mut self.state.interaction.renames) {
            let current = self.rename_owner_current(&pending);
            if (!current || now >= pending.deadline)
                && let Some(completion) = pending.completion.take()
            {
                self.finish_runtime_intent_observer(completion, Err(rename_unknown()));
            }
            if current {
                self.state.interaction.renames.insert(id, pending);
            } else {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&id, &pending.receipt);
            }
        }
    }

    pub(in crate::backend) fn retire_renames(&mut self) {
        for (id, pending) in std::mem::take(&mut self.state.interaction.renames) {
            self.state
                .services
                .runtime
                .forget_inspection_discovery(&id, &pending.receipt);
            if let Some(completion) = pending.completion {
                self.finish_runtime_intent_observer(completion, Err(rename_unknown()));
            }
        }
    }

    pub(in crate::backend) fn pending_rename_outcome(
        &self,
        request: &RequestId,
    ) -> Option<RetainedOutcome> {
        self.state
            .interaction
            .renames
            .values()
            .any(|p| p.completion.as_ref().is_some_and(|c| c.id() == request))
            .then_some(RetainedOutcome::Pending(RequestPhase::DownstreamAccepted))
    }
}

fn rename_unknown() -> BackendError {
    BackendError::new(
        ErrorCode::UnknownOutcome,
        "native rename outcome is unknown; do not replay",
    )
}

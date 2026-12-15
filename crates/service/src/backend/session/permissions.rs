//! Original permission decisions retain their completion until the exact adapter
//! response. Pending permission facts live in SessionResource, not this ledger.
use std::time::{Duration, Instant};

use octarium_agent_protocol::{
    AgentResponse, AgentRuntimeHost as RuntimeAdapter, ResponsePayload, SessionIntent,
};
use octarium_api::{
    BackendError, CommandResult, ErrorCode,
    identity::RuntimeLease,
    requests::{RequestPhase, RetainedOutcome},
};
use octarium_domain::session::permission::PermissionDecision;

use crate::backend::{LocalBackendWorker, queue::completion::CommandCompletion};
use crate::domain::SessionId;
use crate::sessions::service::InspectionAttemptError;

pub(in crate::backend) struct PendingDecision {
    lease: RuntimeLease,
    epoch: u64,
    permission_owner: Option<octarium_api::PermissionDecisionOwner>,
    owner: crate::sessions::resource::RetainedOwner,
    // None is retained, not-yet-sent work waiting only for the poll mutex.
    // Once a receipt exists this decision must never be dispatched again.
    receipt: Option<String>,
    decision: PermissionDecision,
    deadline: Instant,
    // None retains a no-replay tombstone until authoritative settlement or
    // retirement. A timed-out command is not an unsent decision.
    completion: Option<CommandCompletion>,
}
pub(in crate::backend) fn withdrawn() -> BackendError {
    BackendError::new(
        ErrorCode::Rejected,
        "permission responding epoch was withdrawn",
    )
}

fn with_permission_owner<T>(
    owner: Option<&octarium_api::PermissionDecisionOwner>,
    admission: impl FnOnce() -> Result<T, BackendError>,
) -> Result<T, BackendError> {
    match owner {
        Some(owner) => owner.admit(admission).ok_or_else(withdrawn)?,
        None => admission(),
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn admit_permission_decision(
        &mut self,
        lease: RuntimeLease,
        request: String,
        decision: PermissionDecision,
        completion: CommandCompletion,
    ) {
        let key = (lease.session.session.clone(), request.clone());
        let deadline = Instant::now() + Duration::from_secs(30);
        let consumer = self.inner.permission_consumer.clone();
        let epoch = completion.permission_epoch();
        let permission_owner = completion.permission_owner().cloned();
        let result = self.validate_command_discovery(&lease).and_then(|()| {
            let epoch = epoch.ok_or_else(withdrawn)?;
            if let Some(pending) = self.state.interaction.permission_decisions.get(&key) {
                return Err(BackendError::new(
                    if pending.completion.is_some() {
                        ErrorCode::Busy
                    } else {
                        ErrorCode::UnknownOutcome
                    },
                    "permission decision already admitted; do not replay it",
                ));
            }
            if self.state.interaction.permission_decisions.len() >= 256 {
                return Err(BackendError::new(
                    ErrorCode::Backpressure,
                    "permission decision capacity reached",
                ));
            }
            let resource = &self.state.sessions.sessions[&key.0];
            if !resource
                .permissions()
                .iter()
                .any(|p| p.id == request && p.accepts(&decision))
            {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "permission request or option is no longer available",
                ));
            }
            with_permission_owner(permission_owner.as_ref(), || {
                match consumer
                    .with_current(epoch, || {
                        self.state.services.runtime.try_send_inspection_command(
                            &lease,
                            SessionIntent::DecidePermission {
                                request,
                                decision: decision.clone(),
                            },
                            deadline,
                        )
                    })
                    .ok_or_else(withdrawn)?
                {
                    Ok(receipt) => Ok(Some(receipt)),
                    Err(InspectionAttemptError::MutexWouldBlock) => Ok(None),
                    Err(InspectionAttemptError::Refused(error)) => Err(error),
                }
            })
        });
        match result {
            Ok(receipt) => {
                // The SDK still owns the reply. Never optimistically remove the
                // visible request or turn queue acceptance into a successful reply.
                if receipt.is_some() {
                    let _ = completion.downstream_accepted();
                }
                self.state.interaction.permission_decisions.insert(
                    key.clone(),
                    PendingDecision {
                        owner: self.state.sessions.sessions[&key.0].retained_owner(),
                        lease,
                        epoch: epoch.expect("validated responding epoch"),
                        permission_owner,
                        receipt,
                        decision,
                        deadline,
                        completion: Some(completion),
                    },
                );
            }
            Err(error) => {
                completion.mark_no_effect();
                self.finish_permission_decision(completion, Err(error));
            }
        }
    }
    pub(in crate::backend) fn permission_response_matches(
        &self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        command: Option<&str>,
    ) -> bool {
        !self
            .state
            .interaction
            .permission_decisions
            .values()
            .any(|p| {
                &p.lease.session.session == id
                    && p.lease.generation == generation
                    && p.receipt.as_deref() == Some(receipt)
            })
            || command == Some("decide_permission")
    }
    pub(in crate::backend) fn complete_permission_decision(
        &mut self,
        id: &SessionId,
        generation: u64,
        receipt: &str,
        response: &AgentResponse,
    ) {
        let key = self
            .state
            .interaction
            .permission_decisions
            .iter()
            .find_map(|(key, p)| {
                (&p.lease.session.session == id
                    && p.lease.generation == generation
                    && p.receipt.as_deref() == Some(receipt))
                .then(|| key.clone())
            });
        let Some(key) = key else {
            return;
        };
        let mut pending = self
            .state
            .interaction
            .permission_decisions
            .remove(&key)
            .expect("matched decision");
        let Some(completion) = pending.completion.take() else {
            self.state
                .interaction
                .permission_decisions
                .insert(key, pending);
            return;
        };
        let result = if Instant::now() >= pending.deadline {
            Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "permission reply deadline elapsed; do not replay the decision",
            ))
        } else if self.validate_command_discovery(&pending.lease).is_err()
            || !self
                .state
                .sessions
                .sessions
                .get(id)
                .is_some_and(|r| pending.owner.same_owner(&r.retained_owner()))
        {
            Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "permission reply owner changed",
            ))
        } else if response.success && matches!(response.payload, ResponsePayload::Ack) {
            Ok(CommandResult::Applied { revision: 0 })
        } else if !response.success && !matches!(response.payload, ResponsePayload::UnknownOutcome)
        {
            Err(BackendError::new(
                ErrorCode::Rejected,
                response
                    .error
                    .clone()
                    .unwrap_or_else(|| "permission request already settled".into()),
            ))
        } else {
            Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "permission reply could not be confirmed; do not replay the decision",
            ))
        };
        // Enqueue acknowledgement is not authoritative request settlement. Keep
        // no-replay custody on success too, until the request actually disappears.
        if result.is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.code == ErrorCode::UnknownOutcome)
        {
            self.state
                .interaction
                .permission_decisions
                .insert(key, pending);
        }
        self.finish_permission_decision(completion, result);
    }
    fn finish_permission_decision(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        let request = completion.id().clone();
        let won = completion.complete(result.clone()).unwrap_or(false);
        self.log_command_result(&request, &result, "permission_reply", false, won);
        if won {
            self.state
                .retain(request, RetainedOutcome::Command(result.map(Box::new)));
        }
    }
    pub(in crate::backend) fn expire_permission_decisions(&mut self) {
        self.expire_permission_decisions_at(Instant::now());
    }
    pub(in crate::backend) fn expire_permission_decisions_at(&mut self, now: Instant) {
        for (key, mut p) in std::mem::take(&mut self.state.interaction.permission_decisions) {
            let owner = self.validate_command_discovery(&p.lease).and_then(|()| {
                if self
                    .state
                    .sessions
                    .sessions
                    .get(&key.0)
                    .is_some_and(|r| p.owner.same_owner(&r.retained_owner()))
                {
                    Ok(())
                } else {
                    Err(BackendError::new(
                        ErrorCode::StaleGeneration,
                        "permission reply owner changed",
                    ))
                }
            });
            if p.receipt.is_none() {
                let permission_owner = p.permission_owner.clone();
                let result = owner.and_then(|()| {
                    with_permission_owner(permission_owner.as_ref(), || {
                        if now >= p.deadline {
                            return Err(BackendError::new(
                                ErrorCode::DeadlineExceeded,
                                "unsent permission reply expired",
                            ));
                        }
                        if !self.state.sessions.sessions[&key.0]
                            .permissions()
                            .iter()
                            .any(|request| request.id == key.1 && request.accepts(&p.decision))
                        {
                            return Err(BackendError::new(
                                ErrorCode::Rejected,
                                "permission request or option is no longer available",
                            ));
                        }
                        match self
                            .inner
                            .permission_consumer
                            .with_current(p.epoch, || {
                                self.state.services.runtime.try_send_inspection_command(
                                    &p.lease,
                                    SessionIntent::DecidePermission {
                                        request: key.1.clone(),
                                        decision: p.decision.clone(),
                                    },
                                    p.deadline,
                                )
                            })
                            .ok_or_else(withdrawn)?
                        {
                            Ok(receipt) => {
                                p.receipt = Some(receipt);
                                if let Some(completion) = &p.completion {
                                    let _ = completion.downstream_accepted();
                                }
                                Ok(())
                            }
                            Err(InspectionAttemptError::MutexWouldBlock) => Ok(()),
                            Err(InspectionAttemptError::Refused(error)) => Err(error),
                        }
                    })
                });
                if let Err(error) = result {
                    if let Some(completion) = p.completion.take() {
                        completion.mark_no_effect();
                        self.finish_permission_decision(completion, Err(error));
                    }
                } else {
                    self.state.interaction.permission_decisions.insert(key, p);
                }
                continue;
            }
            let owner_ended = owner.is_err();
            let settled = !self
                .state
                .sessions
                .sessions
                .get(&key.0)
                .is_some_and(|r| r.permissions().iter().any(|request| request.id == key.1));
            let expired = p.completion.is_some() && now >= p.deadline;
            let remove = owner_ended || (p.completion.is_none() && settled);
            if remove || expired {
                self.state.services.runtime.forget_inspection_discovery(
                    &key.0,
                    p.receipt.as_deref().expect("sent decision"),
                );
                if let Some(completion) = p.completion.take() {
                    self.finish_permission_decision(
                        completion,
                        Err(BackendError::new(
                            ErrorCode::UnknownOutcome,
                            "permission reply ownership ended; do not replay the decision",
                        )),
                    );
                }
            }
            if !remove {
                self.state.interaction.permission_decisions.insert(key, p);
            }
        }
    }
    pub(in crate::backend) fn permission_decision_work(&self, id: &SessionId) -> bool {
        self.state
            .interaction
            .permission_decisions
            .iter()
            .any(|((session, request), pending)| {
                session == id
                    && (pending.completion.is_some()
                        || self.state.sessions.get(id).is_some_and(|resource| {
                            resource
                                .permissions()
                                .iter()
                                .any(|permission| &permission.id == request)
                        }))
            })
    }
    pub(in crate::backend) fn pending_permission_outcome(
        &self,
        request: &octarium_api::RequestId,
    ) -> Option<RetainedOutcome> {
        self.state
            .interaction
            .permission_decisions
            .values()
            .find_map(|pending| {
                pending
                    .completion
                    .as_ref()
                    .filter(|completion| completion.id() == request)
                    .map(|_| {
                        RetainedOutcome::Pending(if pending.receipt.is_some() {
                            RequestPhase::DownstreamAccepted
                        } else {
                            RequestPhase::Executing
                        })
                    })
            })
    }
    pub(in crate::backend) fn retire_permission_decisions(&mut self) {
        for (key, mut p) in std::mem::take(&mut self.state.interaction.permission_decisions) {
            if let Some(receipt) = &p.receipt {
                self.state
                    .services
                    .runtime
                    .forget_inspection_discovery(&key.0, receipt);
            }
            if let Some(completion) = p.completion.take() {
                let error = if p.receipt.is_some() {
                    BackendError::new(
                        ErrorCode::UnknownOutcome,
                        "backend retired before permission reply confirmation",
                    )
                } else {
                    completion.mark_no_effect();
                    crate::backend::lifecycle::closed()
                };
                self.finish_permission_decision(completion, Err(error));
            }
        }
    }
}

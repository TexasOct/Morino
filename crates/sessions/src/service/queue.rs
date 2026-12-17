//! Queue custody: physical phases, dispatch authority, detached receipts and projections.

use std::{collections::HashMap, sync::TryLockError, time::Instant};

use octarium_agent_protocol::{PromptDelivery, SessionIntent};
use octarium_api::{BackendError, ErrorCode, identity::RuntimeLease};
use octarium_domain::session::{DraftMode, presentation::ComposerMode};

use super::{DetachedQueueReceipts, ProducerState, RuntimeAdapter, RuntimeService};
use crate::{
    domain::SessionId,
    runtime::{
        RuntimeCommandError, RuntimeStatus,
        host::{AcceptedPrompt, PendingCommand},
    },
};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    /// Accepted-command receipt for a correlated request id, if still pending.
    pub fn queue_response_matches(
        &self,
        id: &SessionId,
        request: &str,
        command: Option<&str>,
    ) -> bool {
        self.sessions
            .get(id)
            .and_then(|owned| owned.host.pending.get(request))
            .is_none_or(|receipt| {
                !matches!(
                    receipt.kind.as_str(),
                    "clear_queue" | "abort" | "resume_queue" | "prompt"
                ) || command.is_none_or(|command| command == receipt.kind)
            })
    }

    pub fn queue_payload_matches(
        &self,
        id: &SessionId,
        request: &str,
        response: &octarium_agent_protocol::AgentResponse,
    ) -> bool {
        self.sessions
            .get(id)
            .and_then(|owned| owned.host.pending.get(request))
            .is_none_or(|receipt| {
                receipt.kind != "resume_queue" || Self::resume_response_is_conclusive(response)
            })
    }

    fn resume_response_is_conclusive(response: &octarium_agent_protocol::AgentResponse) -> bool {
        !matches!(
            response.payload,
            octarium_agent_protocol::ResponsePayload::UnknownOutcome
        ) && (!response.success
            || matches!(
                response.payload,
                octarium_agent_protocol::ResponsePayload::Ack
            ))
    }

    /// Actual transport admission and generation check share the supervisor lock.
    /// The host owns all issued IDs; Backend receives no transport receipt.
    pub fn send_queue_phase(
        &mut self,
        lease: &RuntimeLease,
        abort: bool,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.try_send_queue_phase(lease, abort, deadline)
            .map_err(|error| match error {
                super::CaptureAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "runtime supervisor is contended")
                }
                super::CaptureAttemptError::Draining { .. } => BackendError::new(
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                super::CaptureAttemptError::Refused(error) => error,
            })
    }

    pub fn try_send_queue_phase(
        &mut self,
        lease: &RuntimeLease,
        abort: bool,
        deadline: Instant,
    ) -> Result<(), super::CaptureAttemptError> {
        self.try_send_queue_effect(lease, abort, false, deadline)
    }

    pub fn resume_queue(
        &mut self,
        lease: &RuntimeLease,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.send_queue_effect(lease, false, true, deadline)
    }

    fn send_queue_effect(
        &mut self,
        lease: &RuntimeLease,
        abort: bool,
        resume: bool,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.try_send_queue_effect(lease, abort, resume, deadline)
            .map_err(|error| match error {
                super::CaptureAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "runtime supervisor is contended")
                }
                super::CaptureAttemptError::Draining { .. } => BackendError::new(
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                super::CaptureAttemptError::Refused(error) => error,
            })
    }

    fn try_send_queue_effect(
        &mut self,
        lease: &RuntimeLease,
        abort: bool,
        resume: bool,
        deadline: Instant,
    ) -> Result<(), super::CaptureAttemptError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        if Instant::now() >= deadline {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "queue operation deadline exceeded",
            )
            .into());
        }
        let owned = self.sessions.get(id).expect("validated lease");
        if !owned.close_open || owned.host.quarantined.is_some() || self.release_in_flight(id) {
            return Err(BackendError::new(ErrorCode::Stopping, "runtime lifecycle changed").into());
        }
        if owned.host.start_token.is_some() || owned.host.pending_prompt.is_some() {
            return Err(
                BackendError::new(ErrorCode::Busy, "prompt or startup owns the session").into(),
            );
        }
        if abort || resume {
            if owned.host.queue_control_deadline != Some(deadline)
                || owned.host.pending.values().any(|p| {
                    matches!(p.kind.as_str(), "clear_queue" | "abort" | "resume_queue")
                            // Only this operation's replay acknowledgement is
                            // a phase barrier. An active ordinary prompt must
                            // not prevent Stop from sending its abort.
                            || (p.kind == "prompt" && p.deadline == deadline)
                })
            {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "queue acknowledgement does not authorize the next phase",
                )
                .into());
            }
        } else if owned.host.queue_control_deadline.is_some()
            || owned.host.pending.values().any(|p| {
                matches!(
                    p.kind.as_str(),
                    "clear_queue"
                        | "abort"
                        | "resume_queue"
                        | "set_model"
                        | "set_thinking_level"
                        | "set_option"
                )
            })
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "queue or settings operation is pending",
            )
            .into());
        }
        let command = if abort {
            SessionIntent::Abort
        } else if resume {
            SessionIntent::ResumeQueue
        } else {
            SessionIntent::ClearQueue
        };
        self.validate_intent(id, &command)
            .map_err(|error| BackendError::new(ErrorCode::Unsupported, error.to_string()))?;
        self.revoke_reserved_prompt(id);
        let kind = command.name();
        let needs_custody = !abort || self.stop_requires_queue_clear(id);
        let request = {
            let mut runtime = match self.runtime.try_lock() {
                Ok(runtime) => runtime,
                Err(TryLockError::WouldBlock) => {
                    return Err(super::CaptureAttemptError::MutexWouldBlock);
                }
                Err(TryLockError::Poisoned(_)) => {
                    return Err(BackendError::new(
                        ErrorCode::WorkerFailed,
                        "runtime supervisor lock is poisoned",
                    )
                    .into());
                }
            };
            match runtime.status(id) {
                RuntimeStatus::Running { generation } if generation == lease.generation => {}
                status @ (RuntimeStatus::Stopping { .. } | RuntimeStatus::NotRunning)
                    if self.has_pending_exit_for(id, lease.generation)
                        || runtime.has_pending_exit(id, lease.generation) =>
                {
                    return Err(super::CaptureAttemptError::Draining {
                        generation: lease.generation,
                        status,
                    });
                }
                RuntimeStatus::Running { .. } | RuntimeStatus::Stopping { .. } => {
                    return Err(BackendError::new(
                        ErrorCode::StaleGeneration,
                        "actual runtime generation changed or is stopping",
                    )
                    .into());
                }
                RuntimeStatus::NotRunning => {
                    return Err(
                        BackendError::new(ErrorCode::NotRunning, "runtime disappeared").into(),
                    );
                }
            }
            let owner = self
                .queue_owners
                .iter()
                .find(|(_, candidate, until)| candidate == lease && *until == deadline)
                .map(|(operation, _, _)| operation.clone())
                .ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::InvalidInput,
                        "queue effect has no reserved original owner",
                    )
                })?;
            // Acquire before reserve/send: send may itself poll a completed turn
            // and automatically dequeue. Custody alone does not inhibit that.
            let dispatch_hold = if needs_custody
                && !self
                    .queue_dispatch_holds
                    .iter()
                    .any(|(operation, candidate, _)| operation == &owner && candidate == lease)
            {
                let custody = runtime.queue_custody().ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::Backpressure,
                        "exact response custody is unavailable",
                    )
                })?;
                if custody.dispatch_policy(id, lease.generation)
                    == octarium_agent_protocol::QueueDispatchPolicy::HostManaged
                {
                    Some(custody.hold_dispatch(id, lease.generation).ok_or_else(|| {
                        BackendError::new(
                            ErrorCode::Backpressure,
                            "queue dispatch hold is unavailable",
                        )
                    })?)
                } else {
                    None
                }
            } else {
                None
            };
            if needs_custody
                && !self
                    .queue_pinned_owners
                    .iter()
                    .any(|(operation, candidate)| operation == &owner && candidate == lease)
            {
                let custody = runtime.queue_custody().ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::Backpressure,
                        "exact response custody is unavailable",
                    )
                })?;
                if !custody.reserve(id, lease.generation) {
                    return Err(BackendError::new(
                        ErrorCode::Backpressure,
                        "exact response custody capacity reached",
                    )
                    .into());
                }
                self.queue_pinned_owners
                    .push((owner.clone(), lease.clone()));
            }
            if let Some(hold) = dispatch_hold {
                self.queue_dispatch_holds.push((owner, lease.clone(), hold));
            }
            runtime
                .send(id, command)
                .map(|receipt| receipt.0)
                .map_err(|error| {
                    let code = match error {
                        RuntimeCommandError::NotRunning { .. }
                        | RuntimeCommandError::Disconnected { .. } => ErrorCode::NotRunning,
                        RuntimeCommandError::Stopping { .. } => ErrorCode::Stopping,
                        RuntimeCommandError::Backpressure { .. } => ErrorCode::Backpressure,
                        RuntimeCommandError::Unsupported { .. } => ErrorCode::Unsupported,
                        RuntimeCommandError::InvalidCommand
                        | RuntimeCommandError::Rejected { .. } => ErrorCode::InvalidInput,
                    };
                    BackendError::new(code, format!("{error:?}"))
                })?
        };
        if abort && let Some(logger) = &self.logger {
            let operation = self
                .queue_owners
                .iter()
                .find(|(_, candidate, until)| candidate == lease && *until == deadline)
                .map(|(request, _, _)| request);
            let context = operation
                .map(|operation| crate::instrumentation::request_context(logger, operation))
                .unwrap_or_else(|| {
                    crate::instrumentation::service_context(
                        logger,
                        &self.service,
                        Some(&lease.session.workspace),
                        Some(&id.0),
                    )
                })
                .with_generation(lease.generation);
            logger.emit(&crate::instrumentation::CANCEL_REQUESTED, &context, |f| {
                f.label(
                    "origin",
                    if needs_custody {
                        "queue_after_clear"
                    } else {
                        "explicit"
                    },
                );
            });
        }
        let host = &mut self.sessions.get_mut(id).expect("admitted session").host;
        host.accepted(request.clone(), kind.into(), false);
        host.pending
            .get_mut(&request)
            .expect("actual transport receipt")
            .deadline = deadline;
        host.queue_control_deadline = Some(deadline);
        Ok(())
    }

    pub fn finish_queue_control(&mut self, lease: &RuntimeLease, deadline: Instant) {
        if self
            .queue_physical
            .iter()
            .any(|p| &p.lease == lease && p.pending.values().any(|r| r.deadline == deadline))
        {
            return;
        }
        if self.lease(&lease.session.session).as_ref() != Some(lease) {
            return;
        }
        if let Some(owned) = self.sessions.get_mut(&lease.session.session)
            && owned.host.queue_control_deadline == Some(deadline)
        {
            owned.host.pending.retain(|_, p| {
                p.deadline != deadline
                    || !matches!(
                        p.kind.as_str(),
                        "clear_queue" | "abort" | "resume_queue" | "prompt"
                    )
            });
            owned.host.queue_control_deadline = None;
        }
    }

    /// Initial abort authority for a non-queuing Stop, or new user authority after
    /// reconciliation. Never substitute this deadline into an old receipt.
    pub fn send_initial_abort(
        &mut self,
        lease: &RuntimeLease,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.try_send_initial_abort(lease, deadline)
            .map_err(|error| match error {
                super::CaptureAttemptError::MutexWouldBlock => {
                    BackendError::new(ErrorCode::Busy, "runtime supervisor is contended")
                }
                super::CaptureAttemptError::Draining { .. } => BackendError::new(
                    ErrorCode::Stopping,
                    "runtime exit is draining terminal events",
                ),
                super::CaptureAttemptError::Refused(error) => error,
            })
    }

    pub fn try_send_initial_abort(
        &mut self,
        lease: &RuntimeLease,
        deadline: Instant,
    ) -> Result<(), super::CaptureAttemptError> {
        self.validate_lease(lease)?;
        if self.queue_control_pending(&lease.session.session) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "old physical phase still owns the host",
            )
            .into());
        }
        self.sessions
            .get_mut(&lease.session.session)
            .expect("validated lease")
            .host
            .queue_control_deadline = Some(deadline);
        let result = self.try_send_queue_phase(lease, true, deadline);
        if result.is_err() {
            self.finish_queue_control(lease, deadline);
        }
        result
    }

    /// Transfer correlation before semantic cleanup. No timeout or logical
    /// opening transition can conclude these accepted physical effects.
    pub fn detach_queue_receipts(
        &mut self,
        lease: &RuntimeLease,
        operation: octarium_api::RequestId,
        deadline: Instant,
    ) -> bool {
        if self
            .queue_physical
            .iter()
            .any(|p| p.operation == operation && &p.lease == lease)
        {
            return true;
        }
        if self.lease(&lease.session.session).as_ref() != Some(lease) {
            return false;
        }
        let host = &mut self
            .sessions
            .get_mut(&lease.session.session)
            .expect("exact host")
            .host;
        let ids: Vec<_> = host
            .pending
            .iter()
            .filter(|(_, p)| {
                p.deadline == deadline
                    && matches!(
                        p.kind.as_str(),
                        "clear_queue" | "prompt" | "abort" | "resume_queue"
                    )
            })
            .map(|(id, _)| id.clone())
            .collect();
        if ids.is_empty() {
            return false;
        }
        let pending = ids
            .into_iter()
            .map(|id| {
                let p = host.pending.remove(&id).expect("owned receipt");
                (id, p)
            })
            .collect();
        self.queue_physical.push(DetachedQueueReceipts {
            operation,
            lease: lease.clone(),
            pending,
            captured: HashMap::new(),
        });
        true
    }

    pub fn own_queue_control(
        &mut self,
        operation: octarium_api::RequestId,
        lease: RuntimeLease,
        deadline: Instant,
    ) {
        self.queue_owners.push((operation, lease, deadline));
    }

    /// A fresh Stop waiting for an older detached response must already inhibit
    /// automatic dispatch when that older owner's last response releases its hold.
    /// The successor has its own original deadline, but no send authority yet.
    pub fn protect_queue_successor(
        &mut self,
        operation: octarium_api::RequestId,
        lease: &RuntimeLease,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.validate_queue_lifecycle(lease)?;
        if Instant::now() >= deadline {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "queue successor expired",
            ));
        }
        let id = &lease.session.session;
        let hold = {
            let mut runtime = self.runtime.try_lock().map_err(|_| {
                BackendError::new(ErrorCode::Busy, "runtime supervisor unavailable")
            })?;
            if !matches!(runtime.status(id), RuntimeStatus::Running { generation } if generation == lease.generation)
            {
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "runtime changed",
                ));
            }
            let custody = runtime.queue_custody().ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Backpressure,
                    "exact response custody is unavailable",
                )
            })?;
            if custody.dispatch_policy(id, lease.generation)
                == octarium_agent_protocol::QueueDispatchPolicy::HostManaged
            {
                Some(custody.hold_dispatch(id, lease.generation).ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::Backpressure,
                        "queue successor dispatch hold is unavailable",
                    )
                })?)
            } else {
                None
            }
        };
        self.own_queue_control(operation.clone(), lease.clone(), deadline);
        if let Some(hold) = hold {
            self.queue_dispatch_holds
                .push((operation, lease.clone(), hold));
        }
        Ok(())
    }

    pub(super) fn detach_owned_queue(&mut self, id: &SessionId, generation: Option<u64>) {
        if let Some((operation, lease, deadline)) = self
            .queue_owners
            .iter()
            .find(|(_, lease, _)| {
                &lease.session.session == id && generation.is_none_or(|g| g == lease.generation)
            })
            .cloned()
        {
            self.detach_queue_receipts(&lease, operation, deadline);
        }
    }

    pub fn release_queue_owner(&mut self, lease: &RuntimeLease, deadline: Instant) {
        let operation = self
            .queue_owners
            .iter()
            .find(|(_, candidate, until)| candidate == lease && *until == deadline)
            .map(|(operation, _, _)| operation.clone());
        self.queue_owners
            .retain(|(_, candidate, until)| candidate != lease || *until != deadline);
        if let Some(operation) = &operation {
            self.queue_dispatch_holds
                .retain(|(owner, candidate, _)| owner != operation || candidate != lease);
        }
        // A contended release keeps custody rather than discarding evidence.
        // Retry is harmless; a bounded retired pin may otherwise outlive its
        // semantic owner, so it is also swept by completed_queue_drains.
        if let Some(operation) = operation
            && let Some(index) = self
                .queue_pinned_owners
                .iter()
                .position(|(owner, candidate)| owner == &operation && candidate == lease)
        {
            self.queue_pinned_owners.remove(index);
            if let Ok(mut runtime) = self.runtime.try_lock()
                && let Some(custody) = runtime.queue_custody()
            {
                custody.release(&lease.session.session, lease.generation);
            } else {
                self.queue_custody_releases.push(lease.clone());
            }
        }
    }

    pub fn retry_queue_custody_releases(&mut self) {
        let Ok(mut runtime) = self.runtime.try_lock() else {
            return;
        };
        let Some(custody) = runtime.queue_custody() else {
            return;
        };
        for lease in self.queue_custody_releases.drain(..) {
            // A later command may have reserved the same still-live process.
            custody.release(&lease.session.session, lease.generation);
        }
    }

    /// Called only after Backend has consumed the entire extracted event batch.
    /// Reader join in the supervisor alone is insufficient: every registered
    /// producer and all captured/deferred poll batches must have been claimed.
    pub(super) fn queue_drain_accounting_guard(
        &self,
    ) -> Option<std::sync::MutexGuard<'_, ProducerState>> {
        if !self.deferred_starts.is_empty()
            || !self.deferred_stops.is_empty()
            || !self.unsubmitted_stops.is_empty()
        {
            return None;
        }
        if self.bounded_drain_gate()
            || self.poll_in_flight
            || !self.poll_batch.is_empty()
            || !self.events.is_empty()
        {
            return None;
        }
        let producers = self.producers.try_lock().ok()?;
        if producers.broken || !producers.running.is_empty() || !producers.unclaimed.is_empty() {
            return None;
        }
        Some(producers)
    }

    pub fn completed_queue_drains(&self) -> Vec<(octarium_api::RequestId, RuntimeLease)> {
        let Some(_producers) = self.queue_drain_accounting_guard() else {
            return Vec::new();
        };
        let Ok(mut runtime) = self.runtime.try_lock() else {
            return Vec::new();
        };
        let Some(custody) = runtime.queue_custody() else {
            return Vec::new();
        };
        self.queue_physical
            .iter()
            .filter(|p| {
                p.captured.is_empty()
                    && custody.drained(&p.lease.session.session, p.lease.generation)
            })
            .map(|p| (p.operation.clone(), p.lease.clone()))
            .collect()
    }

    pub fn finish_queue_drain(
        &mut self,
        operation: &octarium_api::RequestId,
        lease: &RuntimeLease,
    ) {
        let Some(index) = self
            .queue_physical
            .iter()
            .position(|p| &p.operation == operation && &p.lease == lease && p.captured.is_empty())
        else {
            return;
        };
        let slot = self.queue_physical.remove(index);
        if let Some(deadline) = slot.pending.values().next().map(|p| p.deadline) {
            self.finish_queue_control(lease, deadline);
            self.release_queue_owner(lease, deadline);
        }
    }

    pub fn take_detached_queue_response(
        &mut self,
        id: &SessionId,
        generation: u64,
        response: &octarium_agent_protocol::AgentResponse,
    ) -> Option<(octarium_api::RequestId, RuntimeLease, PendingCommand)> {
        let request = response.id.as_deref()?;
        let index = self.queue_physical.iter().position(|p| {
            &p.lease.session.session == id
                && p.lease.generation == generation
                && p.pending.get(request).is_some_and(|receipt| {
                    (receipt.kind != "resume_queue"
                        || Self::resume_response_is_conclusive(response))
                        && response
                            .command
                            .as_deref()
                            .is_none_or(|kind| kind == receipt.kind)
                })
        })?;
        let slot = &mut self.queue_physical[index];
        if slot.captured.contains_key(request) {
            return None;
        }
        let receipt = slot
            .pending
            .get(request)
            .expect("matched exact receipt")
            .clone();
        slot.captured
            .entry(request.to_owned())
            .or_insert_with(|| Self::captured_queue_proof(&receipt.kind, response));
        let result = (slot.operation.clone(), slot.lease.clone(), receipt);
        Some(result)
    }

    /// A correlated response can arrive in the same turn that observes expiry.
    /// Transfer that already-consumed receipt and proof before terminal cleanup.
    pub fn retain_correlated_queue_response(
        &mut self,
        operation: octarium_api::RequestId,
        lease: RuntimeLease,
        receipt: PendingCommand,
        response: &octarium_agent_protocol::AgentResponse,
    ) {
        let request = response.id.clone().expect("actually correlated response");
        self.queue_physical.push(DetachedQueueReceipts {
            operation,
            lease,
            pending: HashMap::from([(request.clone(), receipt)]),
            captured: HashMap::new(),
        });
    }

    fn captured_queue_proof(
        kind: &str,
        response: &octarium_agent_protocol::AgentResponse,
    ) -> Box<[u8]> {
        let clear = if kind == "clear_queue" && response.success {
            let decoded = response.cleared();
            Some(serde_json::json!({"steering":decoded.steering,"followUp":decoded.follow_up}))
        } else {
            None
        };
        // Serialization into bytes removes arbitrary Value tree/map capacity
        // overhead. The pre-effect frame-rooted reservation covers this retained
        // typed proof; irrelevant raw fields grant no reconciliation authority.
        serde_json::to_vec(&serde_json::json!({"success":response.success,"queued":response.queued(),"clear":clear})).expect("JSON typed proof serialization").into_boxed_slice()
    }

    pub fn finish_detached_queue_response(
        &mut self,
        operation: &octarium_api::RequestId,
        lease: &RuntimeLease,
        response: &octarium_agent_protocol::AgentResponse,
    ) {
        let Some(request) = response.id.as_deref() else {
            return;
        };
        let Some(index) = self
            .queue_physical
            .iter()
            .position(|p| &p.operation == operation && &p.lease == lease)
        else {
            return;
        };
        let slot = &mut self.queue_physical[index];
        let Some(receipt) = slot.pending.remove(request) else {
            return;
        };
        slot.captured.remove(request);
        let complete = slot.pending.is_empty();
        if complete {
            self.queue_physical.remove(index);
        }
        if self.lease(&lease.session.session).as_ref() == Some(lease) {
            match receipt.kind.as_str() {
                "clear_queue" if response.success => {
                    let decoded = response.cleared();
                    self.cleared_prompt_payload(
                        &lease.session.session,
                        decoded.steering,
                        decoded.follow_up,
                    );
                }
                "prompt" => {
                    self.prompt_image_response(&lease.session.session, response);
                }
                _ => {}
            }
        }
        if complete {
            self.finish_queue_control(lease, receipt.deadline);
            self.release_queue_owner(lease, receipt.deadline);
        }
    }

    pub fn queue_projection(
        &self,
        key: &octarium_api::identity::SessionKey,
        busy: bool,
    ) -> Vec<octarium_api::snapshots::QueueItemSnapshot> {
        let Some(lease) = self.lease(&key.session) else {
            return Vec::new();
        };
        let Some(owned) = self.sessions.get(&key.session) else {
            return Vec::new();
        };
        // One visible, dispatch-ordered queue: steering items stay ahead of
        // follow-up items, and each lane preserves its own accepted FIFO order.
        // The host dispatch arms consume each lane in this same order.
        let mut ordered: Vec<_> = owned
            .host
            .accepted_prompts
            .iter()
            .filter(|p| p.queued)
            .collect();
        ordered.sort_by_key(|p| match p.slot {
            DraftMode::Steer => 0,
            DraftMode::FollowUp => 1,
            DraftMode::Prompt => 2,
        });
        ordered
            .into_iter()
            .filter_map(|p| {
                Some(octarium_api::snapshots::QueueItemSnapshot {
                    item: octarium_api::identity::QueueItemId::new(
                        lease.clone(),
                        *owned.host.queue_ids.get(&p.request_id)?,
                    ),
                    mode: match p.slot {
                        octarium_domain::session::DraftMode::Steer => {
                            octarium_api::commands::PromptMode::Steer
                        }
                        _ => octarium_api::commands::PromptMode::FollowUp,
                    },
                    text: p.text.clone(),
                    image_count: p.images.len(),
                    mutable: !busy,
                })
            })
            .collect()
    }

    pub fn queue_item_ready(&self, id: &SessionId) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|o| !o.host.pending.values().any(|p| p.kind == "prompt"))
    }

    pub fn queue_inventory(
        &self,
        lease: &RuntimeLease,
    ) -> Vec<(octarium_api::identity::QueueItemId, AcceptedPrompt)> {
        let Some(owned) = self.sessions.get(&lease.session.session) else {
            return Vec::new();
        };
        owned
            .host
            .accepted_prompts
            .iter()
            .filter(|p| p.queued)
            .filter_map(|p| {
                Some((
                    octarium_api::identity::QueueItemId::new(
                        lease.clone(),
                        *owned.host.queue_ids.get(&p.request_id)?,
                    ),
                    p.clone(),
                ))
            })
            .collect()
    }

    /// The queue owner bypasses only its own exclusion marker, never lifecycle
    /// validation. Each replay still has one host-owned transport receipt.
    pub fn replay_queue_payload(
        &mut self,
        lease: &RuntimeLease,
        payload: &AcceptedPrompt,
        item_id: &octarium_api::identity::QueueItemId,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.validate_queue_lifecycle(lease)?;
        if item_id.lease() != lease {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "queue replay item belongs to a different lease",
            ));
        }
        if Instant::now() >= deadline {
            return Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "queue replay deadline exceeded",
            ));
        }
        let id = &lease.session.session;
        let command = SessionIntent::Prompt {
            text: payload.text.trim().to_owned(),
            images: payload.images.clone(),
            delivery: if payload.slot == octarium_domain::session::DraftMode::Steer {
                PromptDelivery::Steer
            } else {
                PromptDelivery::FollowUp
            },
        };
        self.validate_intent(id, &command)
            .map_err(|error| BackendError::new(ErrorCode::Unsupported, error.to_string()))?;
        let owner = self
            .queue_owners
            .iter()
            .find(|(_, candidate, until)| candidate == lease && *until == deadline)
            .map(|(operation, _, _)| operation)
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::InvalidInput,
                    "queue replay has no reserved original owner",
                )
            })?;
        if !self
            .queue_pinned_owners
            .iter()
            .any(|(operation, candidate)| operation == owner && candidate == lease)
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "queue replay has no original response custody",
            ));
        }
        self.revoke_reserved_prompt(id);
        let request = {
            let mut runtime = self.runtime.try_lock().map_err(|_| {
                BackendError::new(ErrorCode::Busy, "runtime supervisor unavailable")
            })?;
            if !matches!(runtime.status(id), RuntimeStatus::Running { generation } if generation == lease.generation)
            {
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "runtime changed",
                ));
            }
            let custody = runtime.queue_custody().ok_or_else(|| {
                BackendError::new(
                    ErrorCode::Backpressure,
                    "queue replay response custody is unavailable",
                )
            })?;
            let host_managed = custody.dispatch_policy(id, lease.generation)
                == octarium_agent_protocol::QueueDispatchPolicy::HostManaged;
            if host_managed
                && !self
                    .queue_dispatch_holds
                    .iter()
                    .any(|(operation, candidate, _)| operation == owner && candidate == lease)
            {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "queue replay has no original dispatch hold",
                ));
            }
            let sent = if host_managed {
                custody.replay(
                    id,
                    lease.generation,
                    &octarium_agent_protocol::Receipt::new(&payload.request_id),
                    command,
                )
            } else {
                runtime.send(id, command)
            };
            sent.map(|receipt| receipt.0).map_err(|error| {
                BackendError::new(
                    if matches!(error, RuntimeCommandError::Unsupported { .. }) {
                        ErrorCode::Unsupported
                    } else {
                        ErrorCode::Rejected
                    },
                    format!("{error:?}"),
                )
            })?
        };
        let host = &mut self.sessions.get_mut(id).expect("validated session").host;
        host.accepted(request.clone(), "prompt".into(), false);
        host.pending
            .get_mut(&request)
            .expect("accepted receipt")
            .deadline = deadline;
        host.retain_prompt(
            request.clone(),
            payload.text.clone(),
            payload.images.clone(),
            true,
            if payload.slot == octarium_domain::session::DraftMode::Steer {
                ComposerMode::Steer
            } else {
                ComposerMode::FollowUp
            },
        );
        // Transport receipts change on rebuild; the canonical occurrence does not.
        host.rebind_queue_id(&request, item_id.sequence());
        Ok(())
    }

    /// Mirror synchronized authority without needing the runtime lock to revoke
    /// it. Obtaining a missing generation-local handle may be retried; until
    /// then the producer's default-denied gate cannot dispatch.
    pub fn set_queue_dispatch_authority(
        &mut self,
        id: &SessionId,
        generation: Option<u64>,
        revision: Option<u64>,
        ready: bool,
    ) {
        let eligible = !self.release_in_flight(id) && !self.retiring_starts.contains_key(id);
        let Some(owned) = self.sessions.get_mut(id) else {
            return;
        };
        let current = generation.filter(|value| Some(*value) == owned.generation);
        if owned
            .queue_dispatch_gate
            .as_ref()
            .is_some_and(|(value, _)| Some(*value) != current)
            && let Some((_, gate)) = owned.queue_dispatch_gate.take()
        {
            gate.set_authority(None, false);
        }
        if owned.queue_dispatch_gate.is_none()
            && let Some(generation) = current
            && let Ok(mut runtime) = self.runtime.try_lock()
            && runtime.status(id).generation() == Some(generation)
            && let Some(port) = runtime.queue_custody()
            && port.dispatch_policy(id, generation)
                == octarium_agent_protocol::QueueDispatchPolicy::HostManaged
            && let Some(gate) = port.dispatch_gate(id, generation)
        {
            owned.queue_dispatch_gate = Some((generation, gate));
        }
        if let Some((_, gate)) = &owned.queue_dispatch_gate {
            gate.set_authority(
                revision,
                ready
                    && eligible
                    && current.is_some()
                    && owned.close_open
                    && owned.host.quarantined.is_none()
                    && !self.retiring,
            );
        }
    }

    pub fn revoke_queue_dispatch(&mut self, id: &SessionId) {
        self.revoke_reserved_prompt(id);
        if let Some((_, gate)) = self
            .sessions
            .get(id)
            .and_then(|owned| owned.queue_dispatch_gate.as_ref())
        {
            gate.set_authority(None, false);
        }
    }
}

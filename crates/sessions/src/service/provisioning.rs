//! Trusted, one-attempt reserved-prompt transport. No startup or native-ACK claim.

use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

use octarium_agent_protocol::{PromptDelivery, SessionIntent};
use octarium_api::{
    BackendError, ErrorCode,
    identity::RuntimeLease,
    workspace::drafts::{WorkspaceDraftModel, WorkspaceDraftSettings},
};
use octarium_domain::SessionId;
use octarium_store::workspaces::{WorkspaceDispatchWinner, WorkspaceNativeAckRecorder};

use super::{
    AgentRuntimeHost, ProducerGuard, ProducerResult, RuntimeDispatchOwner, RuntimeService,
};
use crate::{resource::settings::SessionSettings, runtime::AgentStatus};

const MAX_DISPATCH_JOBS: usize = 64;

/// Transport admission only. This is not positive native acceptance or durable
/// handoff settlement; an error or a dropped observer never authorizes replay.
#[derive(Debug)]
pub struct ReservedPromptReceipt {
    pub lease: RuntimeLease,
    pub request_id: String,
    recording: WorkspaceNativeAckRecorder,
}
impl ReservedPromptReceipt {
    /// Trusted transport custody only, not positive native acceptance. The
    /// service must correlate its original native response before recording.
    pub fn into_recording(self) -> WorkspaceNativeAckRecorder {
        self.recording
    }
}

/// Observation of the original, consuming attempt. Dropping this receiver does
/// not cancel, transfer or retry the service-owned job.
#[must_use]
pub struct ReservedPromptDispatch(Receiver<Result<ReservedPromptReceipt, BackendError>>);
impl ReservedPromptDispatch {
    pub fn try_poll(
        &self,
    ) -> Result<Option<Result<ReservedPromptReceipt, BackendError>>, BackendError> {
        match self.0.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "original dispatch observer is exhausted",
            )),
        }
    }
}

pub(super) struct DispatchJob {
    pub lease: RuntimeLease,
    pub owner: RuntimeDispatchOwner,
    pub observer: mpsc::Sender<Result<ReservedPromptReceipt, BackendError>>,
}

pub(super) struct DispatchDelivery {
    pub result: Result<String, BackendError>,
    pub recording: Option<WorkspaceNativeAckRecorder>,
}

/// Owned before executor admission, so even dropping an unexecuted job settles
/// its original observer. Unwinding is still a broken producer, never success.
struct DispatchProducer {
    producer: Option<ProducerGuard>,
    completion: mpsc::Sender<ProducerResult<DispatchDelivery>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl DispatchProducer {
    fn publish(&mut self, result: Result<WorkspaceNativeAckRecorder, BackendError>) {
        let (result, recording) = match result {
            Ok(recording) => (Ok(recording.request_id().to_owned()), Some(recording)),
            Err(error) => (Err(error), None),
        };
        if let Some(producer) = self.producer.as_mut() {
            producer.submitted = self
                .completion
                .send(ProducerResult {
                    id: producer.id,
                    value: DispatchDelivery { result, recording },
                })
                .is_ok();
        }
    }
}

impl Drop for DispatchProducer {
    fn drop(&mut self) {
        if self
            .producer
            .as_ref()
            .is_some_and(|producer| !producer.submitted)
        {
            self.publish(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "original reserved dispatch worker ended without a receipt",
            )));
        }
        drop(self.producer.take());
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

impl<A: AgentRuntimeHost + 'static> RuntimeService<A> {
    /// Mirrors the SAME retained resource's settled, correlated settings. This
    /// trusted composition seam must not be fed reservation values or local
    /// chooser/startup intent. A changed/uncertain context withdraws pending work
    /// before later transport can commit.
    pub fn sync_reserved_prompt_settings(
        &mut self,
        id: &SessionId,
        generation: Option<u64>,
        settings: &SessionSettings,
        lifecycle_ready: bool,
    ) {
        let confirmed = (lifecycle_ready
            && settings.runtime_confirmed
            && settings.synchronized
            && settings.operation.is_none()
            && settings.failure.is_none())
        .then_some(settings.confirmed.as_ref())
        .flatten()
        .filter(|selection| selection.settings.is_none())
        .and_then(|selection| {
            let model = selection.model.as_ref()?;
            let thinking = selection.thinking_level.as_ref()?;
            if matches!(thinking, octarium_agent_protocol::ThinkingLevel::Unknown(_)) {
                return None;
            }
            Some(WorkspaceDraftSettings {
                model: Some(WorkspaceDraftModel {
                    provider: model.provider.clone(),
                    id: model.id.clone(),
                }),
                thinking: Some(thinking.as_str().to_owned()),
                options: Vec::new(),
            })
        });
        let next = generation.zip(confirmed);
        let changed = self
            .sessions
            .get(id)
            .is_some_and(|owned| owned.dispatch_settings != next);
        if changed {
            self.revoke_reserved_prompt(id);
        }
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.dispatch_settings =
                next.filter(|(generation, _)| Some(*generation) == owned.generation);
        }
    }

    /// Consume a newly won durable slot for exactly one already-attached Pi text
    /// attempt. No Open/Create/Ensure, deferred replacement, retry or reconnect.
    /// All refusals consume the winner. Call only from the trusted service owner.
    pub fn dispatch_reserved_prompt(
        &mut self,
        lease: &RuntimeLease,
        winner: WorkspaceDispatchWinner,
    ) -> Result<ReservedPromptDispatch, BackendError> {
        self.validate_lease(lease)?;
        let record = winner.reservation();
        let id = &lease.session.session;
        if record.destination != lease.session
            || record.effective_agent != "pi"
            || self
                .session_profile(id)
                .is_none_or(|profile| profile.identity().key.as_str() != "pi")
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "reserved dispatch requires the exact Pi destination",
            ));
        }
        let owned = &self.sessions[id];
        if self.retiring
            || !self.extension_lifecycle_open(id)
            || self.prompt_delivery_paused
            || owned.host.start_token.is_some()
            || owned.native_identity.is_none()
            || self.history_pending(id)
            || self.queue_control_pending(id)
            || owned.host.pending_prompt.is_some()
            || !owned.host.pending.is_empty()
            || owned.dispatch_settings.as_ref()
                != Some(&(lease.generation, record.effective_settings.clone()))
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "reserved prompt inputs or original lifecycle are not settled",
            ));
        }
        if self.dispatch_jobs.len() >= MAX_DISPATCH_JOBS
            || self
                .dispatch_jobs
                .values()
                .any(|job| job.lease.session.session == *id)
        {
            return Err(BackendError::new(
                ErrorCode::Backpressure,
                "original reserved dispatch is still retained",
            ));
        }
        let payload = &record.original.intent.payload;
        let command = SessionIntent::Prompt {
            text: payload.text.trim().to_owned(),
            images: payload.first_prompt_images()?,
            delivery: PromptDelivery::Now,
        };
        self.validate_intent(id, &command)
            .map_err(|error| BackendError::new(ErrorCode::Unsupported, error.to_string()))?;
        let producer = self.producer()?;
        let job_id = producer.id;
        let (owner, permit) = RuntimeDispatchOwner::pair();
        let (tx, rx) = mpsc::channel();
        self.dispatch_jobs.insert(
            job_id,
            DispatchJob {
                lease: lease.clone(),
                owner,
                observer: tx,
            },
        );
        let runtime = self.runtime.clone();
        let lease = lease.clone();
        let mut producer = DispatchProducer {
            producer: Some(producer),
            completion: self.dispatch_tx.clone(),
            wake: self.worker_wake.clone(),
        };
        self.workers.spawn(Box::new(move || {
            // Runtime -> original registry is the only lock order here. All IO
            // precedes commitment, off the service pump. The permit is checked
            // AFTER both guards are acquired, immediately around bounded send.
            let mut runtime_guard = runtime.lock().ok();
            let result = match runtime_guard.as_mut() {
                None => Err(BackendError::new(ErrorCode::WorkerFailed, "dispatch runtime is poisoned")),
                Some(runtime) => winner.with_current_member_recording(lease.clone(), |record| {
                    if record.destination != lease.session || !matches!(runtime.status(&lease.session.session), AgentStatus::Running { generation } if generation == lease.generation) {
                        return Err(BackendError::new(ErrorCode::StaleGeneration, "original reserved runtime changed"));
                    }
                    permit.commit(|| runtime.send(&lease.session.session, command))
                        .map_err(|_| BackendError::new(ErrorCode::Cancelled, "original reserved dispatch was withdrawn"))?
                        .map(|receipt| receipt.0)
                        .map_err(|error| BackendError::new(ErrorCode::UnknownOutcome, error.to_string()))
                }),
            };
            // Publish BEFORE releasing runtime: no poll can discover its ACK
            // without a published original receipt. Intake also holds envelopes
            // until this service-owned job has been claimed and registered.
            producer.publish(result);
            drop(runtime_guard);
            drop(producer);
        }));
        Ok(ReservedPromptDispatch(rx))
    }

    /// Withdraw the current eligibility as well as every original permit. Close
    /// preparation must call this even when no ordinary prompt slot exists.
    pub fn withdraw_reserved_prompt(&mut self, id: &SessionId) {
        self.revoke_reserved_prompt(id);
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.dispatch_settings = None;
        }
    }

    pub(super) fn revoke_reserved_prompt(&self, id: &SessionId) {
        for job in self
            .dispatch_jobs
            .values()
            .filter(|job| &job.lease.session.session == id)
        {
            let _ = job.owner.revoke(); // Producer custody, not this verdict, proves drain.
        }
    }

    pub(super) fn receive_reserved_dispatches(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..MAX_DISPATCH_JOBS {
            let Ok(delivery) = self.dispatch_rx.try_recv() else {
                break;
            };
            if !self.claim_producer(delivery.id) {
                continue;
            }
            let Some(job) = self.dispatch_jobs.remove(&delivery.id) else {
                continue;
            };
            changed = true;
            let result = delivery.value.result.and_then(|request_id| {
                if request_id.is_empty() {
                    return Err(BackendError::new(
                        ErrorCode::UnknownOutcome,
                        "reserved receipt identity is empty",
                    ));
                }
                let recording = delivery
                    .value
                    .recording
                    .filter(|recording| {
                        recording.lease() == &job.lease && recording.request_id() == request_id
                    })
                    .ok_or_else(|| {
                        BackendError::new(
                            ErrorCode::UnknownOutcome,
                            "reserved recording custody does not match",
                        )
                    })?;
                // A hidden/closed/replaced owner never acquires this receipt.
                // The original observer may still learn transport admission.
                if self.lease(&job.lease.session.session).as_ref() == Some(&job.lease)
                    && let Some(owned) = self.sessions.get_mut(&job.lease.session.session)
                    && owned.close_open
                    && owned.host.quarantined.is_none()
                {
                    if owned.host.pending.contains_key(&request_id) {
                        return Err(BackendError::new(
                            ErrorCode::UnknownOutcome,
                            "reserved receipt identity is ambiguous",
                        ));
                    }
                    owned
                        .host
                        .accepted(request_id.clone(), "prompt".into(), false);
                }
                Ok(ReservedPromptReceipt {
                    lease: job.lease,
                    request_id,
                    recording,
                })
            });
            let _ = job.observer.send(result);
        }
        changed
    }
}

//! Concrete, non-wire intake for one newly won reserved Pi text dispatch.
//!
//! Native acceptance is process-local evidence, not a durable handoff receipt.
//! Dropping an observer never cancels, retries or transfers the original attempt.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
    },
    time::{Duration, Instant},
};

use octarium_agent_protocol::{
    AgentResponse, AgentRuntimeHost as RuntimeAdapter, ResponsePayload, SessionOperation,
};
use octarium_api::{
    BackendError, ErrorCode, identity::RuntimeLease,
    workspace::provisioning::WorkspaceDispatchArmed,
};
use octarium_store::workspaces::{WorkspaceDispatchWinner, WorkspaceNativeAckRecorder};

use super::{LocalBackend, LocalBackendWorker, lifecycle};
use crate::domain::SessionId;
use crate::sessions::{resource::RetainedOwner, service::ReservedPromptDispatch};

const CAPACITY: usize = 64;
const ACK_DEADLINE: Duration = Duration::from_secs(30);

mod startup;
pub(in crate::backend) use startup::Starting;

#[cfg(test)]
mod tests;

/// The exact positive native Prompt response. This does not prove completion,
/// persistence of a handoff, or permission to replay after any uncertainty.
#[derive(Debug)]
pub struct ReservedPromptAccepted {
    armed: WorkspaceDispatchArmed,
    lease: RuntimeLease,
    opening_incarnation: u64,
    request_id: String,
    recording: WorkspaceNativeAckRecorder,
}
impl ReservedPromptAccepted {
    pub fn armed(&self) -> &WorkspaceDispatchArmed {
        &self.armed
    }
    pub fn lease(&self) -> &RuntimeLease {
        &self.lease
    }
    pub fn opening_incarnation(&self) -> u64 {
        self.opening_incarnation
    }
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// Consume the service-issued positive native proof on a trusted IO worker.
    /// This can block on the ORIGINAL registry adapter; never call on a pump.
    /// A write error is uncertain and grants neither retry nor replay permission.
    pub fn record_native_ack(
        self,
    ) -> Result<octarium_api::workspace::provisioning::WorkspaceNativeAckReceipt, BackendError>
    {
        self.recording.record(self.opening_incarnation)
    }
}

/// One-shot observation only; custody remains with the backend after drop.
#[must_use]
pub struct ReservedPromptAcceptance(Receiver<Result<ReservedPromptAccepted, BackendError>>);
impl ReservedPromptAcceptance {
    pub fn try_poll(
        &self,
    ) -> Result<Option<Result<ReservedPromptAccepted, BackendError>>, BackendError> {
        match self.0.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(unknown(
                "original reserved acceptance observer is exhausted",
            )),
        }
    }
}

pub(super) struct Sender {
    queue: SyncSender<Intake>,
    retained: Arc<AtomicUsize>,
}
impl Sender {
    fn reserve_seat(&self) -> Result<Seat, BackendError> {
        self.retained
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < CAPACITY).then_some(count + 1)
            })
            .map_err(|_| {
                BackendError::new(
                    ErrorCode::Backpressure,
                    "reserved acceptance custody is full",
                )
            })?;
        Ok(Seat(self.retained.clone()))
    }
}

pub(super) struct Inbox(Receiver<Intake>);
struct Seat(Arc<AtomicUsize>);
impl Drop for Seat {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
enum Destination {
    Attached {
        lease: RuntimeLease,
        incarnation: u64,
    },
    Fresh,
}

struct Intake {
    destination: Destination,
    winner: WorkspaceDispatchWinner,
    completion: mpsc::Sender<Result<ReservedPromptAccepted, BackendError>>,
    deadline: Instant,
    seat: Seat,
}

pub(super) fn channel() -> (Sender, Inbox) {
    let (tx, rx) = mpsc::sync_channel(CAPACITY);
    (
        Sender {
            queue: tx,
            retained: Arc::new(AtomicUsize::new(0)),
        },
        Inbox(rx),
    )
}

pub(in crate::backend) struct Pending {
    lease: RuntimeLease,
    incarnation: u64,
    owner: RetainedOwner,
    armed: WorkspaceDispatchArmed,
    transport: Option<ReservedPromptDispatch>,
    receipt: Option<String>,
    recording: Option<WorkspaceNativeAckRecorder>,
    // None after an original terminal notification. Retain the exact response
    // fence and its bounded seat until native correlation or owner invalidation.
    completion: Option<mpsc::Sender<Result<ReservedPromptAccepted, BackendError>>>,
    deadline: Instant,
    _seat: Seat,
}

fn unknown(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::UnknownOutcome, detail)
}

impl LocalBackend {
    /// Consume a NEW durable winner for this already-attached exact Pi lease
    /// and retained opening. No Open/Create/Ensure, reconnect, retry or wire DTO.
    /// Every refusal consumes the winner; the durable armed marker is retained.
    pub fn dispatch_reserved_prompt(
        &self,
        lease: RuntimeLease,
        opening_incarnation: u64,
        winner: WorkspaceDispatchWinner,
    ) -> Result<ReservedPromptAcceptance, BackendError> {
        self.inner
            .identity
            .service
            .validate_service(&lease.service)?;
        if lease.session.workspace != self.inner.workspace
            || winner.reservation().destination != lease.session
        {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "reserved destination is not this workspace service",
            ));
        }
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(lifecycle::lock_error)?;
        admission.require_active()?;
        let sender = &self.inner.reserved_ingress;
        let seat = sender.reserve_seat()?;
        let (tx, rx) = mpsc::channel();
        let intake = Intake {
            destination: Destination::Attached {
                lease,
                incarnation: opening_incarnation,
            },
            winner,
            completion: tx,
            deadline: Instant::now() + ACK_DEADLINE,
            seat,
        };
        sender.queue.try_send(intake).map_err(|error| match error {
            TrySendError::Full(_) => {
                BackendError::new(ErrorCode::Backpressure, "reserved intake is full")
            }
            TrySendError::Disconnected(_) => {
                BackendError::new(ErrorCode::Closed, "reserved intake is closed")
            }
        })?;
        drop(admission);
        Ok(ReservedPromptAcceptance(rx))
    }
}

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    fn reserved_attachment_current(&self, pending: &Pending) -> bool {
        self.validate_lease(&pending.lease).is_ok()
            && self
                .state
                .sessions
                .opening
                .snapshot(&pending.lease.session.session)
                .is_some_and(|opening| opening.incarnation == pending.incarnation)
            && self
                .state
                .sessions
                .get(&pending.lease.session.session)
                .is_some_and(|resource| {
                    resource.runtime_generation() == Some(pending.lease.generation)
                        && pending.owner.same_owner(&resource.retained_owner())
                })
    }

    fn reserved_owner_current(&self, pending: &Pending) -> bool {
        self.reserved_attachment_current(pending)
            && !self.prompt_prepared(&pending.lease.session)
            && self
                .state
                .sessions
                .opening
                .snapshot(&pending.lease.session.session)
                .is_some_and(|opening| !opening.history_loading)
    }

    /// Called only after settled resource settings have been mirrored and normal
    /// prompt delivery unpaused. It never touches the registry or runtime mutex.
    pub(super) fn drain_reserved_intake(&mut self) {
        for _ in 0..CAPACITY {
            let Ok(intake) = self.reserved_rx.0.try_recv() else {
                break;
            };
            if matches!(intake.destination, Destination::Fresh) {
                self.admit_reserved_startup(intake);
            } else {
                self.admit_reserved_dispatch(intake, None);
            }
        }
        self.advance_reserved_startups();
    }

    fn admit_reserved_dispatch(&mut self, intake: Intake, fresh_owner: Option<RetainedOwner>) {
        let Destination::Attached { lease, incarnation } = intake.destination else {
            unreachable!("fresh admission must retain its startup owner");
        };
        let result = (|| {
            // Linearize scheduling against the public retirement fence.
            // Keep this guard through the bounded, nonblocking runtime
            // admission; the detached job owns its separate revocation gate.
            let inner = Arc::clone(&self.inner);
            let admission = inner.admission.try_lock().map_err(lifecycle::lock_error)?;
            admission.require_active()?;
            if self.state.services.runtime.retirement_started() {
                return Err(lifecycle::closed());
            }
            if Instant::now() >= intake.deadline {
                return Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "reserved intake expired before dispatch",
                ));
            }
            self.validate_lease(&lease)?;
            let id = &lease.session.session;
            if self.prompt_prepared(&lease.session)
                || self
                    .state
                    .sessions
                    .opening
                    .snapshot(id)
                    .is_none_or(|opening| {
                        opening.incarnation != incarnation || opening.history_loading
                    })
                || self.state.sessions.prompts.contains_key(id)
                || self.state.sessions.runtime_intents.contains_key(id)
                || self
                    .state
                    .sessions
                    .reserved_prompts
                    .iter()
                    .any(|pending| pending.lease.session == lease.session)
            {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "reserved opening is stale, prepared or occupied",
                ));
            }
            let owner = self
                .state
                .sessions
                .get(id)
                .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "reserved owner is absent"))?
                .retained_owner();
            let armed = intake.winner.armed().clone();
            let transport = self
                .state
                .services
                .runtime
                .dispatch_reserved_prompt(&lease, intake.winner)?;
            Ok((owner, armed, transport))
        })();
        match result {
            Ok((owner, armed, transport)) => self.state.sessions.reserved_prompts.push(Pending {
                lease,
                incarnation,
                owner,
                armed,
                transport: Some(transport),
                receipt: None,
                recording: None,
                completion: Some(intake.completion),
                deadline: intake.deadline,
                _seat: intake.seat,
            }),
            Err(mut error) => {
                if let Some(owner) = fresh_owner
                    && let Err(cleanup) =
                        self.cancel_reserved_start_owner(&lease.session, &owner, &error)
                {
                    error.detail = format!(
                        "{}; reserved owner cleanup: {}",
                        error.detail, cleanup.detail
                    );
                }
                let _ = intake.completion.send(Err(error));
            }
        }
    }

    /// MUST run after runtime receipt registration and before taking native
    /// events. Delivered alone never completes this original observer.
    pub(super) fn collect_reserved_acceptance(&mut self) {
        let pending = std::mem::take(&mut self.state.sessions.reserved_prompts);
        for mut original in pending {
            let failure = if let Some(transport) = &original.transport {
                match transport.try_poll() {
                    Ok(None) => None,
                    Ok(Some(Ok(receipt)))
                        if receipt.lease == original.lease && !receipt.request_id.is_empty() =>
                    {
                        original.receipt = Some(receipt.request_id.clone());
                        original.recording = Some(receipt.into_recording());
                        original.transport = None;
                        None
                    }
                    Ok(Some(Ok(_))) => Some(unknown("original reserved receipt does not match")),
                    Ok(Some(Err(error))) | Err(error) => Some(error),
                }
            } else {
                None
            };
            // Unknown native outcome is still semantic work, not nondelivery.
            // Keep its original correlation and capacity even after the observer
            // has timed out; the runtime's pending prompt continues to block idle.
            let retain_correlation = failure.is_none()
                && self.reserved_attachment_current(&original)
                && (original.transport.is_some() || original.receipt.is_some());
            let failure = failure.or_else(|| {
                if !self.reserved_owner_current(&original) {
                    Some(unknown(
                        "original reserved owner changed before native acceptance",
                    ))
                } else if Instant::now() >= original.deadline {
                    Some(unknown("original reserved native acceptance timed out"))
                } else {
                    None
                }
            });
            if let Some(error) = failure {
                if let Some(completion) = original.completion.take() {
                    if self.validate_lease(&original.lease).is_ok() {
                        self.state
                            .services
                            .runtime
                            .withdraw_reserved_prompt(&original.lease.session.session);
                    }
                    let _ = completion.send(Err(error));
                }
                if retain_correlation {
                    self.state.sessions.reserved_prompts.push(original);
                }
            } else {
                self.state.sessions.reserved_prompts.push(original);
            }
        }
    }

    /// Run before generic receipt consumption. Malformed or foreign evidence
    /// cannot consume the original response correlation.
    pub(super) fn observe_reserved_acceptance(
        &mut self,
        id: &SessionId,
        generation: u64,
        request: &str,
        response: &AgentResponse,
    ) -> bool {
        let Some(index) = self
            .state
            .sessions
            .reserved_prompts
            .iter()
            .position(|pending| {
                pending.lease.session.session == *id && pending.receipt.as_deref() == Some(request)
            })
        else {
            return true;
        };
        let pending = &self.state.sessions.reserved_prompts[index];
        if generation != pending.lease.generation
            || !self.reserved_attachment_current(pending)
            || response.command != Some(SessionOperation::Prompt)
            || (response.success && !matches!(response.payload, ResponsePayload::Prompt { .. }))
        {
            return false;
        }
        // Validate even a late response before allowing generic consumption.
        // It can settle native bookkeeping, never rewrite a terminal observer.
        let eligible = self.reserved_owner_current(pending);
        let original = self.state.sessions.reserved_prompts.remove(index);
        let result = if Instant::now() >= original.deadline || !eligible {
            Err(unknown(
                "original reserved native acceptance is no longer eligible",
            ))
        } else if response.success {
            match original.recording {
                Some(recording) => Ok(ReservedPromptAccepted {
                    armed: original.armed,
                    lease: original.lease,
                    opening_incarnation: original.incarnation,
                    request_id: request.to_owned(),
                    recording,
                }),
                None => Err(unknown("original native recording custody is missing")),
            }
        } else {
            Err(BackendError::new(
                ErrorCode::Rejected,
                response
                    .error
                    .as_deref()
                    .unwrap_or("native reserved prompt rejected"),
            ))
        };
        if let Some(completion) = original.completion {
            let _ = completion.send(result);
        }
        true
    }

    #[cfg(test)]
    pub(super) fn expire_reserved_intake_for_test(&mut self) {
        // A bounded test-only clock seam; production admission and dispatch use
        // their real monotonic deadlines and expose no reset/replay operation.
        let queued: Vec<_> = self.reserved_rx.0.try_iter().collect();
        for mut intake in queued {
            intake.deadline = Instant::now();
            self.inner
                .reserved_ingress
                .queue
                .try_send(intake)
                .unwrap_or_else(|_| {
                    panic!("test-only intake requeue must retain its original seat")
                });
        }
        for pending in &mut self.state.sessions.reserved_prompts {
            pending.deadline = Instant::now();
        }
        for starting in &mut self.state.sessions.reserved_starts {
            starting.expire_for_test();
        }
    }

    pub(super) fn retire_reserved_intake(&mut self) {
        for _ in 0..CAPACITY {
            let Ok(intake) = self.reserved_rx.0.try_recv() else {
                break;
            };
            let _ = intake.completion.send(Err(lifecycle::closed()));
        }
        self.retire_reserved_startups();
        for pending in self.state.sessions.reserved_prompts.drain(..) {
            self.state
                .services
                .runtime
                .withdraw_reserved_prompt(&pending.lease.session.session);
            let Some(completion) = pending.completion else {
                continue;
            };
            let _ = completion.send(Err(unknown(
                "backend retired before original native acceptance",
            )));
        }
    }
}

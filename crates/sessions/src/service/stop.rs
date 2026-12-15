//! Exact-generation stop scheduling, acknowledgement and release custody.

#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    sync::{Arc, TryLockError},
    time::{Duration, Instant},
};

#[cfg(any(test, feature = "test-support"))]
use octarium_api::identity::RuntimeLease;
use octarium_api::{BackendError, ErrorCode};

#[cfg(any(test, feature = "test-support"))]
use super::TestStopObservation;
use super::{
    CaptureAttemptError, ConnectionLifecycle, LIFECYCLE_QUOTA, ProducerResult, ReleaseCapture,
    ReleaseOwnership, RetiringStart, RuntimeAdapter, RuntimeOwnership, RuntimeService,
    STOP_TIMEOUT, StopDelivery, StopOperation, WorkerJob,
};
use crate::{
    domain::SessionId,
    runtime::{RuntimeStatus, RuntimeStopOutcome},
};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    pub fn release_capture(&self, id: &SessionId) -> Result<ReleaseCapture, BackendError> {
        self.try_release_capture(id).map_err(|error| match error {
            CaptureAttemptError::MutexWouldBlock => {
                BackendError::new(ErrorCode::Busy, "runtime ownership is contended")
            }
            CaptureAttemptError::Draining { .. } => BackendError::new(
                ErrorCode::Stopping,
                "runtime exit is draining terminal events",
            ),
            CaptureAttemptError::Refused(error) => error,
        })
    }

    pub fn classify_ownership(
        &self,
        id: &SessionId,
    ) -> Result<(RuntimeOwnership, RuntimeStatus), CaptureAttemptError> {
        let owned = self.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "runtime authority is not retained")
        })?;
        let (status, adapter_pending_exit) = match self.runtime.try_lock() {
            Ok(runtime) => {
                let status = runtime.status(id);
                let pending = owned
                    .generation
                    .is_some_and(|generation| runtime.has_pending_exit(id, generation));
                (status, pending)
            }
            Err(TryLockError::WouldBlock) => {
                return Err(CaptureAttemptError::MutexWouldBlock);
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "runtime supervisor lock is poisoned",
                )
                .into());
            }
        };
        let ownership = match (owned.generation, status) {
            (Some(expected), RuntimeStatus::Running { generation }) if expected == generation => {
                RuntimeOwnership::Attached(expected)
            }
            (Some(expected), RuntimeStatus::Stopping { generation }) if expected == generation => {
                if !self.release_in_flight(id)
                    && (self.has_pending_exit_for(id, expected) || adapter_pending_exit)
                {
                    RuntimeOwnership::Draining(expected)
                } else {
                    RuntimeOwnership::Attached(expected)
                }
            }
            (Some(expected), RuntimeStatus::NotRunning) => {
                if self.has_pending_exit_for(id, expected)
                    || adapter_pending_exit
                    || self.poll_in_flight
                {
                    RuntimeOwnership::Draining(expected)
                } else {
                    RuntimeOwnership::Uncertain(expected)
                }
            }
            (
                Some(expected),
                RuntimeStatus::Running { generation } | RuntimeStatus::Stopping { generation },
            ) => RuntimeOwnership::Replaced {
                expected,
                actual: generation,
            },
            (None, RuntimeStatus::NotRunning) => RuntimeOwnership::Detached,
            (None, _) => RuntimeOwnership::Starting,
        };
        Ok((ownership, status))
    }

    pub fn draining_generation(&self, id: &SessionId) -> Option<u64> {
        match self.classify_ownership(id) {
            Ok((RuntimeOwnership::Draining(generation), _)) => Some(generation),
            _ => None,
        }
    }

    /// Record why an explicit stop or close is terminating the current generation.
    pub fn note_stop_intent(
        &mut self,
        id: &SessionId,
        reason: octarium_agent_protocol::ExitReason,
    ) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.pending_exit_reason = Some(reason);
        }
    }

    pub fn last_exit_reason(&self, id: &SessionId) -> Option<octarium_agent_protocol::ExitReason> {
        self.sessions.get(id)?.last_exit_reason
    }

    pub fn negotiated_recovery(
        &self,
        id: &SessionId,
    ) -> Option<octarium_agent_protocol::SessionRecoverySupport> {
        self.sessions.get(id)?.negotiated_recovery
    }

    pub fn session_recovery_support(
        &self,
        id: &SessionId,
    ) -> Option<octarium_agent_protocol::SessionRecoverySupport> {
        self.sessions
            .get(id)
            .and_then(|owned| owned.negotiated_recovery)
            .or_else(|| {
                self.session_profile(id)
                    .map(|profile| profile.recovery_support())
            })
    }

    pub fn supports_exact_recovery(&self, id: &SessionId) -> bool {
        let Some(owned) = self.sessions.get(id) else {
            return false;
        };
        owned.native.is_some()
            && self
                .session_recovery_support(id)
                .is_some_and(|support| support.supports_exact_recovery())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_recovery_backoff(&mut self, backoff: [Duration; 3]) {
        self.recovery_backoff = backoff;
    }

    pub fn recovery_due(&self, id: &SessionId, now: Instant) -> bool {
        self.sessions.get(id).is_some_and(|owned| {
            owned.close_open
                && !self.retiring
                && owned.generation.is_none()
                && owned.host.start_token.is_none()
                && !owned.recovery_exhausted
                && owned.recovery_next_at.is_some_and(|due| now >= due)
        })
    }

    pub fn next_recovery_deadline(&self) -> Option<Instant> {
        if self.retiring {
            return None;
        }
        self.sessions
            .values()
            .filter(|owned| {
                owned.close_open
                    && owned.generation.is_none()
                    && owned.host.start_token.is_none()
                    && !owned.recovery_exhausted
            })
            .filter_map(|owned| owned.recovery_next_at)
            .min()
    }

    pub fn cancel_recovery(&mut self, id: &SessionId) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.recovery_next_at = None;
            owned.had_work_at_exit = false;
        }
    }

    pub fn reset_recovery_budget(&mut self, id: &SessionId) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.recovery_attempts = 0;
            owned.recovery_exhausted = false;
            owned.recovery_next_at = None;
        }
    }

    pub(super) fn schedule_recovery_after_failure(
        &mut self,
        id: &SessionId,
        reason: octarium_agent_protocol::ExitReason,
        had_work: bool,
    ) -> bool {
        let supports_exact = self.supports_exact_recovery(id);
        let release_in_flight = self.release_in_flight(id);
        let retiring_start = self.retiring_starts.contains_key(id);
        let retiring = self.retiring;
        let backoff = self.recovery_backoff;
        let Some(owned) = self.sessions.get_mut(id) else {
            return false;
        };
        let eligible = !retiring
            && !release_in_flight
            && !retiring_start
            && owned.close_open
            && owned.host.quarantined.is_none()
            && had_work
            && supports_exact
            && reason.allows_automatic_recovery();
        if !eligible {
            owned.recovery_next_at = None;
            owned.had_work_at_exit = false;
            return false;
        }
        if owned.recovery_attempts >= super::MAX_RECOVERY_ATTEMPTS {
            owned.recovery_exhausted = true;
            owned.recovery_next_at = None;
            owned.had_work_at_exit = false;
            return false;
        }
        let attempt = owned.recovery_attempts + 1;
        let base = backoff[owned.recovery_attempts as usize];
        let delay = recovery_delay_with_jitter(base, &id.0, owned.recovery_attempts);
        owned.had_work_at_exit = true;
        owned.recovery_next_at = Some(Instant::now() + delay);
        self.emit_runtime_lifecycle(
            &crate::instrumentation::RUNTIME_RECOVERY_STARTED,
            id,
            None,
            None,
            "recovering",
            Self::exit_reason_label(Some(reason)),
            "started",
            Some(attempt),
        );
        true
    }

    /// Derived connection lifecycle for one open session without duplicating
    /// mutex/supervisor state across modules.
    pub fn connection_lifecycle(
        &self,
        id: &SessionId,
    ) -> Result<ConnectionLifecycle, CaptureAttemptError> {
        let owned = self.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "runtime authority is not retained")
        })?;
        let (ownership, _) = self.classify_ownership(id)?;
        Ok(match ownership {
            RuntimeOwnership::Attached(g) => {
                if self.release_in_flight(id)
                    || !owned.close_open
                    || owned.host.quarantined == Some(g)
                {
                    ConnectionLifecycle::Draining(g)
                } else {
                    ConnectionLifecycle::Ready(g)
                }
            }
            RuntimeOwnership::Draining(g) => ConnectionLifecycle::Draining(g),
            RuntimeOwnership::Starting => {
                if owned.recovery_attempts > 0 {
                    ConnectionLifecycle::Recovering {
                        attempt: owned.recovery_attempts,
                    }
                } else {
                    ConnectionLifecycle::Connecting
                }
            }
            RuntimeOwnership::Uncertain(_) => {
                ConnectionLifecycle::Failed(octarium_agent_protocol::ExitReason::UnknownOutcome)
            }
            RuntimeOwnership::Replaced { .. } => {
                ConnectionLifecycle::Failed(octarium_agent_protocol::ExitReason::ProtocolFailure)
            }
            RuntimeOwnership::Detached => {
                if (owned.recovery_attempts > 0 || owned.recovery_next_at.is_some())
                    && !owned.recovery_exhausted
                {
                    ConnectionLifecycle::Recovering {
                        attempt: owned.recovery_attempts.max(1),
                    }
                } else if owned.host.start_token.is_some() {
                    ConnectionLifecycle::Connecting
                } else {
                    match owned.last_exit_reason {
                        None => ConnectionLifecycle::Dormant,
                        Some(reason) if reason.is_intentional_shutdown() => {
                            ConnectionLifecycle::Dormant
                        }
                        Some(reason)
                            if owned.recovery_exhausted || !reason.allows_automatic_recovery() =>
                        {
                            ConnectionLifecycle::Failed(reason)
                        }
                        Some(reason) => ConnectionLifecycle::Disconnected(reason),
                    }
                }
            }
        })
    }

    pub fn release_ownership(&self, id: &SessionId) -> Result<ReleaseOwnership, BackendError> {
        let owned = self.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "runtime authority is not retained")
        })?;
        Ok(ReleaseOwnership {
            open: owned.close_open,
            generation: owned.generation,
            start: owned.host.start_token,
            retiring: self.retiring_starts.get(id).copied(),
        })
    }

    pub fn try_release_capture(
        &self,
        id: &SessionId,
    ) -> Result<ReleaseCapture, CaptureAttemptError> {
        let owned = self.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "runtime authority is not retained")
        })?;
        let (ownership, status) = self.classify_ownership(id)?;
        match ownership {
            RuntimeOwnership::Attached(_) | RuntimeOwnership::Detached => {}
            RuntimeOwnership::Draining(generation) => {
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_OWNERSHIP_RECONCILED,
                    id,
                    Some(generation),
                    None,
                    "draining",
                    "ownership_reconciled",
                    "reconciled",
                    None,
                );
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_DRAIN_STARTED,
                    id,
                    Some(generation),
                    None,
                    "draining",
                    "exit_before_route",
                    "started",
                    None,
                );
                return Err(CaptureAttemptError::Draining { generation, status });
            }
            RuntimeOwnership::Replaced { expected, actual } => {
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_OWNERSHIP_REPLACED,
                    id,
                    Some(expected),
                    Some(actual),
                    "running",
                    "ownership_replaced",
                    "replaced",
                    None,
                );
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "retained generation no longer matches actual runtime ownership",
                )
                .into());
            }
            RuntimeOwnership::Uncertain(expected) => {
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_DRAIN_TIMEOUT,
                    id,
                    Some(expected),
                    None,
                    "not_running",
                    "unknown_outcome",
                    "timeout",
                    None,
                );
                return Err(BackendError::new(
                    ErrorCode::NotRunning,
                    "retained runtime disappeared without terminal exit evidence",
                )
                .into());
            }
            RuntimeOwnership::Starting => {
                return Err(BackendError::new(
                    ErrorCode::Starting,
                    "unattached startup runtime still owns this identity",
                )
                .into());
            }
        }
        Ok(ReleaseCapture {
            open: owned.close_open,
            generation: owned.generation,
            start: owned.host.start_token,
            retiring: self.retiring_starts.get(id).copied(),
            status,
        })
    }

    /// Completes a successful preflight after preparation retires unsent work.
    /// Actual runtime status stays the observed preflight status; commitment
    /// revalidates it. Do not reacquire the runtime mutex after effects begin.
    pub fn refresh_prepared_release_capture(
        &self,
        id: &SessionId,
        capture: &mut ReleaseCapture,
    ) -> Result<(), BackendError> {
        let owned = self.sessions.get(id).ok_or_else(|| {
            BackendError::new(ErrorCode::NotOpen, "runtime authority is not retained")
        })?;
        if owned.close_open != capture.open || owned.generation != capture.generation {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "runtime authority changed during preparation",
            ));
        }
        capture.start = owned.host.start_token;
        capture.retiring = self.retiring_starts.get(id).copied();
        Ok(())
    }

    pub fn release_result(
        &self,
        id: &SessionId,
        generation: u64,
    ) -> Option<Result<(), BackendError>> {
        self.stops.get(&(id.clone(), generation))?.result.clone()
    }

    /// An unsent prompt may wait for this exact automatic stop. This recognizes
    /// retained retirement ownership, not physical worker occupancy or success.
    pub fn pending_automatic_retirement(&self, id: &SessionId) -> Option<u64> {
        if self.retirement_started() {
            return None;
        }
        let owned = self.sessions.get(id)?;
        if !owned.close_open || owned.host.quarantined.is_some() {
            return None;
        }
        let generation = owned.host.idle_release_generation?;
        self.stops
            .get(&(id.clone(), generation))
            .filter(|operation| operation.result.is_none())
            .map(|_| generation)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_idle_stop_pending(&self, id: &SessionId, generation: u64) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|owned| owned.host.idle_release_generation == Some(generation))
            && self
                .stops
                .get(&(id.clone(), generation))
                .is_some_and(|operation| !operation.unsubmitted && operation.result.is_none())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_observe_stop(&self, lease: &RuntimeLease) -> Option<TestStopObservation> {
        if lease.service != self.service {
            return None;
        }
        let operation = self
            .stops
            .get(&(lease.session.session.clone(), lease.generation))?;
        if self.sessions.get(&lease.session.session)?.workspace != lease.session.workspace {
            return None;
        }
        Some(TestStopObservation {
            lease: lease.clone(),
            deadline: operation.deadline,
            submitted: !operation.unsubmitted,
            execution_stage: operation.execution.load(Ordering::SeqCst),
            result: operation.result.clone(),
            owns_generation: self.generation(&lease.session.session) == Some(lease.generation),
        })
    }

    /// Capture one original job by exact owner; ordinary polls never use this seam.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_capture_next_stop(
        &mut self,
        lease: RuntimeLease,
        sender: std::sync::mpsc::SyncSender<WorkerJob>,
    ) {
        assert_eq!(self.lease(&lease.session.session).as_ref(), Some(&lease));
        assert!(
            !self
                .stops
                .contains_key(&(lease.session.session.clone(), lease.generation))
        );
        assert!(self.test_stop_dispatch.is_none());
        self.test_stop_dispatch = Some((lease, sender));
    }

    pub fn tick_releases(&mut self, now: Instant) {
        let mut needs_poll = false;
        {
            let events = &self.events;
            let poll_batch = &self.poll_batch;
            let runtime = self.runtime.try_lock().ok();
            for ((id, generation), operation) in &mut self.stops {
                if operation.result.is_none() && operation.absent.is_some() {
                    let pending_exit = now < operation.deadline
                        && (Self::events_have_pending_exit(events, poll_batch, id, *generation)
                            || runtime
                                .as_ref()
                                .is_some_and(|rt| rt.has_pending_exit(id, *generation)));
                    if pending_exit {
                        needs_poll = true;
                    } else if let Some(error) = operation.absent.take() {
                        operation.result = Some(Err(error));
                    }
                } else if operation.result.is_none() && now >= operation.deadline {
                    operation.result = Some(Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        format!("exact stop deadline exceeded for {}", id.0),
                    )));
                }
            }
        }
        if needs_poll {
            let _ = self.request_poll();
        }
    }

    pub fn release_capacity(&self, additional: usize) -> Result<(), BackendError> {
        if self
            .stops
            .iter()
            .filter(|((id, generation), operation)| {
                operation.result.is_none() || self.generation(id) == Some(*generation)
            })
            .count()
            + additional
            > 1024
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "exact stop ownership capacity reached",
            ));
        }
        Ok(())
    }

    /// Releases ownership for exactly one generation; returns true when that
    /// generation was the attached one.
    pub fn note_exited(&mut self, id: &SessionId, generation: u64) -> bool {
        if self.generation(id) == Some(generation) {
            self.revoke_reserved_prompt(id);
        }
        if let Some((operation, lease, deadline)) = self
            .queue_owners
            .iter()
            .find(|(_, lease, _)| &lease.session.session == id && lease.generation == generation)
            .cloned()
        {
            self.detach_queue_receipts(&lease, operation, deadline);
        }
        let Some(owned) = self.sessions.get_mut(id) else {
            return false;
        };
        if owned.generation != Some(generation) {
            return false;
        }
        // A routed exact exit is terminal evidence. Disappearance from status
        // alone cannot settle a committed stop.
        if let Some(operation) = self.stops.get_mut(&(id.clone(), generation))
            && operation.result.is_none()
        {
            operation.result = Some(if Instant::now() < operation.deadline {
                Ok(())
            } else {
                Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "exit observed after release deadline",
                ))
            });
        }
        if let Some((_, gate)) = owned.queue_dispatch_gate.take() {
            gate.set_authority(None, false);
        }
        let exit_reason = owned
            .pending_exit_reason
            .take()
            .unwrap_or(octarium_agent_protocol::ExitReason::ProcessExited);
        let had_work = owned.has_active_work
            || owned.had_work_at_exit
            || owned.recovery_attempts > 0
            || owned.host.pending_prompt.is_some()
            || owned.host.pending_settings.is_some()
            || !owned.host.pending.is_empty();
        owned.generation = None;
        owned.has_active_work = false;
        if owned
            .attached_at
            .take()
            .is_some_and(|attached| attached.elapsed() >= Duration::from_secs(30))
        {
            owned.recovery_attempts = 0;
        }
        owned.last_exit_reason = Some(exit_reason);
        owned.host.idle_since = None;
        owned.host.pending.clear();
        owned.host.idle_release_generation = None;
        owned.host.abort_after_clear = None;
        owned.host.recovering_history = false;
        let reason_label = Self::exit_reason_label(Some(exit_reason));
        let recovery_attempt = owned.recovery_attempts;
        let scheduled = self.schedule_recovery_after_failure(id, exit_reason, had_work);
        let exhausted = self
            .sessions
            .get(id)
            .is_some_and(|owned| owned.recovery_exhausted);
        self.emit_runtime_lifecycle(
            &crate::instrumentation::RUNTIME_DRAIN_COMPLETED,
            id,
            Some(generation),
            Some(generation),
            "not_running",
            reason_label,
            "completed",
            None,
        );
        self.emit_runtime_lifecycle(
            &crate::instrumentation::RUNTIME_EXIT_PROJECTED,
            id,
            Some(generation),
            Some(generation),
            if scheduled {
                "recovering"
            } else {
                "disconnected"
            },
            reason_label,
            "projected",
            (recovery_attempt > 0).then_some(recovery_attempt),
        );
        if !exit_reason.is_intentional_shutdown() {
            self.emit_runtime_lifecycle(
                &crate::instrumentation::RUNTIME_CONNECTION_LOST,
                id,
                Some(generation),
                Some(generation),
                if scheduled {
                    "recovering"
                } else if exhausted || !exit_reason.allows_automatic_recovery() {
                    "failed"
                } else {
                    "disconnected"
                },
                reason_label,
                "lost",
                (recovery_attempt > 0).then_some(recovery_attempt),
            );
        }
        if exhausted {
            self.emit_runtime_lifecycle(
                &crate::instrumentation::RUNTIME_RECOVERY_FAILED,
                id,
                Some(generation),
                None,
                "failed",
                reason_label,
                "failed",
                Some(recovery_attempt),
            );
        }
        true
    }

    /// Schedules a bounded, off-thread stop of exactly one generation.
    ///
    /// Retains one operation and deadline per exact generation. Duplicate
    /// observers share that operation, including its terminal failure.
    pub fn stop_generation(&mut self, id: SessionId, generation: u64) {
        self.stop_generation_until(id, generation, Instant::now() + STOP_TIMEOUT);
    }

    pub fn stop_generation_until(&mut self, id: SessionId, generation: u64, deadline: Instant) {
        if self.generation(&id) == Some(generation) {
            self.revoke_queue_dispatch(&id);
        }
        let key = (id.clone(), generation);
        if self.stops.contains_key(&key) {
            return;
        }
        // Evict only terminal records. Pending operations keep their ownership.
        while self.stops.len() >= 1024 {
            let Some(index) = self.stop_order.iter().position(|key| {
                self.stops
                    .get(key)
                    .is_some_and(|operation| operation.result.is_some())
                    && self.generation(&key.0) != Some(key.1)
            }) else {
                return;
            };
            let retired = self.stop_order.remove(index).expect("terminal stop key");
            self.stops.remove(&retired);
        }
        self.stops.insert(
            key.clone(),
            StopOperation {
                outcome: "unknown",
                started: Instant::now(),
                logged: false,
                deadline,
                result: None,
                absent: None,
                unsubmitted: true,
                #[cfg(any(test, feature = "test-support"))]
                execution: Arc::new(AtomicU64::new(0)),
            },
        );
        self.stop_order.push_back(key);
        if !self.submit_exact_stop(id.clone(), generation) {
            self.unsubmitted_stops.push_back((id, generation));
        }
    }

    /// Retry only producer registration for an operation with no dispatched job.
    /// This queue never contains a new command or renews the captured deadline.
    pub(super) fn advance_unsubmitted_stops(&mut self, started: Instant, budget: Duration) -> bool {
        let mut changed = false;
        for count in 0..LIFECYCLE_QUOTA {
            if count > 0 && started.elapsed() >= budget {
                break;
            }
            let Some((id, generation)) = self.unsubmitted_stops.pop_front() else {
                break;
            };
            if self.submit_exact_stop(id.clone(), generation) {
                changed = true;
            } else {
                self.unsubmitted_stops.push_back((id, generation));
            }
        }
        changed
    }

    /// True means submitted or terminal; false is this ledger's WouldBlock only.
    fn submit_exact_stop(&mut self, id: SessionId, generation: u64) -> bool {
        let Some(operation) = self.stops.get_mut(&(id.clone(), generation)) else {
            return true;
        };
        if operation.result.is_some() || !operation.unsubmitted {
            operation.unsubmitted = false;
            return true;
        }
        let deadline = operation.deadline;
        if Instant::now() >= deadline {
            operation.result = Some(Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "exact stop expired before producer registration",
            )));
            operation.unsubmitted = false;
            return true;
        }
        let runtime = Arc::clone(&self.runtime);
        let tx = self.stop_tx.clone();
        let wake = self.worker_wake.clone();
        let mut producer = match self.producer() {
            Ok(producer) => producer,
            // producer() maps only this accounting mutex's WouldBlock to Busy.
            // No physical job has been registered or dispatched yet.
            Err(error) if error.code == ErrorCode::Busy => return false,
            Err(error) => {
                let operation = self.stops.get_mut(&(id, generation)).expect("owned stop");
                operation.result = Some(Err(error));
                operation.unsubmitted = false;
                return true;
            }
        };
        self.stops
            .get_mut(&(id.clone(), generation))
            .expect("owned stop")
            .unsubmitted = false;
        #[cfg(any(test, feature = "test-support"))]
        let execution = Arc::clone(&self.stops[&(id.clone(), generation)].execution);
        #[cfg(any(test, feature = "test-support"))]
        let capture = if self.test_stop_dispatch.as_ref().is_some_and(|(lease, _)| {
            lease.service == self.service
                && lease.session.session == id
                && lease.generation == generation
                && self
                    .sessions
                    .get(&id)
                    .is_some_and(|owned| owned.workspace == lease.session.workspace)
        }) {
            self.test_stop_dispatch.take().map(|(_, sender)| sender)
        } else {
            None
        };
        let job: WorkerJob = Box::new(move || {
            #[cfg(any(test, feature = "test-support"))]
            execution.store(1, Ordering::SeqCst);
            let result = match runtime.lock() {
                Ok(_) if Instant::now() >= deadline => Err(BackendError::new(
                    ErrorCode::DeadlineExceeded,
                    "stop worker missed absolute deadline",
                )),
                Ok(mut runtime) => match runtime.status(&id) {
                    RuntimeStatus::Running { generation: live }
                    | RuntimeStatus::Stopping { generation: live }
                        if live != generation =>
                    {
                        Err(BackendError::new(
                            ErrorCode::StaleGeneration,
                            "stop worker found a replacement generation",
                        ))
                    }
                    RuntimeStatus::NotRunning => Err(BackendError::new(
                        ErrorCode::NotRunning,
                        "runtime disappeared without exact terminal evidence",
                    )),
                    RuntimeStatus::Running { .. } | RuntimeStatus::Stopping { .. }
                        if Instant::now() >= deadline =>
                    {
                        Err(BackendError::new(
                            ErrorCode::DeadlineExceeded,
                            "stop worker exceeded absolute deadline before dispatch",
                        ))
                    }
                    RuntimeStatus::Running { .. } | RuntimeStatus::Stopping { .. } => {
                        let outcome =
                            runtime.stop(&id, deadline.saturating_duration_since(Instant::now()));
                        let exact = match &outcome {
                            RuntimeStopOutcome::Stopped {
                                session_id,
                                generation: actual,
                                ..
                            }
                            | RuntimeStopOutcome::Forced {
                                session_id,
                                generation: actual,
                                ..
                            }
                            | RuntimeStopOutcome::TimedOut {
                                session_id,
                                generation: actual,
                            } => session_id == &id && *actual == generation,
                            RuntimeStopOutcome::NotRunning { .. } => false,
                        };
                        let terminal = match &outcome {
                            RuntimeStopOutcome::Stopped { .. }
                            | RuntimeStopOutcome::Forced { .. } => {
                                let post = runtime.status(&id);
                                post == RuntimeStatus::NotRunning
                                    || (post == RuntimeStatus::Stopping { generation }
                                        && runtime.has_pending_exit(&id, generation))
                            }
                            RuntimeStopOutcome::TimedOut { .. } => true,
                            RuntimeStopOutcome::NotRunning { .. } => false,
                        };
                        if exact && terminal {
                            Ok(outcome)
                        } else {
                            Err(BackendError::new(
                                ErrorCode::UnknownOutcome,
                                "stop outcome is foreign, absent or lacks terminal I/O drain evidence",
                            ))
                        }
                    }
                },
                Err(_) => Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "runtime supervisor lock is poisoned",
                )),
            };
            producer.submitted = tx
                .send(ProducerResult {
                    id: producer.id,
                    value: StopDelivery {
                        id,
                        generation,
                        result,
                    },
                })
                .is_ok();
            if producer.submitted
                && let Some(wake) = &wake
            {
                wake();
            }
            drop(runtime);
            drop(producer);
            #[cfg(any(test, feature = "test-support"))]
            execution.store(2, Ordering::SeqCst);
        });
        #[cfg(any(test, feature = "test-support"))]
        if let Some(sender) = capture {
            sender
                .send(job)
                .expect("original stop receiver remains owned");
            return true;
        }
        self.workers.spawn(job);
        true
    }

    pub(super) fn receive_stop_delivery(&mut self, delivery: StopDelivery) {
        let key = (delivery.id.clone(), delivery.generation);
        let Some(operation) = self.stops.get_mut(&key) else {
            return;
        };
        if operation.result.is_some() {
            return;
        }
        if Instant::now() >= operation.deadline {
            operation.result = Some(Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "stop acknowledgement arrived after absolute deadline",
            )));
            return;
        }
        match delivery.result {
            Ok(outcome) => {
                self.apply_stop_outcome(outcome);
            }
            Err(error) if error.code == ErrorCode::NotRunning => {
                operation.outcome = "not_running";
                operation.absent = Some(error);
            }
            Err(error) => {
                operation.result = Some(Err(error));
            }
        }
    }

    /// Applies a stop acknowledgement only to the matching owned generation.
    /// Returns true when the acknowledgement matched and released ownership.
    pub fn apply_stop_outcome(&mut self, outcome: RuntimeStopOutcome) -> bool {
        self.mark_bounded_poll_ready();
        let result = self.apply_stop_outcome_inner(outcome);
        self.log_lifecycle();
        result
    }

    fn apply_stop_outcome_inner(&mut self, outcome: RuntimeStopOutcome) -> bool {
        let id = outcome.session_id().clone();
        let stop_label = match &outcome {
            RuntimeStopOutcome::Stopped { .. } => "stopped",
            RuntimeStopOutcome::Forced { .. } => "forced",
            RuntimeStopOutcome::NotRunning { .. } => "not_running",
            RuntimeStopOutcome::TimedOut { .. } => "unknown",
        };
        match outcome {
            RuntimeStopOutcome::Stopped { generation, .. }
            | RuntimeStopOutcome::Forced { generation, .. } => {
                self.detach_owned_queue(&id, Some(generation));
                let current = self.generation(&id);
                let retiring =
                    self.retiring_starts.get(&id) == Some(&RetiringStart::Stopping(generation));
                if let Some(operation) = self.stops.get_mut(&(id.clone(), generation)) {
                    if operation.result.is_some() {
                        return false;
                    }
                    if current != Some(generation) && !retiring {
                        operation.result = Some(Err(BackendError::new(
                            ErrorCode::StaleGeneration,
                            "stop acknowledgement no longer owns the captured generation",
                        )));
                        return false;
                    }
                    operation.outcome = stop_label;
                    operation.result = Some(Ok(()));
                }
                if self.retiring_starts.get(&id) == Some(&RetiringStart::Stopping(generation)) {
                    // The exact closed generation is reaped: drop the tombstone.
                    self.retiring_starts.remove(&id);
                    if self
                        .sessions
                        .get(&id)
                        .is_some_and(|owned| !owned.close_open)
                        && !self.queue_control_pending(&id)
                    {
                        self.sessions.remove(&id);
                    }
                    return true;
                }
                let Some(owned) = self.sessions.get_mut(&id) else {
                    return false;
                };
                if owned.generation != Some(generation) {
                    return false;
                }
                if let Some((_, gate)) = owned.queue_dispatch_gate.take() {
                    gate.set_authority(None, false);
                }
                owned.generation = None;
                owned.has_active_work = false;
                owned.attached_at = None;
                owned.recovery_attempts = 0;
                owned.recovery_exhausted = false;
                owned.recovery_next_at = None;
                owned.had_work_at_exit = false;
                owned.last_exit_reason = Some(
                    owned
                        .pending_exit_reason
                        .take()
                        .unwrap_or(octarium_agent_protocol::ExitReason::ExplicitStop),
                );
                owned.host.quarantined = None;
                owned.host.pending.clear();
                owned.host.idle_release_generation = None;
                owned.host.idle_since = None;
                owned.host.abort_after_clear = None;
                owned.host.recovering_history = false;
                true
            }
            RuntimeStopOutcome::TimedOut { generation, .. } => {
                if let Some(operation) = self.stops.get_mut(&(id, generation))
                    && operation.result.is_none()
                {
                    operation.result = Some(Err(BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "runtime stop timed out",
                    )));
                }
                false
            }
            RuntimeStopOutcome::NotRunning { .. } => false,
        }
    }
}

fn recovery_delay_with_jitter(base: Duration, session_id: &str, attempt: u32) -> Duration {
    if base < Duration::from_millis(500) {
        return base;
    }
    let tenth_ms = (base.as_millis() / 10).max(1) as u64;
    let mut hash = 0xcbf29ce484222325u64 ^ (attempt as u64);
    for &b in session_id.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let jitter_ms = hash % tenth_ms;
    base + Duration::from_millis(jitter_ms)
}

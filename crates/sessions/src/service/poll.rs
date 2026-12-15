//! Poll scheduling, producer accounting, burst drain, event routing and wakes.

use std::{
    sync::{Arc, PoisonError, atomic::Ordering},
    time::{Duration, Instant},
};

use octarium_api::{BackendError, ErrorCode};

use super::{
    DrainResult, EVENT_QUOTA, LIFECYCLE_QUOTA, ProducerGuard, ProducerResult, RoutedExecutionEvent,
    RuntimeAdapter, RuntimeService, SessionId,
    bounded::{BoundedPollFailure, run_bounded_poll},
    producer_lock_error,
};
use crate::runtime::{EventReadyWake, RuntimeEvent, RuntimeEventKind};

/// Result of one worker-owned poll turn. The legacy shape stays byte-identical
/// to the previous channel payload; bounded results retain the adapter's
/// envelope stream in order and carry a typed refusal when ownership cannot
/// continue.
pub(super) enum PollOutcome {
    Legacy(Vec<RuntimeEvent>),
    Bounded {
        envelopes: Vec<RuntimeEvent>,
        drained: bool,
        failure: Option<BoundedPollFailure>,
    },
    Blocked(BoundedPollFailure),
}

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_producer_sequence(&mut self, next: u64) {
        let mut state = self
            .producers
            .try_lock()
            .expect("isolated producer accounting");
        assert!(!state.broken && state.running.is_empty() && state.unclaimed.is_empty());
        assert!(next >= state.next);
        state.next = next;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_unowned_poll(&self) -> Result<(), BackendError> {
        self.poll_tx
            .send(ProducerResult {
                id: 0,
                value: (0, PollOutcome::Legacy(Vec::new())),
            })
            .map_err(|_| BackendError::new(ErrorCode::Closed, "poll result receiver closed"))
    }

    pub(super) fn producer(&self) -> Result<ProducerGuard, BackendError> {
        let mut state = self.producers.try_lock().map_err(producer_lock_error)?;
        let Some(id) = state.next.checked_add(1) else {
            state.broken = true;
            return Err(BackendError::new(
                ErrorCode::Closed,
                "runtime producer identity exhausted",
            ));
        };
        state.next = id;
        state.running.insert(id);
        state.unclaimed.insert(id);
        Ok(ProducerGuard {
            id,
            state: Arc::clone(&self.producers),
            submitted: false,
        })
    }

    pub fn retirement_producers_running(&self) -> Result<bool, BackendError> {
        Ok(!self
            .producers
            .try_lock()
            .map_err(producer_lock_error)?
            .running
            .is_empty())
    }

    pub(super) fn claim_producer(&self, id: u64) -> bool {
        let Ok(mut state) = self.producers.lock() else {
            return false;
        };
        state.unclaimed.remove(&id)
    }

    /// Installs a coalescing wake for completed workers and newly enqueued
    /// runtime events. The callback must only schedule a later service drain;
    /// it runs on a worker thread and must never touch a UI entity.
    pub fn set_worker_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.worker_wake = Some(Arc::clone(&wake));
        *self
            .event_ready_wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(wake);
        let weak_wake = Arc::downgrade(&self.event_ready_wake);
        let weak_epoch = Arc::downgrade(&self.event_wake_epoch);
        let weak_exhausted = Arc::downgrade(&self.event_wake_exhausted);
        let event_wake: EventReadyWake = Arc::new(move || {
            let (Some(slot), Some(epoch), Some(exhausted)) = (
                weak_wake.upgrade(),
                weak_epoch.upgrade(),
                weak_exhausted.upgrade(),
            ) else {
                return;
            };
            // Record an enqueue even if its capacity-one frame token is already
            // pending, so a later empty poll can schedule a replacement.
            let mut current = epoch.load(Ordering::SeqCst);
            loop {
                let Some(next) = current.checked_add(1) else {
                    exhausted.store(true, Ordering::SeqCst);
                    break;
                };
                match epoch.compare_exchange(current, next, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break,
                    Err(actual) => current = actual,
                }
            }
            let wake = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(wake) = wake {
                wake();
            }
        });
        if let Ok(mut runtime) = self.runtime.try_lock() {
            runtime.set_event_ready_wake(Some(event_wake));
            return;
        }
        // A stop or start currently holds the runtime lock. Install the wake on
        // a worker instead of stalling the caller.
        let runtime = Arc::clone(&self.runtime);
        let weak_wake = Arc::downgrade(&self.event_ready_wake);
        let Ok(mut producer) = self.producer() else {
            return;
        };
        let setup_tx = self.setup_tx.clone();
        self.workers.spawn(Box::new(move || {
            if let Ok(mut runtime) = runtime.lock() {
                if weak_wake.upgrade().is_none() {
                    runtime.set_event_ready_wake(None);
                } else {
                    runtime.set_event_ready_wake(Some(event_wake));
                }
            }
            producer.submitted = setup_tx
                .send(ProducerResult {
                    id: producer.id,
                    value: (),
                })
                .is_ok();
            drop(runtime);
            drop(producer);
        }));
    }

    /// Schedules one runtime poll on a worker.
    ///
    /// `AgentRuntimeHost::poll` can drain an arbitrarily long producer queue,
    /// so it never runs on a UI frame. Returns true when a job was scheduled,
    /// false while a poll is in flight or an event batch is still retained.
    pub fn request_poll(&mut self) -> bool {
        let maintenance_blocks = if self.bounded_poll.is_some() {
            // A bounded claim owns the following maintenance turn even after
            // its producer finished; an explicit request cannot skip it.
            self.poll_maintenance.is_some()
        } else {
            self.poll_maintenance.is_some_and(|id| {
                self.producers
                    .try_lock()
                    .map_or(true, |state| state.running.contains(&id))
            })
        };
        if maintenance_blocks {
            return false;
        }
        if self.bounded_poll.is_some() && !self.bounded_poll_ready() {
            return false;
        }
        let cleanup = self.runtime_cleanup_pending()
            || !self.queue_physical.is_empty()
            || self.event_wake_epoch.load(Ordering::SeqCst) != self.drained_event_epoch
            || self.bounded_poll_ready()
            || self.any_session_has_pending_adapter_exit()
            || self
                .sessions
                .values()
                .any(|session| !session.host.pending.is_empty());
        if (self.retiring && !cleanup)
            || self.poll_in_flight
            || !self.poll_batch.is_empty()
            || !self.events.is_empty()
        {
            return false;
        }
        let Ok(mut producer) = self.producer() else {
            return false;
        };
        self.poll_in_flight = true;
        let runtime = Arc::clone(&self.runtime);
        let tx = self.poll_tx.clone();
        let wake = self.worker_wake.clone();
        let polled_epoch = self.event_wake_epoch.load(Ordering::SeqCst);
        let poll_limits = self.bounded_poll.as_ref().map(|state| state.limits);
        if poll_limits.is_some()
            && let Some(state) = self.bounded_poll.as_mut()
        {
            // The in-flight job owns this readiness reason. A hook that arrives
            // after this point sets it again and survives the older claim.
            state.unresolved = false;
        }
        #[cfg(any(test, feature = "test-support"))]
        let after_submit = self.poll_after_submit.take();
        self.poll_executor.spawn(Box::new(move || {
            let outcome = match runtime.lock() {
                Ok(mut runtime) => match poll_limits {
                    Some(limits) => run_bounded_poll(&mut *runtime, limits),
                    None => PollOutcome::Legacy(runtime.poll()),
                },
                Err(_) => poll_limits.map_or_else(
                    || PollOutcome::Legacy(Vec::new()),
                    |_| PollOutcome::Blocked(BoundedPollFailure::RuntimePoisoned),
                ),
            };
            producer.submitted = tx
                .send(ProducerResult {
                    id: producer.id,
                    value: (polled_epoch, outcome),
                })
                .is_ok();
            #[cfg(any(test, feature = "test-support"))]
            if let Some(after_submit) = after_submit {
                after_submit();
            }
            let submitted = producer.submitted;
            let accounting = Arc::clone(&producer.state);
            drop(runtime);
            drop(producer);
            if submitted && let Some(wake) = wake {
                // Even an empty completion needs one frame: its producer token
                // may have been consumed before the result arrived.
                if let Err(panic) =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wake()))
                {
                    if let Ok(mut state) = accounting.lock() {
                        state.broken = true;
                    }
                    std::panic::resume_unwind(panic);
                }
            }
        }));
        true
    }

    /// Number of events waiting for a later drain.
    pub fn queued_events(&self) -> usize {
        self.events.len() + self.poll_batch.len()
    }

    pub fn has_pending_exit_for(&self, id: &SessionId, generation: u64) -> bool {
        Self::events_have_pending_exit(&self.events, &self.poll_batch, id, generation)
    }

    pub(super) fn events_have_pending_exit(
        events: &std::collections::VecDeque<RuntimeEvent>,
        poll_batch: &std::collections::VecDeque<RuntimeEvent>,
        id: &SessionId,
        generation: u64,
    ) -> bool {
        events.iter().chain(poll_batch.iter()).any(|event| {
            event.session_id == *id
                && event.generation == generation
                && matches!(
                    event.kind,
                    octarium_agent_protocol::AgentEvent::Exited { .. }
                )
        })
    }

    fn any_session_has_pending_adapter_exit(&self) -> bool {
        self.runtime.try_lock().is_ok_and(|runtime| {
            self.sessions.iter().any(|(id, owned)| {
                owned
                    .generation
                    .is_some_and(|generation| runtime.has_pending_exit(id, generation))
            })
        })
    }

    /// Reports whether the FIFO front still belongs to the current owned
    /// generation, without taking it. `None` means the queue is empty.
    pub fn queued_event_is_current(&self) -> Option<bool> {
        self.events
            .front()
            .map(|event| self.session_event_is_current(event))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_retained_events(&self) -> impl Iterator<Item = &RuntimeEvent> {
        self.events.iter().chain(self.poll_batch.iter())
    }

    fn session_event_is_current(&self, event: &RuntimeEvent) -> bool {
        self.sessions.get(&event.session_id).is_some_and(|owned| {
            owned.generation == Some(event.generation)
                && owned.host.quarantined != Some(event.generation)
        })
    }

    /// Claims at most one poll batch. An empty result clears in-flight. A
    /// producer notification newer than the poll's start epoch requires
    /// another poll even when this batch was empty.
    pub fn receive_poll_batch(&mut self) -> Option<bool> {
        if !self.poll_batch.is_empty() || !self.events.is_empty() {
            return None;
        }
        let Ok(result) = self.poll_rx.try_recv() else {
            return None;
        };
        if !self.claim_producer(result.id) {
            return None;
        }
        let (polled_epoch, outcome) = result.value;
        self.reset_history_scan();
        self.poll_maintenance = Some(result.id);
        self.poll_in_flight = false;
        let enqueue_since_poll = self.event_wake_epoch.load(Ordering::SeqCst) != polled_epoch;
        match outcome {
            PollOutcome::Legacy(batch) => {
                self.drained_event_epoch = polled_epoch;
                self.poll_batch = batch.into();
            }
            PollOutcome::Bounded {
                envelopes,
                drained,
                failure,
            } => {
                // The worker returns the adapter's envelope stream whole; only
                // this receiver moves it, and an invalid drain proof never
                // advances the drained epoch. A nonempty stream still signals a
                // receipt to the next frame even when limits were violated.
                self.poll_batch = envelopes.into();
                if failure.is_none() {
                    if let Some(state) = self.bounded_poll.as_mut() {
                        state.unresolved |= !drained;
                    }
                    if drained {
                        self.drained_event_epoch = polled_epoch;
                    }
                } else if let Some(state) = self.bounded_poll.as_mut() {
                    state.failure = failure;
                    state.unresolved = true;
                }
            }
            PollOutcome::Blocked(failure) => {
                if let Some(state) = self.bounded_poll.as_mut() {
                    state.failure = Some(failure);
                    state.unresolved = true;
                }
            }
        }
        Some(enqueue_since_poll)
    }

    /// Lifecycle completions get their own quota before event intake so a long
    /// poll batch cannot delay a matching stop/start acknowledgement.
    pub fn receive_lifecycle(&mut self, budget: Duration) -> bool {
        let started = Instant::now();
        let mut ready = self.receive_reserved_dispatches();
        ready |= self.advance_unsubmitted_stops(started, budget);
        while let Ok(result) = self.setup_rx.try_recv() {
            self.claim_producer(result.id);
        }
        while self.deferred_stops.len() <= LIFECYCLE_QUOTA {
            let Ok(outcome) = self.stop_rx.try_recv() else {
                break;
            };
            if self.claim_producer(outcome.id) {
                self.deferred_stops.push_back(outcome.value);
            }
        }
        while self.deferred_starts.len() <= LIFECYCLE_QUOTA {
            let Ok(outcome) = self.start_rx.try_recv() else {
                break;
            };
            if self.claim_producer(outcome.id) {
                self.deferred_starts.push_back(outcome.value);
            }
        }
        for count in 0..LIFECYCLE_QUOTA {
            if count > 0 && started.elapsed() >= budget {
                break;
            }
            let Some(outcome) = self.deferred_stops.pop_front() else {
                break;
            };
            ready = true;
            self.receive_stop_delivery(outcome);
        }
        for count in 0..LIFECYCLE_QUOTA {
            if count > 0 && started.elapsed() >= budget {
                break;
            }
            let Some(outcome) = self.deferred_starts.pop_front() else {
                break;
            };
            ready = true;
            if let Some(attempt) = self
                .sessions
                .get_mut(&outcome.outcome.session_id)
                .and_then(|owned| owned.start_attempt.as_mut())
                && attempt.worker_token == Some(outcome.outcome.token)
                && attempt.terminal.is_none()
            {
                attempt.phase = outcome.phase;
                attempt.reason = outcome.reason;
            }
            if let Some(reason) = outcome.exit_reason
                && let Some(owned) = self.sessions.get_mut(&outcome.outcome.session_id)
                && owned.host.start_token == Some(outcome.outcome.token)
            {
                owned.pending_exit_reason = Some(reason);
            }
            self.apply_start_outcome(outcome.outcome);
        }
        if ready {
            self.mark_bounded_poll_ready();
        }
        ready
    }

    /// Drains one bounded window: lifecycle completions, then one poll batch,
    /// then a bounded move of that batch into the projection queue.
    ///
    /// `processed` is how many events moved into the projection queue this call;
    /// `deferred` is how much remains in the retained poll batch. The client
    /// reads the queue with [`RuntimeService::take_events`].
    pub fn drain(&mut self, budget: Duration) -> DrainResult {
        self.log_diagnostic_snapshot();
        let result = self.drain_with_clock(budget, Instant::now);
        self.log_lifecycle();
        result
    }

    // Keep the budget at the intake owner; callers cannot control its clock.
    pub(super) fn drain_with_clock(
        &mut self,
        budget: Duration,
        mut now: impl FnMut() -> Instant,
    ) -> DrainResult {
        let started = now();
        let lifecycle_ready = self.receive_lifecycle(budget);
        let received_poll = self.receive_poll_batch();
        // One nonempty batch per receipt, captured before the quota moves any
        // event out of it.
        let received_events = received_poll.is_some() && !self.poll_batch.is_empty();
        let mut moved = 0;
        while self.dispatch_jobs.is_empty() && moved < EVENT_QUOTA && !self.poll_batch.is_empty() {
            if moved > 0 && now().duration_since(started) >= budget {
                break;
            }
            self.events
                .push_back(self.poll_batch.pop_front().expect("non-empty above"));
            moved += 1;
        }
        let mut bounded_frame = false;
        if self.bounded_poll.is_some() {
            if self.queued_events() == 0 && self.poll_maintenance.is_some() {
                // This whole call is the maintenance turn: settle the producer
                // token but never schedule another job from it.
                if self.poll_maintenance.is_some_and(|id| {
                    self.producers
                        .try_lock()
                        .is_ok_and(|state| !state.running.contains(&id))
                }) {
                    self.poll_maintenance = None;
                }
                bounded_frame = self.poll_maintenance.is_some()
                    || (!self.poll_in_flight && self.bounded_poll_ready());
            } else if self.queued_events() == 0 && self.bounded_poll_ready() {
                self.request_poll();
            }
        } else {
            let maintenance = self.queued_events() == 0
                && self.poll_maintenance.is_some()
                && self.event_wake_epoch.load(Ordering::SeqCst) == self.drained_event_epoch;
            if maintenance {
                if self.poll_maintenance.is_some_and(|id| {
                    self.producers
                        .try_lock()
                        .is_ok_and(|state| !state.running.contains(&id))
                }) {
                    self.poll_maintenance = None;
                }
            } else if self.queued_events() == 0 && (received_poll != Some(false) || moved > 0) {
                // Poll only once the queue is drained, so a slow budget applies
                // backpressure to the runtime instead of growing this queue.
                self.request_poll();
            }
        }
        let deferred = self.poll_batch.len();
        let maintenance_frame = if self.bounded_poll.is_some() {
            bounded_frame
        } else {
            self.poll_maintenance.is_some()
        };
        DrainResult {
            processed: moved,
            deferred,
            received_events,
            poll_scheduled: self.poll_in_flight,
            needs_frame: deferred > 0
                || maintenance_frame
                || !self.dispatch_jobs.is_empty()
                || self.runtime_cleanup_pending()
                || lifecycle_ready
                || !self.deferred_stops.is_empty()
                || !self.deferred_starts.is_empty()
                || (received_poll.is_some() && moved > 0),
        }
    }

    /// Reports whether queued events must wait for reserved dispatch results
    /// to be registered by the lifecycle consumer.
    pub fn event_dequeue_blocked(&self) -> bool {
        !self.dispatch_jobs.is_empty()
    }

    /// Borrows the queued front event for local admission and takes it only
    /// after `admit` returns `Ok`.
    ///
    /// An empty or dispatch-blocked queue returns `Ok(None)` without invoking
    /// `admit`. On `Err` the
    /// exact original front envelope and every suffix event remain owned by
    /// this FIFO: no pop, reinsert, routing, trace, accounting or queue
    /// mutation occurs. A panicking callback likewise leaves the event and
    /// suffix in place because the front is popped only after it returns.
    ///
    /// The admitted event must be routed before attempting the next event so
    /// the resource observes serial state; this local borrowed check is not a
    /// transactional callback and retains no separate queue, clone or held
    /// rejected event. Existing nonempty events still suppress a new poll and
    /// hold the idle, retirement and consumer gates. Any other side effect of
    /// `admit` is caller-owned; the contract preflight is read-only.
    pub fn try_take_event<E>(
        &mut self,
        admit: impl FnOnce(&RuntimeEvent) -> Result<(), E>,
    ) -> Result<Option<RuntimeEvent>, E> {
        if self.event_dequeue_blocked() {
            return Ok(None);
        }
        let Some(front) = self.events.front() else {
            return Ok(None);
        };
        admit(front)?;
        self.reset_history_scan();
        Ok(self.events.pop_front())
    }

    /// After a front refusal, admit only an already-owned, correlated history
    /// response whose session has no earlier envelope in either queue. The
    /// same-session rule includes old generations and lifecycle events. Scanning
    /// neither polls the producer nor consumes a pending command.
    pub fn take_independent_history_response(
        &mut self,
        now: Instant,
        budget: &mut usize,
        mut source_matches: impl FnMut(&RuntimeEvent, &str) -> bool,
    ) -> Option<RuntimeEvent> {
        if self.retiring || self.events.is_empty() {
            return None;
        }
        while *budget > 0 {
            let index = self.history_scan_prefix;
            let event = if index < self.events.len() {
                self.events.get(index)
            } else {
                self.poll_batch.get(index - self.events.len())
            }?;
            *budget -= 1;
            let request = match &event.kind {
                RuntimeEventKind::Response(reply) => reply.id.as_deref(),
                _ => None,
            };
            let eligible = index != 0
                && !self.history_scan_lanes.contains(&event.session_id)
                && request.is_some_and(|request| {
                    event.is_history_response(&event.session_id, event.generation, request)
                        && self.session_event_is_current(event)
                        && self.extension_lifecycle_open(&event.session_id)
                        && self.sessions[&event.session_id]
                            .host
                            .pending
                            .get(request)
                            .is_some_and(|pending| {
                                pending.kind == "get_entries" && now < pending.deadline
                            })
                        && source_matches(event, request)
                });
            if eligible {
                // The scanned prefix did not include this envelope, so its
                // proof stays valid after removing the first unscanned item.
                return if index < self.events.len() {
                    self.events.remove(index)
                } else {
                    self.poll_batch.remove(index - self.events.len())
                };
            }
            self.history_scan_lanes.insert(event.session_id.clone());
            self.history_scan_prefix += 1;
        }
        None
    }

    fn reset_history_scan(&mut self) {
        self.history_scan_prefix = 0;
        self.history_scan_lanes.clear();
    }

    /// Try one exact provider receipt while an unrelated event is retained.
    /// No ordinary polling or additional batch is admitted under pressure.
    pub fn probe_independent_history_response(
        &mut self,
        session: &crate::domain::SessionId,
        generation: u64,
        request: &str,
        now: Instant,
    ) -> Option<RuntimeEvent> {
        let owned = self.sessions.get(session)?;
        if self.retiring
            || self.poll_in_flight
            || self.events.front()?.session_id == *session
            || owned.generation != Some(generation)
            || owned.host.quarantined == Some(generation)
            || !self.extension_lifecycle_open(session)
            || !owned
                .host
                .pending
                .get(request)
                .is_some_and(|pending| pending.kind == "get_entries" && now < pending.deadline)
        {
            return None;
        }
        if self.history_scan_prefix != self.queued_events()
            || self.history_scan_lanes.contains(session)
        {
            return None;
        }
        self.runtime
            .try_lock()
            .ok()?
            .take_history_response(session, generation, request)
    }

    /// Takes every queued event for the caller to route through
    /// [`RuntimeService::route_event`].
    pub fn take_events(&mut self) -> Vec<RuntimeEvent> {
        if self.event_dequeue_blocked() {
            return Vec::new();
        }
        self.reset_history_scan();
        self.events.drain(..).collect()
    }

    /// Routes one drained event to the owning session, folding an exit into the
    /// service so ownership for that generation is released exactly once.
    pub fn route_event(&mut self, event: RuntimeEvent) -> RoutedExecutionEvent {
        let logger = self.logger.clone();
        let rejected = || {
            event.observation.trace(
                logger.as_ref(),
                &event.session_id.0,
                event.generation,
                "service",
                "rejected",
                ("unknown", "unknown"),
            )
        };
        if let RuntimeEventKind::Exited { code } = event.kind {
            let expected = self.generation(&event.session_id);
            let reason = self
                .sessions
                .get(&event.session_id)
                .and_then(|owned| owned.pending_exit_reason)
                .or(Some(octarium_agent_protocol::ExitReason::ProcessExited));
            self.emit_runtime_lifecycle(
                &crate::instrumentation::RUNTIME_EXIT_OBSERVED,
                &event.session_id,
                expected,
                Some(event.generation),
                "not_running",
                Self::exit_reason_label(reason),
                "observed",
                None,
            );
            if self.note_exited(&event.session_id, event.generation) {
                return RoutedExecutionEvent::Released {
                    observation: event.observation,
                    code,
                    session_id: event.session_id,
                    generation: event.generation,
                };
            }
            rejected();
            return RoutedExecutionEvent::Rejected;
        }
        if !self.session_event_is_current(&event) {
            rejected();
            return RoutedExecutionEvent::Rejected;
        }
        if let crate::runtime::RuntimeEventKind::Diagnostic(
            octarium_agent_protocol::AgentDiagnostic::Advisory { code, .. },
        ) = &event.kind
            && let Some(owned) = self.sessions.get_mut(&event.session_id)
        {
            let diagnosed = match code.as_str() {
                "acp_connection_closed" => {
                    Some(octarium_agent_protocol::ExitReason::TransportClosed)
                }
                "acp_backpressure_exceeded" => {
                    Some(octarium_agent_protocol::ExitReason::BackpressureExceeded)
                }
                "acp_projection_refused" | "acp_command_inventory_refused" => {
                    Some(octarium_agent_protocol::ExitReason::ProtocolFailure)
                }
                "acp_auth_required" => {
                    Some(octarium_agent_protocol::ExitReason::AuthenticationRequired)
                }
                "acp_permission_lost" => Some(octarium_agent_protocol::ExitReason::PermissionLost),
                _ => None,
            };
            if let Some(reason) = diagnosed
                && !owned
                    .pending_exit_reason
                    .is_some_and(octarium_agent_protocol::ExitReason::is_intentional_shutdown)
            {
                owned.pending_exit_reason = Some(reason);
            }
            if diagnosed == Some(octarium_agent_protocol::ExitReason::BackpressureExceeded) {
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_BACKPRESSURE_EXCEEDED,
                    &event.session_id,
                    Some(event.generation),
                    Some(event.generation),
                    "draining",
                    "backpressure_exceeded",
                    "exceeded",
                    None,
                );
            }
        }
        RoutedExecutionEvent::Delivered(Box::new(event))
    }
}

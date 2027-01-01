//! Atomic admission fence and bounded terminal outcome handoff.
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, TryLockError},
};

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    BackendError, ErrorCode, Query, QueryResult,
    identity::{RequestId, ServiceId},
    requests::{RequestPhase, RequestQueue, RequestReceiver, RequestSequence, RetainedOutcome},
};

use crate::{
    OUTCOME_CAPACITY,
    backend::{LocalBackend, LocalBackendWorker, QueryRequest},
};

pub(in crate::backend) fn closed() -> BackendError {
    BackendError::new(ErrorCode::Closed, "backend admission is retired")
}
pub(in crate::backend) fn lock_error<T>(error: TryLockError<T>) -> BackendError {
    match error {
        TryLockError::WouldBlock => BackendError::new(ErrorCode::Busy, "backend admission is busy"),
        TryLockError::Poisoned(_) => {
            BackendError::new(ErrorCode::WorkerFailed, "backend admission is poisoned")
        }
    }
}
pub(in crate::backend) struct Admission {
    pub(in crate::backend) retiring: bool,
    pub(in crate::backend) retired: bool,
    outcomes: HashMap<RequestId, RetainedOutcome>,
    order: VecDeque<RequestId>,
    immediate: RequestQueue<Query, QueryResult>,
    receiver: RequestReceiver<Query, QueryResult>,
}
impl Admission {
    pub(in crate::backend) fn new(sequence: RequestSequence) -> Self {
        let (immediate, receiver) =
            RequestQueue::bounded_with_sequence(sequence, NonZeroUsize::MIN);
        Self {
            retiring: false,
            retired: false,
            outcomes: HashMap::new(),
            order: VecDeque::new(),
            immediate,
            receiver,
        }
    }
    pub(in crate::backend) fn require_active(&self) -> Result<(), BackendError> {
        if self.retiring { Err(closed()) } else { Ok(()) }
    }
    pub(in crate::backend) fn query(
        &mut self,
        query: Query,
        service: &ServiceId,
    ) -> Result<QueryRequest, BackendError> {
        let Query::RequestOutcome { request } = &query else {
            return Err(closed());
        };
        service.validate_request(request)?;
        let outcome = self
            .outcomes
            .get(request)
            .cloned()
            .unwrap_or(RetainedOutcome::Expired);
        let (handle, _) = self.immediate.admit(query)?;
        let admitted = self.receiver.try_recv().map_err(|_| {
            BackendError::new(
                ErrorCode::WorkerFailed,
                "retired outcome queue lost admission",
            )
        })?;
        admitted.completion.begin_execution()?;
        let result = QueryResult::RequestOutcome(outcome);
        admitted.completion.complete(Ok(result.clone()))?;
        self.outcomes.insert(
            handle.id().clone(),
            RetainedOutcome::Query(Ok(Box::new(result))),
        );
        self.order.push_back(handle.id().clone());
        while self.order.len() > OUTCOME_CAPACITY {
            if let Some(id) = self.order.pop_front() {
                self.outcomes.remove(&id);
            }
        }
        Ok(handle)
    }
}
impl LocalBackend {
    pub fn begin_retirement(&self) -> Result<(), BackendError> {
        self.inner
            .admission
            .try_lock()
            .map_err(lock_error)?
            .retiring = true;
        Ok(())
    }
}
impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub fn begin_retirement(&mut self) {
        self.state.services.runtime.begin_retirement();
        self.retire_reserved_intake();
        self.cancel_all_session_naming();
        self.retire_inspections();
        self.retire_runtime_intents();
        self.retire_native_commands();
        self.retire_renames();
        self.retire_permission_decisions();
        self.retire_command_discoveries();
        self.retire_history_previews();
        self.resolve_all_session_notifications(
            morino_domain::notification::NotificationResolution::SessionReleased,
        );
    }
    /// The fence and all original completion phases are checked together.
    /// Pending semantic work keeps the worker alive under the host deadline.
    pub fn finish_retirement(&mut self) -> Result<bool, BackendError> {
        let inner = Arc::clone(&self.inner);
        let mut admission = inner.admission.try_lock().map_err(lock_error)?;
        if !admission.retiring {
            return Ok(false);
        }
        if admission.retired {
            return Ok(true);
        }
        // Close the last admission/drain race, including an already-cancelled
        // request still physically in a receiver queue.
        self.retire_history_previews();
        self.retire_reserved_intake();
        self.run_once();
        self.retire_inspections();
        self.retire_history_previews();
        self.retire_runtime_intents();
        self.retire_native_commands();
        self.retire_renames();
        self.retire_permission_decisions();
        self.retire_command_discoveries();
        self.prune_history_pages(true);
        let opening_running = self.state.sessions.opening.retirement_producers_running();
        let runtime_running = self.state.services.runtime.retirement_producers_running();
        if matches!(opening_running, Ok(true)) || matches!(runtime_running, Ok(true)) {
            return Ok(false);
        }
        for observed in [&opening_running, &runtime_running] {
            if let Err(error) = observed
                && error.code == ErrorCode::Busy
            {
                return Err(error.clone());
            }
        }
        opening_running?;
        runtime_running?;
        let opening_ready = self.state.sessions.opening.retirement_ready();
        if self.state.queue.queue_reconciliation.has_retained_work() {
            return Ok(false);
        }
        let runtime_ready = self.state.services.runtime.retirement_ready();
        let opening_ready = opening_ready?;
        let runtime_ready = runtime_ready?;
        if !opening_ready || !runtime_ready || !self.state.history.pages.retirement_ready()? {
            return Ok(false);
        }
        let mut commands = self
            .inner
            .command_completions
            .try_lock()
            .map_err(lock_error)?;
        let mut queries = self
            .inner
            .query_completions
            .try_lock()
            .map_err(lock_error)?;
        for completion in commands.values() {
            if completion.phase()? != RequestPhase::Completed {
                return Ok(false);
            }
        }
        for completion in queries.active.values() {
            if completion.phase()? != RequestPhase::Completed {
                return Ok(false);
            }
        }
        for (id, resource) in &self.state.sessions.sessions {
            if resource.settings.operation.is_some() || self.state.services.runtime.is_starting(id)
            {
                return Ok(false);
            }
        }
        // Transfer only the bounded recovery window.
        for id in &self.state.outcomes.order {
            if let Some(outcome) = self.state.outcomes.get(id) {
                admission.outcomes.insert(id.clone(), outcome.clone());
                admission.order.push_back(id.clone());
            }
        }
        // Cancelled-before-execution remains available through the original
        // handle, matching the existing Expired lookup behavior.
        commands.retain(|id, _| admission.outcomes.contains_key(id));
        queries.reclaim();
        drop(commands);
        drop(queries);
        let runtime_history_ids: Vec<_> = self.state.sessions.sessions.keys().cloned().collect();
        for id in runtime_history_ids {
            self.schedule_durable_history_save_including_pending(&id);
        }
        self.state
            .history
            .durable_writer
            .flush_all(std::time::Duration::from_millis(500));
        self.state.history.pages = Default::default();
        admission.retired = true;
        drop(admission);
        self.inner.summaries.close()?;
        self.inner.hub.close()?;
        Ok(true)
    }
}

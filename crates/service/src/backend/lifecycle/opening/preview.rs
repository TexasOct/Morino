//! History preview workers: admission, custody and settlement of captured-source previews.
//!
//! Previews are producer-owned; a fenced completion is required before a result is observed, and
//! retirement drains them without replaying work.

use std::{
    path::PathBuf,
    sync::{Arc, TryLockError},
    time::Duration,
};

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    BackendError, ErrorCode, QueryResult, RequestId, RequestPoll,
    identity::SessionKey,
    requests::{RequestPhase, RetainedOutcome},
};
use morino_logging::LogContext;
use morino_telemetry::HISTORY_PAGE_READ;

use super::{OpeningResult, Outcome, PreviewPending, session_error};
use crate::{
    OUTCOME_CAPACITY, REQUEST_CAPACITY,
    backend::{LocalBackendWorker, QueryCompletion, history::pages::history_authority_cause},
};

pub(in crate::backend) fn retain_query_outcome(
    result: &Result<QueryResult, BackendError>,
) -> RetainedOutcome {
    match result {
        Ok(
            QueryResult::SessionHistoryPage(_)
            | QueryResult::SessionHistoryPreview(_)
            | QueryResult::History(_)
            | QueryResult::WorkspaceFiles(_),
        ) => RetainedOutcome::TransientCompleted,
        Ok(other) => RetainedOutcome::Query(Ok(Box::new(other.clone()))),
        Err(error) => RetainedOutcome::Query(Err(error.clone())),
    }
}

fn history_outcome(result: Result<QueryResult, BackendError>) -> RetainedOutcome {
    retain_query_outcome(&result)
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn admit_history_preview(
        &mut self,
        key: SessionKey,
        source: PathBuf,
        completion: QueryCompletion,
    ) -> Result<(), BackendError> {
        self.validate_session(&key)?;
        if self.state.services.runtime.retirement_started()
            || self
                .inner
                .admission
                .try_lock()
                .map_err(crate::backend::lifecycle::retirement::lock_error)?
                .retiring
        {
            return Err(crate::backend::lifecycle::retirement::closed());
        }
        if !self.inner.identity.capabilities.sessions {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "sessions capability is unavailable",
            ));
        }
        self.ensure_opening_workspace(&key.workspace)?;
        if self.state.sessions.opening.previews.len() >= REQUEST_CAPACITY {
            return Err(BackendError::new(
                ErrorCode::QueueFull,
                "history preview capacity exhausted",
            ));
        }
        let root = self.workspace_root(&key.workspace)?;
        let session_root = self
            .state
            .services
            .runtime
            .session_storage_root(&key.session, &root)
            .map_err(|error| session_error(&key, ErrorCode::Unsupported, error.to_string()))?;
        let policy = self.state.services.runtime.history_preview_policy();
        let catalog = self
            .state
            .services
            .runtime
            .session_catalog(&key.session)
            .map_err(|error| {
                let code = if matches!(
                    error,
                    morino_agent_protocol::AgentCatalogError::RegistryBusy
                ) {
                    ErrorCode::Busy
                } else {
                    ErrorCode::Unsupported
                };
                session_error(&key, code, error.to_string())
            })?;
        let mut producer = self.state.sessions.opening.producer()?;
        let token = producer.id;
        producer.preview_failure = Some(self.state.sessions.opening.tx.clone());
        self.state.retain(
            completion.id().clone(),
            RetainedOutcome::Pending(RequestPhase::Executing),
        );
        self.state.sessions.opening.previews.insert(
            token,
            PreviewPending {
                key: key.clone(),
                page_fence: None,
                exact_history: false,
                pin: None,
                completion,
                result: None,
            },
        );
        let tx = self.state.sessions.opening.tx.clone();
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = crate::backend::history::read_preview(
                    key,
                    source,
                    session_root,
                    root,
                    catalog,
                    policy,
                );
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::Preview(token, result),
                    })
                    .is_ok();
                drop(producer);
            }));
        Ok(())
    }

    pub(in crate::backend) fn retire_history_previews(&mut self) {
        self.state.sessions.opening.preview_retired = true;
        for pending in self.state.sessions.opening.previews.values_mut() {
            pending.result = Some(Err(crate::backend::lifecycle::retirement::closed()));
        }
        self.settle_history_previews();
    }

    pub(in crate::backend) fn settle_history_previews(&mut self) {
        if let Err(TryLockError::Poisoned(_)) = self.state.sessions.opening.producers.try_lock() {
            for pending in self.state.sessions.opening.previews.values_mut() {
                if pending.result.is_none() {
                    pending.result = Some(Err(BackendError::new(
                        ErrorCode::WorkerFailed,
                        "history preview producer did not deliver a result",
                    )));
                }
            }
        }
        if self.state.services.runtime.retirement_started()
            || self.state.sessions.opening.preview_retired
        {
            for pending in self.state.sessions.opening.previews.values_mut() {
                pending.result = Some(Err(crate::backend::lifecycle::retirement::closed()));
            }
        }
        let ids: Vec<_> = self
            .state
            .sessions
            .opening
            .previews
            .keys()
            .copied()
            .collect();
        for token in ids {
            let pending = &self.state.sessions.opening.previews[&token];
            let Some(result) = pending.result.clone() else {
                continue;
            };
            let result = self.fence_preview_result(pending, result);
            let completion = pending.completion.clone();
            let actual = match self.complete_preview_fenced(&completion, result.clone()) {
                Ok((true, written)) => written,
                Ok((false, _)) => {
                    let Ok(RequestPoll::Ready(actual)) = self.observe_preview(&completion) else {
                        let pending = self
                            .state
                            .sessions
                            .opening
                            .previews
                            .remove(&token)
                            .expect("retained preview");
                        self.state
                            .sessions
                            .opening
                            .preview_finished
                            .push_back(pending);
                        continue;
                    };
                    actual
                }
                Err(_) => {
                    let pending = self
                        .state
                        .sessions
                        .opening
                        .previews
                        .remove(&token)
                        .expect("retained preview");
                    self.state
                        .sessions
                        .opening
                        .preview_finished
                        .push_back(pending);
                    continue;
                }
            };
            let id = completion.id().clone();
            self.state.sessions.opening.previews.remove(&token);
            self.state.outcomes.remove(&id);
            self.state.retain(id, history_outcome(actual));
        }
        let finished = std::mem::take(&mut self.state.sessions.opening.preview_finished);
        for pending in finished {
            let actual = if let Some(candidate) = pending.result.clone() {
                let candidate = self.fence_preview_result(&pending, candidate);
                match self.complete_preview_fenced(&pending.completion, candidate) {
                    Ok((true, written)) => Some(written),
                    Ok((false, _)) => match self.observe_preview(&pending.completion) {
                        Ok(RequestPoll::Ready(actual)) => Some(actual),
                        _ => None,
                    },
                    Err(_) => None,
                }
            } else {
                match self.observe_preview(&pending.completion) {
                    Ok(RequestPoll::Ready(actual)) => Some(actual),
                    _ => None,
                }
            };
            if let Some(actual) = actual {
                self.state.outcomes.remove(pending.completion.id());
                self.state
                    .retain(pending.completion.id().clone(), history_outcome(actual));
            } else {
                self.state
                    .sessions
                    .opening
                    .preview_finished
                    .push_back(pending);
            }
        }
        while self.state.sessions.opening.preview_finished.len() > OUTCOME_CAPACITY {
            let pending = self
                .state
                .sessions
                .opening
                .preview_finished
                .pop_front()
                .expect("overflow");
            // Never abandon a live original receipt when the settlement backlog
            // is full. A candidate that could not pass its fence cannot succeed.
            let result = match pending.result {
                Some(Err(error)) => error,
                _ => BackendError::new(
                    ErrorCode::QueueFull,
                    "history settlement capacity exhausted",
                ),
            };
            let _ = pending.completion.complete(Err(result));
            if let Ok(RequestPoll::Ready(actual)) =
                pending.completion.handle().wait_timeout(Duration::ZERO)
            {
                self.state.outcomes.remove(pending.completion.id());
                self.state
                    .retain(pending.completion.id().clone(), history_outcome(actual));
            }
        }
    }

    fn fence_preview_result(
        &self,
        pending: &PreviewPending,
        candidate: Result<QueryResult, BackendError>,
    ) -> Result<QueryResult, BackendError> {
        // A failed page carries no data to authorize. Keep the original typed
        // cause rather than letting publication contention change whether it retries.
        if pending.page_fence.is_some() && candidate.is_err() {
            return candidate;
        }
        let validation = self
            .validate_session(&pending.key)
            .and_then(|()| self.validate_page_fence(pending.page_fence.as_ref()))
            .and_then(|()| match (&pending.pin, &candidate) {
                // Exact saved bytes belong to the revision they were read
                // from; a replaced or appended source must not publish them.
                (Some(pin), Ok(_)) if !pin.is_current() => Err(BackendError::new(
                    ErrorCode::HistoryResetRequired,
                    "saved history changed while reading; request history again",
                )),
                _ => Ok(()),
            });
        if let Err(error) = &validation
            && pending.page_fence.is_some()
            && let Some(logger) = self.state.services.runtime.logger()
        {
            logger.emit(&HISTORY_PAGE_READ, &LogContext::new(), |fields| {
                fields
                    .label("stage", "publish")
                    .label("cause", history_authority_cause(error))
                    .unsigned("backend_sequence", pending.completion.id().sequence);
            });
        }
        validation.and(candidate)
    }

    fn complete_preview_fenced(
        &mut self,
        completion: &QueryCompletion,
        candidate: Result<QueryResult, BackendError>,
    ) -> Result<(bool, Result<QueryResult, BackendError>), BackendError> {
        if self.state.sessions.opening.preview_retired
            || self.state.services.runtime.retirement_started()
        {
            let written = Err(crate::backend::lifecycle::retirement::closed());
            return self.write_preview(completion, written);
        }
        let inner = Arc::clone(&self.inner);
        let guard = match inner.admission.try_lock() {
            Ok(guard) => guard,
            Err(error) => {
                let error = crate::backend::lifecycle::retirement::lock_error(error);
                if error.code == ErrorCode::Busy {
                    return Err(error);
                }
                self.state
                    .sessions
                    .opening
                    .preview_fatal
                    .get_or_insert(error.clone());
                return self.write_preview(completion, Err(error));
            }
        };
        if guard.retiring {
            self.state.sessions.opening.preview_retired = true;
        }
        let written = if guard.retiring {
            Err(crate::backend::lifecycle::retirement::closed())
        } else {
            candidate
        };
        self.write_preview(completion, written)
    }

    fn write_preview(
        &mut self,
        completion: &QueryCompletion,
        written: Result<QueryResult, BackendError>,
    ) -> Result<(bool, Result<QueryResult, BackendError>), BackendError> {
        match completion.complete(written.clone()) {
            Ok(changed) => Ok((changed, written)),
            Err(error) => {
                if error.code != ErrorCode::Busy {
                    self.state
                        .sessions
                        .opening
                        .preview_fatal
                        .get_or_insert(error.clone());
                }
                Err(error)
            }
        }
    }

    fn observe_preview(
        &mut self,
        completion: &QueryCompletion,
    ) -> Result<RequestPoll<QueryResult>, BackendError> {
        let observed = completion.handle().try_poll();
        if let Err(error) = &observed
            && error.code != ErrorCode::Busy
        {
            self.state
                .sessions
                .opening
                .preview_fatal
                .get_or_insert(error.clone());
        }
        observed
    }

    pub(in crate::backend) fn preview_request_outcome(
        &self,
        request: &RequestId,
    ) -> Result<Option<RetainedOutcome>, BackendError> {
        let pending = self
            .state
            .sessions
            .opening
            .previews
            .values()
            .chain(self.state.sessions.opening.preview_finished.iter())
            .find(|pending| pending.completion.id() == request);
        let Some(pending) = pending else {
            return Ok(None);
        };
        Ok(Some(match pending.completion.handle().try_poll()? {
            RequestPoll::Ready(actual) => history_outcome(actual),
            RequestPoll::Pending => RetainedOutcome::Pending(RequestPhase::Executing),
        }))
    }

    /// Preserve a winning original terminal (normally queued cancellation)
    /// without admitting execution, producing a candidate or replaying IO.
    pub(in crate::backend) fn observe_unexecuted_preview(
        &mut self,
        key: SessionKey,
        completion: QueryCompletion,
    ) {
        self.state
            .sessions
            .opening
            .preview_finished
            .push_back(PreviewPending {
                key,
                page_fence: None,
                exact_history: false,
                pin: None,
                completion,
                result: None,
            });
        self.settle_history_previews();
    }
}

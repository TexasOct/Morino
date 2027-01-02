//! Dormant saved history: one pinned source for the tail, exact reads and promotion.
use std::{
    path::Path,
    time::{Duration, Instant},
};

use morino_agent_protocol::{AgentCatalog, AgentRuntimeHost, NativeSessionRef};
use morino_api::{
    BackendError, ErrorCode, QueryResult, SessionKey,
    requests::{RequestPhase, RetainedOutcome},
    snapshots::SessionSnapshot,
};
use morino_domain::SessionId;

use super::{
    ColdHistory, ColdReadingState, LoadedHistory, OpeningResult, Outcome, PreviewPending,
    history::read_catalog_history,
};
use crate::backend::{
    LocalBackendWorker, QueryCompletion,
    history::pages::{Fence, PageAnchor, PinnedIndex, ReadJob},
};

type ColdOpen = (Fence, ReadJob);

pub(super) fn load_opening(
    indexed: Option<ColdOpen>,
    catalog: &dyn AgentCatalog,
    root: &Path,
    session: &SessionId,
    native: &NativeSessionRef,
) -> Result<LoadedHistory, BackendError> {
    if let Some((fence, job)) = indexed {
        let authority = fence.authority.as_ref().expect("history authority");
        match job.open_cold(|limits| authority.open_history_index(root, &fence.native, limits)) {
            Ok(Some((pin, window))) => {
                // Selection comes from the same pinned revision as the rows.
                let selection = window.selection.clone();
                return Ok(LoadedHistory::Cold(pin, selection, window));
            }
            Ok(None) => (),
            Err(error) => return Err(error),
        }
    }
    read_catalog_history(catalog, root, session, native)
        .map(|opening| LoadedHistory::Full(Box::new(opening)))
}

/// Promotion may race an in-flight page read on the same reader. Contention
/// is retryable; a changed source is not.
fn hydrate(pin: &PinnedIndex) -> Result<LoadedHistory, BackendError> {
    let mut attempt = 0;
    loop {
        match pin.read_exact(None) {
            Ok(batch) => return Ok(LoadedHistory::Hydrated(batch)),
            Err(error) if error.code == ErrorCode::Busy && attempt < 3 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn admit_cold_open(
        &self,
        key: &SessionKey,
        expected_native: &NativeSessionRef,
    ) -> Result<Option<ColdOpen>, BackendError> {
        let runtime = &self.state.services.runtime;
        if runtime.is_starting(&key.session)
            || runtime.generation(&key.session).is_some()
            || runtime.retirement_started()
            || !runtime
                .session_catalog(&key.session)
                .is_ok_and(|catalog| catalog.supports_history_index())
        {
            return Ok(None);
        }
        let fence = match self.page_fence(key) {
            Ok(fence) => fence,
            Err(error) if matches!(error.code, ErrorCode::Busy | ErrorCode::QueueFull) => {
                return Err(error);
            }
            Err(_) => return Ok(None),
        };
        if fence.native.locator != *expected_native
            || !fence
                .authority
                .as_ref()
                .is_some_and(|authority| authority.supports_history_index())
        {
            return Ok(None);
        }
        let job = match self.state.history.pages.admit(
            self.inner.identity.service.clone(),
            fence.clone(),
            None,
            PageAnchor::Hint(None),
            Instant::now(),
        ) {
            Ok(job) => job,
            Err(failure)
                if matches!(failure.error.code, ErrorCode::Busy | ErrorCode::QueueFull) =>
            {
                return Err(failure.error);
            }
            Err(_) => return Ok(None),
        };
        Ok(Some((fence, job)))
    }

    /// A saved source that changed under a retained pin cannot keep serving a
    /// tail window, unread counts or bookmarks. Drop it and ask for a Retry
    /// instead of letting a later read publish facts from the old revision.
    pub(in crate::backend) fn refresh_cold_sources(&mut self, now: Instant) {
        const PROBE: Duration = Duration::from_millis(250);
        if self
            .state
            .sessions
            .opening
            .cold_refresh
            .is_some_and(|last| now.saturating_duration_since(last) < PROBE)
        {
            return;
        }
        self.state.sessions.opening.cold_refresh = Some(now);
        let stale: Vec<_> = self
            .state
            .sessions
            .opening
            .sessions
            .iter()
            .filter(|(_, opening)| {
                matches!(
                    opening.reading.as_ref(),
                    Some(ColdReadingState::NativeIndex(cold)) if !cold.pin.is_current()
                )
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            let key = SessionKey {
                workspace: self.state.services.workspace.clone(),
                session: id.clone(),
            };
            let Some(opening) = self.state.sessions.opening.sessions.get_mut(&id) else {
                continue;
            };
            opening.reading = None;
            self.opening_history_refused(
                &key,
                super::session_error(
                    &key,
                    ErrorCode::ReadFailed,
                    "Saved session changed on disk; Retry to reload it",
                ),
            );
        }
    }

    pub(in crate::backend) fn cold_history(&self, session: &SessionId) -> Option<&ColdHistory> {
        match self
            .state
            .sessions
            .opening
            .sessions
            .get(session)?
            .reading
            .as_ref()?
        {
            ColdReadingState::NativeIndex(cold) => Some(cold),
            ColdReadingState::DurableWindow(_) => None,
        }
    }

    pub(in crate::backend) fn decorate_cold_reading(
        &self,
        session: &SessionId,
        snapshot: &mut SessionSnapshot,
    ) {
        let cold = self
            .state
            .sessions
            .opening
            .sessions
            .get(session)
            .and_then(|opening| opening.reading.as_ref().map(ColdReadingState::window));
        let trimmed = self
            .state
            .sessions
            .sessions
            .get(session)
            .and_then(|resource| resource.conversation().trimmed_window());
        snapshot.reading_window = match (cold, trimmed) {
            (Some(cold), Some((trimmed_items, trimmed_hidden))) => {
                Some(morino_api::snapshots::ReadingWindow {
                    timeline_start: cold.timeline_start.saturating_add(trimmed_items),
                    omitted_entries: cold.omitted_entries.saturating_add(trimmed_hidden),
                })
            }
            (Some(cold), None) => Some(cold),
            (None, Some((trimmed_items, trimmed_hidden))) => {
                Some(morino_api::snapshots::ReadingWindow {
                    timeline_start: trimmed_items,
                    omitted_entries: trimmed_hidden,
                })
            }
            (None, None) => None,
        };
    }

    /// Before starting Pi, adopt a full reducer state from the exact source
    /// this owner opened. No partial reducer state crosses the runtime gate.
    pub(in crate::backend) fn prepare_cold_runtime(
        &mut self,
        key: &SessionKey,
    ) -> Result<bool, BackendError> {
        let Some(opening) = self.state.sessions.opening.sessions.get(&key.session) else {
            return Ok(true);
        };
        // A failed saved read is not permission to start Pi on a partial
        // reducer: the runtime bootstrap would replay against a suffix.
        if let Some(error) = &opening.history_error {
            return Err(error.clone());
        }
        let Some(ColdReadingState::NativeIndex(cold)) = opening.reading.as_ref() else {
            return Ok(!opening.history_loading);
        };
        if opening.history_loading {
            return Ok(false);
        }
        self.ensure_opening_workspace(&key.workspace)?;
        let fence = self.page_fence(key)?;
        let catalog = fence.authority.expect("history authority");
        let incarnation = opening.incarnation;
        let revision = self.state.sessions.sessions[&key.session]
            .transcript_revision()
            .sources;
        let pin = cold.pin.clone();
        let mut producer = self.state.sessions.opening.producer()?;
        self.state
            .sessions
            .opening
            .sessions
            .get_mut(&key.session)
            .expect("opening")
            .history_loading = true;
        let tx = self.state.sessions.opening.tx.clone();
        let key = key.clone();
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = hydrate(&pin);
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::History(
                            key,
                            incarnation,
                            revision,
                            Box::new(result),
                            catalog,
                        ),
                    })
                    .is_ok();
                drop(producer);
            }));
        Ok(false)
    }

    pub(super) fn queue_exact_history(
        &mut self,
        key: SessionKey,
        since: Option<String>,
        completion: QueryCompletion,
    ) {
        let result = self.admit_exact_history(&key, since, completion.clone());
        if let Err(error) = result {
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
                    result: Some(Err(error)),
                });
        }
        self.settle_history_previews();
    }

    fn admit_exact_history(
        &mut self,
        key: &SessionKey,
        since: Option<String>,
        completion: QueryCompletion,
    ) -> Result<(), BackendError> {
        self.ensure_opening_workspace(&key.workspace)?;
        if self.state.services.runtime.retirement_started()
            || self.state.sessions.opening.preview_retired
            || self
                .inner
                .admission
                .try_lock()
                .map_err(crate::backend::lifecycle::retirement::lock_error)?
                .retiring
        {
            return Err(crate::backend::lifecycle::retirement::closed());
        }
        let opening = &self.state.sessions.opening;
        if opening
            .previews
            .values()
            .chain(opening.preview_finished.iter())
            .any(|p| p.exact_history)
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "an exact saved history read is still in progress",
            ));
        }
        let fence = self.page_fence(key)?;
        let pin = self
            .cold_history(&key.session)
            .expect("retained cold source")
            .pin
            .clone();
        // Resident entries are only the window, so exact reads carry the
        // conversation's usage rather than inventing it from the suffix.
        let usage = self.state.sessions.sessions[&key.session]
            .conversation()
            .usage
            .clone();
        let mut producer = self.state.sessions.opening.producer()?;
        let tx = self.state.sessions.opening.tx.clone();
        let token = producer.id;
        producer.preview_failure = Some(tx.clone());
        self.state.retain(
            completion.id().clone(),
            RetainedOutcome::Pending(RequestPhase::Executing),
        );
        self.state.sessions.opening.previews.insert(
            token,
            PreviewPending {
                key: key.clone(),
                page_fence: Some(fence),
                exact_history: true,
                pin: Some(pin.clone()),
                completion,
                result: None,
            },
        );
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = pin.read_exact(since.as_deref()).map(|mut batch| {
                    batch.usage = usage;
                    QueryResult::History(batch)
                });
                producer.submitted = tx
                    .send(OpeningResult {
                        id: token,
                        outcome: Outcome::Preview(token, result),
                    })
                    .is_ok();
                drop(producer);
            }));
        Ok(())
    }
}

//! Bounded native history jobs share original query completion/retirement custody.
use std::{sync::Arc, time::Instant};

use morino_agent_protocol::{AgentCatalogError, AgentRuntimeHost, HistoryPageError};
use morino_api::{
    BackendError, ErrorCode, MessageKey, QueryResult, SessionKey,
    backend::HistoryPageOwner,
    requests::{RequestPhase, RetainedOutcome},
};
use morino_logging::LogContext;
use morino_telemetry::HISTORY_PAGE_READ;

use super::{OpeningResult, Outcome, PreviewPending};
use crate::{
    REQUEST_CAPACITY,
    backend::{
        LocalBackendWorker, QueryCompletion,
        history::{
            durable_pages::DiskBackedHistoryPageSource,
            pages::{
                Fence, INDEX_RECORDS, PageAnchor, history_authority_cause, history_authority_error,
            },
        },
    },
};

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn page_fence(&self, key: &SessionKey) -> Result<Fence, BackendError> {
        self.validate_session(key)?;
        if !self.state.sessions.sessions.contains_key(&key.session) {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "history session is not retained",
            ));
        }
        let incarnation = self
            .state
            .sessions
            .opening
            .open_epochs
            .get(&key.session)
            .copied()
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::ReadFailed,
                    "history session has no opening identity",
                )
            })?;
        let (authority, native) = self
            .state
            .services
            .runtime
            .history_catalog(&key.session)
            .map_err(history_authority_error)?;
        Ok(Fence {
            key: key.clone(),
            bookmark: None,
            incarnation,
            native,
            authority: Some(authority),
            connection: None,
        })
    }
    pub(super) fn validate_page_fence(&self, fence: Option<&Fence>) -> Result<(), BackendError> {
        if let Some(fence) = fence {
            fence.validate()?;
            if let Some(target) = &fence.bookmark {
                self.bookmark_boundary(target)?;
            }
            if self.page_fence(&fence.key)? != *fence {
                return Err(BackendError::new(
                    ErrorCode::HistoryResetRequired,
                    "history session changed; load a fresh tail",
                ));
            }
        }
        Ok(())
    }
    pub(super) fn admit_history_page(
        &mut self,
        key: SessionKey,
        before: Option<&str>,
        anchor: PageAnchor<'_>,
        required: Option<&MessageKey>,
        owner: Option<HistoryPageOwner>,
        completion: QueryCompletion,
    ) -> Result<(), BackendError> {
        let logger = self.state.services.runtime.logger().cloned();
        let sequence = completion.id().sequence;
        let log_refusal = |cause, error: BackendError| {
            if let Some(logger) = &logger {
                logger.emit(&HISTORY_PAGE_READ, &LogContext::new(), |fields| {
                    fields
                        .label("stage", "admit")
                        .label("cause", cause)
                        .unsigned("backend_sequence", sequence)
                        .boolean("older", before.is_some())
                        .boolean("anchored", anchor.is_some());
                });
            }
            error
        };
        if self.state.sessions.opening.preview_retired
            || self.state.services.runtime.retirement_started()
            || self
                .inner
                .admission
                .try_lock()
                .map_err(crate::backend::lifecycle::retirement::lock_error)
                .map_err(|error| log_refusal("busy", error))?
                .retiring
        {
            return Err(log_refusal(
                "closed",
                crate::backend::lifecycle::retirement::closed(),
            ));
        }
        // Count completed-but-unclaimed/temporarily unsettled pages too, not
        // just adapter calls currently running. Every retained page is bounded.
        let pages = self
            .state
            .sessions
            .opening
            .previews
            .values()
            .chain(self.state.sessions.opening.preview_finished.iter())
            .filter(|pending| pending.page_fence.is_some())
            .count();
        if pages >= 4 || self.state.sessions.opening.previews.len() >= REQUEST_CAPACITY {
            return Err(log_refusal(
                "backpressure",
                BackendError::new(
                    ErrorCode::QueueFull,
                    "history completion capacity exhausted",
                ),
            ));
        }
        let mut fence = self
            .page_fence(&key)
            .map_err(|error| log_refusal(history_authority_cause(&error), error))?;
        fence.connection = owner;
        fence
            .validate()
            .map_err(|error| log_refusal(history_authority_cause(&error), error))?;
        let root = self
            .state
            .services
            .registry
            .committed_workspace_root(&key.workspace.workspace)
            .map_err(|error| log_refusal(history_authority_cause(&error), error))?
            .ok_or_else(|| {
                log_refusal(
                    "scope_changed",
                    BackendError::new(ErrorCode::NotFound, "history workspace is not registered"),
                )
            })?;
        let catalog = fence.authority.clone().expect("admitted page authority");
        let runtime = &self.state.services.runtime;
        let runtime_attached =
            runtime.generation(&key.session).is_some() || runtime.is_starting(&key.session);
        let anchor_id = match anchor {
            PageAnchor::Hint(anchor) | PageAnchor::Required(anchor) => anchor,
        };
        let durable_page_context =
            (before.is_none() && catalog.requires_runtime_history(&key.session)).then(|| {
                self.state
                    .sessions
                    .sessions
                    .get(&key.session)
                    .map(|resource| {
                        let conversation = resource.conversation();
                        (
                            crate::backend::history::durable_pages::snapshot_confirmed_entries(
                                conversation,
                                INDEX_RECORDS,
                            ),
                            anchor_id.is_some_and(|anchor| {
                                crate::backend::history::durable_pages::provisional_tail_anchor(
                                    conversation,
                                    anchor,
                                )
                            }),
                        )
                    })
                    .unwrap_or_default()
            });
        let index_bookmark =
            required.is_some() && catalog.supports_history_index() && !runtime_attached;
        let mut job = self
            .state
            .history
            .pages
            .admit(
                self.inner.identity.service.clone(),
                fence.clone(),
                before,
                anchor,
                Instant::now(),
            )
            .map_err(|failure| log_refusal(failure.cause, failure.error))?;
        job.required_entry = required.map(|t| t.entry_id.clone());
        if let Some(cold) = self.cold_history(&key.session) {
            job.use_pin(&cold.pin)?;
        }
        let mut fence = job.fence();
        fence.bookmark = required.cloned();
        let mut producer = self
            .state
            .sessions
            .opening
            .producer()
            .map_err(|error| log_refusal("worker", error))?;
        let token = producer.id;
        producer.preview_failure = Some(self.state.sessions.opening.tx.clone());
        self.state.retain(
            completion.id().clone(),
            RetainedOutcome::Pending(RequestPhase::Executing),
        );
        self.state.sessions.opening.previews.insert(
            token,
            PreviewPending {
                key,
                page_fence: Some(fence.clone()),
                exact_history: false,
                pin: None,
                completion,
                result: None,
            },
        );
        let tx = self.state.sessions.opening.tx.clone();
        let durable_history = self.state.history.durable_history.clone();
        let durable_flusher = self.state.history.durable_writer.flusher();
        let has_durable_window = matches!(
            self.state
                .sessions
                .opening
                .sessions
                .get(&fence.key.session)
                .and_then(|opening| opening.reading.as_ref()),
            Some(super::ColdReadingState::DurableWindow(_))
        );
        let confirmed_leaf_id = durable_page_context
            .as_ref()
            .and_then(|(entries, _)| entries.last().and_then(|entry| entry.id.clone()));
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = job
                    .read_logged(
                        |limits| match catalog.open_history_pages(&root, &fence.native, limits) {
                            Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported)) => {
                                if let Some((entries, provisional_anchor)) = durable_page_context {
                                    durable_flusher.flush_session(&fence.key.session);
                                    let mut meta = durable_history
                                        .read_meta(&fence.key.session, &fence.native.locator)
                                        .ok()
                                        .flatten();
                                    let truncated = entries
                                        .first()
                                        .is_some_and(|entry| entry.parent_id.is_some());
                                    let shallower_truncated = truncated
                                        && meta
                                            .as_ref()
                                            .is_some_and(|m| m.entry_count > entries.len());
                                    let needs_sync = !entries.is_empty()
                                        && !has_durable_window
                                        && !shallower_truncated
                                        && meta.as_ref().is_none_or(|m| {
                                            m.entry_count < entries.len()
                                                || m.leaf_id != confirmed_leaf_id
                                        });
                                    if needs_sync {
                                        match durable_history.replace_full(
                                            &fence.key.session,
                                            &fence.native.locator,
                                            0,
                                            confirmed_leaf_id.clone(),
                                            &entries,
                                            truncated,
                                        ) {
                                            Ok(synced) => meta = Some(synced),
                                            Err(error)
                                                if meta
                                                    .as_ref()
                                                    .is_none_or(|m| m.entry_count == 0) =>
                                            {
                                                return Err(HistoryPageError::Catalog(
                                                    AgentCatalogError::Io {
                                                        detail: error.detail,
                                                    },
                                                ));
                                            }
                                            Err(_) => {}
                                        }
                                    }
                                    if let Some(meta) = meta
                                        && meta.entry_count > 0
                                    {
                                        return Ok(Box::new(
                                            DiskBackedHistoryPageSource::new(
                                                durable_history,
                                                fence.key.session.clone(),
                                                fence.native.locator.clone(),
                                                catalog.clone(),
                                                meta.epoch,
                                            )
                                            .with_provisional_tail_anchor(provisional_anchor),
                                        ));
                                    }
                                }
                                Err(HistoryPageError::Catalog(AgentCatalogError::Unsupported))
                            }
                            other => other,
                        },
                        index_bookmark.then_some(|limits| {
                            catalog.open_history_index(&root, &fence.native, limits)
                        }),
                        logger.as_ref(),
                        sequence,
                    )
                    .map(|page| QueryResult::SessionHistoryPage(Arc::new(page)));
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
    pub(in crate::backend) fn prune_history_pages(&mut self, all: bool) {
        if all {
            for opening in self.state.sessions.opening.sessions.values_mut() {
                opening.reading = None;
            }
        }
        let now = Instant::now();
        if !self.state.history.pages.needs_cleanup(now, all) {
            return;
        }
        let Ok(mut producer) = self.state.sessions.opening.producer() else {
            return;
        };
        let Some(cleanup) = self.state.history.pages.take_cleanup(now, all) else {
            self.state.sessions.opening.claim_producer(producer.id);
            producer.submitted = true;
            return;
        };
        let tx = self.state.sessions.opening.tx.clone();
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                drop(cleanup);
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::PageCleanup,
                    })
                    .is_ok();
                drop(producer);
            }));
    }
}

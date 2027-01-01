//! Opening start phase: deferred command/query intake, registration and catalog start.
//!
//! Intake defers work that the retained source cannot answer yet and registers the opening
//! exactly once; nothing here fabricates a completion for a superseded opening.

use std::{collections::HashSet, path::Path, sync::Arc, time::Instant};

use morino_agent_protocol::{AgentRuntimeHost, ModelCatalogReader, SavedSession};
use morino_api::{
    BackendError, Command, CommandResult, ErrorCode, Query, QueryResult,
    backend::HistoryPageOwner,
    files::{MAX_WORKSPACE_FILE_SEARCH_LIMIT, MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES},
    identity::{SessionKey, WorkspaceKey},
    requests::{RequestPhase, RetainedOutcome},
    snapshots::ReadingWindow,
};
use morino_sessions::{SettingsFailureKind, SettingsStage};

use super::{OpeningResult, Outcome, Pending, PreviewPending, RetainedOpening, session_error};
use crate::backend::{
    LocalBackendWorker, QueryCompletion, history::pages::PageAnchor,
    queue::completion::CommandCompletion,
};

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn complete_opening_command(
        &mut self,
        completion: CommandCompletion,
        result: Result<CommandResult, BackendError>,
    ) {
        let won = matches!(completion.complete(result.clone()), Ok(true));
        self.log_command_result(completion.id(), &result, "command", false, won);
        self.state.retain(
            completion.id().clone(),
            RetainedOutcome::Command(result.map(Box::new)),
        );
    }

    pub(in crate::backend) fn complete_opening_query(
        &mut self,
        completion: QueryCompletion,
        result: Result<QueryResult, BackendError>,
    ) {
        let retained = super::retain_query_outcome(&result);
        let _ = completion.complete(result);
        self.state.retain(completion.id().clone(), retained);
    }

    pub(in crate::backend) fn merge_catalog_sessions(
        &mut self,
        sessions: Vec<SavedSession>,
    ) -> Result<(), BackendError> {
        // Stage provenance only. Enumeration is not durable ownership and may
        // contain more candidates than the workspace can retain.
        let mut staged = self.state.sessions.opening.discovered.clone();
        let mut seen = HashSet::new();
        let mut published = Vec::with_capacity(sessions.len());
        for mut saved in sessions {
            if let Some(binding) = &saved.binding {
                if saved.native != binding.native.locator
                    || !seen.insert((binding.agent.clone(), binding.native.session_id.clone()))
                {
                    return Err(BackendError::new(
                        ErrorCode::InvalidInput,
                        "conflicting discovery provenance",
                    ));
                }
                if let Some(previous) = staged.values().find(|previous| {
                    previous.binding.as_ref().is_some_and(|old| {
                        old.agent == binding.agent
                            && old.native.session_id == binding.native.session_id
                    })
                }) {
                    if previous.binding != saved.binding || previous.native != saved.native {
                        return Err(BackendError::new(
                            ErrorCode::InvalidInput,
                            "native locator changed during discovery",
                        ));
                    }
                    // A confirmed identity wins over stale provisional metadata.
                    if self
                        .state
                        .services
                        .runtime
                        .agent_catalog()
                        .confirmed_identity(&saved.summary.id)
                        .is_none()
                    {
                        saved.summary.id = previous.summary.id.clone();
                    }
                }
            }
            if staged
                .get(&saved.summary.id)
                .is_some_and(|old| old.binding != saved.binding || old.native != saved.native)
            {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "local discovery identity changed",
                ));
            }
            staged.insert(saved.summary.id.clone(), saved.clone());
            let preferred_title = match self
                .state
                .services
                .registry
                .session_title(&saved.summary.id)?
            {
                Some(title) => Some(title),
                None => self
                    .state
                    .services
                    .registry
                    .session_auto_name(&saved.summary.id)?
                    .map(|auto| auto.name),
            };
            if let Some(title) = preferred_title {
                saved.summary.name_display = Some(Arc::from(
                    morino_domain::session::catalog::display_title(&title),
                ));
                saved.summary.name = Some(title);
            }
            published.push(saved.summary);
        }
        self.state.sessions.opening.discovered = staged;
        self.state.services.catalog.merge_discovered(published);
        Ok(())
    }

    fn discover_opening(
        &mut self,
        workspace: &WorkspaceKey,
        pending: Pending,
    ) -> Result<(), BackendError> {
        self.validate_workspace(workspace)?;
        self.ensure_opening_workspace(workspace)?;
        let root = self.workspace_root(workspace)?;
        let session_root = self.state.services.runtime.session_root().to_path_buf();
        let catalog = self.state.services.runtime.agent_catalog();
        let tx = self.state.sessions.opening.tx.clone();
        let mut producer = self.state.sessions.opening.producer()?;
        let token = self.state.sessions.opening.token();
        self.state.sessions.opening.discovery = token;
        self.state.sessions.opening.pending.insert(token, pending);
        self.state
            .services
            .runtime
            .discovery_workers()
            .spawn(Box::new(move || {
                let result = catalog
                    .saved_sessions(&root, &session_root)
                    .map_err(|e| e.to_string());
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::Discovery(token, result),
                    })
                    .is_ok();
                drop(producer);
            }));
        Ok(())
    }

    pub(in crate::backend) fn defer_opening_command(
        &mut self,
        command: &Command,
        completion: CommandCompletion,
    ) -> bool {
        match command {
            Command::OpenSession { session }
                if !self.state.sessions.sessions.contains_key(&session.session)
                    && self
                        .state
                        .services
                        .runtime
                        .agent_catalog()
                        .confirmed_identity(&session.session)
                        .is_none() =>
            {
                if let Err(error) = self.validate_session(session).and_then(|()| {
                    let incarnation = match self
                        .state
                        .sessions
                        .opening
                        .open_epochs
                        .get(&session.session)
                    {
                        Some(incarnation) => *incarnation,
                        None => {
                            let incarnation = self.state.sessions.opening.token();
                            self.state
                                .sessions
                                .opening
                                .open_epochs
                                .insert(session.session.clone(), incarnation);
                            incarnation
                        }
                    };
                    self.discover_opening(
                        &session.workspace,
                        Pending::Open(session.clone(), incarnation, completion.clone()),
                    )
                }) {
                    self.complete_opening_command(completion, Err(error));
                } else {
                    self.state.retain(
                        completion.id().clone(),
                        RetainedOutcome::Pending(RequestPhase::Executing),
                    );
                }
                true
            }
            Command::Settings { session, intent }
                if matches!(
                    intent,
                    morino_api::commands::SettingsIntent::Refresh
                        | morino_api::commands::SettingsIntent::Retry
                ) && self
                    .state
                    .services
                    .runtime
                    .generation(&session.session)
                    .is_none() =>
            {
                match self.settings(session.clone(), intent.clone()) {
                    Ok(_) => {
                        let token = self.state.sessions.opening.sessions[&session.session].catalog;
                        self.state.sessions.opening.pending.insert(
                            token,
                            Pending::Catalog(session.clone(), Some(completion.clone())),
                        );
                        self.state.retain(
                            completion.id().clone(),
                            RetainedOutcome::Pending(RequestPhase::Executing),
                        );
                    }
                    Err(error) => self.complete_opening_command(completion, Err(error)),
                }
                true
            }
            _ => false,
        }
    }

    pub(in crate::backend) fn defer_opening_query(
        &mut self,
        query: &Query,
        owner: Option<HistoryPageOwner>,
        completion: QueryCompletion,
    ) -> bool {
        match query {
            Query::ProjectAgentSettings { project, agent } => {
                let result = (|| {
                    let directory =
                        self.state
                            .services
                            .runtime
                            .agent_directory()
                            .ok_or_else(|| {
                                BackendError::new(
                                    ErrorCode::Unsupported,
                                    "Agent directory is unavailable",
                                )
                            })?;
                    if self.state.sessions.opening.pending.len() >= 256 {
                        return Err(BackendError::new(
                            ErrorCode::Backpressure,
                            "Opening readers are full",
                        ));
                    }
                    let registry = self.state.services.registry.clone();
                    let project = project.clone();
                    let agent = agent.clone();
                    let mut producer = self.state.sessions.opening.producer()?;
                    let token = self.state.sessions.opening.token();
                    self.state
                        .sessions
                        .opening
                        .pending
                        .insert(token, Pending::Project(completion.clone()));
                    let tx = self.state.sessions.opening.tx.clone();
                    self.state
                        .services
                        .runtime
                        .opening_workers()
                        .spawn(Box::new(move || {
                            let result = directory
                                .project_settings(&registry, &project, agent.as_deref())
                                .map(|settings| {
                                    QueryResult::ProjectAgentSettings(Box::new(settings))
                                })
                                .map_err(|detail| BackendError::new(ErrorCode::ReadFailed, detail));
                            producer.submitted = tx
                                .send(OpeningResult {
                                    id: producer.id,
                                    outcome: Outcome::Project(token, result),
                                })
                                .is_ok();
                            drop(producer);
                        }));
                    Ok(())
                })();
                if let Err(error) = result {
                    self.complete_opening_query(completion, Err(error));
                }
                true
            }
            Query::SearchWorkspaceFiles {
                workspace,
                query,
                limit,
            } => {
                let result = (|| {
                    self.validate_workspace(workspace)?;
                    self.state.services.files.validate_scope(workspace)?;
                    if query.len() > MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES {
                        return Err(BackendError::new(
                            ErrorCode::InvalidInput,
                            "search query exceeds byte limit",
                        ));
                    }
                    if *limit == 0 || *limit > MAX_WORKSPACE_FILE_SEARCH_LIMIT {
                        return Err(BackendError::new(
                            ErrorCode::InvalidInput,
                            "search limit out of bounds",
                        ));
                    }
                    if self.state.sessions.opening.pending.len() >= 256 {
                        return Err(BackendError::new(
                            ErrorCode::Backpressure,
                            "Opening readers are full",
                        ));
                    }
                    let service = self.state.services.files.service().clone();
                    let workspace_key = workspace.clone();
                    let query = query.clone();
                    let limit = usize::from(*limit);
                    let mut producer = self.state.sessions.opening.producer()?;
                    let token = self.state.sessions.opening.token();
                    self.state
                        .sessions
                        .opening
                        .pending
                        .insert(token, Pending::WorkspaceSearch(completion.clone()));
                    let tx = self.state.sessions.opening.tx.clone();
                    self.state
                        .services
                        .runtime
                        .opening_workers()
                        .spawn(Box::new(move || {
                            let result = service
                                .search_files(&query, limit)
                                .map(QueryResult::WorkspaceFiles)
                                .map_err(|error| {
                                    crate::files::map_workspace_error(&workspace_key, error)
                                });
                            producer.submitted = tx
                                .send(OpeningResult {
                                    id: producer.id,
                                    outcome: Outcome::WorkspaceSearch(token, result),
                                })
                                .is_ok();
                            drop(producer);
                        }));
                    Ok(())
                })();
                if let Err(error) = result {
                    self.complete_opening_query(completion, Err(error));
                }
                true
            }
            Query::PreviewSessionHistory { session, source } => {
                if let Err(error) =
                    self.admit_history_preview(session.clone(), source.clone(), completion.clone())
                {
                    self.state
                        .sessions
                        .opening
                        .preview_finished
                        .push_back(PreviewPending::refused(session.clone(), completion, error));
                }
                self.settle_history_previews();
                true
            }
            Query::SessionHistoryAround { target } => {
                let result = self.bookmark_boundary(target).and_then(|boundary| {
                    self.admit_history_page(
                        target.session.clone(),
                        None,
                        PageAnchor::Hint(boundary.as_deref()),
                        Some(target),
                        owner,
                        completion.clone(),
                    )
                });
                if let Err(error) = result {
                    self.state
                        .sessions
                        .opening
                        .preview_finished
                        .push_back(PreviewPending {
                            key: target.session.clone(),
                            page_fence: None,
                            exact_history: false,
                            pin: None,
                            completion,
                            result: Some(Err(error)),
                        });
                }
                self.settle_history_previews();
                true
            }
            Query::SessionHistoryPage {
                session,
                before,
                anchor,
                strict_anchor,
            } => {
                let anchor = if *strict_anchor {
                    PageAnchor::Required(anchor.as_deref())
                } else {
                    PageAnchor::Hint(anchor.as_deref())
                };
                if let Err(error) = self.admit_history_page(
                    session.clone(),
                    before.as_deref(),
                    anchor,
                    None,
                    owner,
                    completion.clone(),
                ) {
                    self.state
                        .sessions
                        .opening
                        .preview_finished
                        .push_back(PreviewPending::refused(session.clone(), completion, error));
                }
                self.settle_history_previews();
                true
            }
            Query::DiscoverSessions { workspace } => {
                if let Err(error) = self.discover_opening(
                    workspace,
                    Pending::Discover(workspace.clone(), completion.clone()),
                ) {
                    self.complete_opening_query(completion, Err(error));
                } else {
                    self.state.retain(
                        completion.id().clone(),
                        RetainedOutcome::Pending(RequestPhase::Executing),
                    );
                }
                true
            }
            Query::History { session, since }
                if self
                    .state
                    .sessions
                    .opening
                    .sessions
                    .get(&session.session)
                    .is_some_and(|opening| opening.history_loading) =>
            {
                if let Err(error) = self.validate_session(session) {
                    self.complete_opening_query(completion, Err(error));
                } else {
                    self.state.retain(
                        completion.id().clone(),
                        RetainedOutcome::Pending(RequestPhase::Executing),
                    );
                    let incarnation =
                        self.state.sessions.opening.sessions[&session.session].incarnation;
                    self.state.sessions.opening.history_queries.push((
                        session.clone(),
                        incarnation,
                        since.clone(),
                        completion,
                    ));
                }
                true
            }
            Query::History { session, since } if self.cold_history(&session.session).is_some() => {
                self.queue_exact_history(session.clone(), since.clone(), completion);
                true
            }
            _ => false,
        }
    }

    pub(in crate::backend) fn register_opening(
        &mut self,
        key: &SessionKey,
        draft_agent_editable: bool,
    ) {
        let incarnation = match self.state.sessions.opening.open_epochs.get(&key.session) {
            Some(incarnation) => *incarnation,
            None => {
                let incarnation = self.state.sessions.opening.token();
                self.state
                    .sessions
                    .opening
                    .open_epochs
                    .insert(key.session.clone(), incarnation);
                incarnation
            }
        };
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .expect("retained resource");
        let fresh = self
            .state
            .services
            .runtime
            .fresh_start_pending(&key.session);
        let catalog_result =
            (!fresh).then(|| self.state.services.runtime.session_catalog(&key.session));
        let catalog_busy = matches!(
            &catalog_result,
            Some(Err(morino_agent_protocol::AgentCatalogError::RegistryBusy))
        );
        let native = if fresh {
            None
        } else {
            catalog_result
                .as_ref()
                .and_then(|res| res.as_ref().ok())
                .and_then(|catalog| catalog.confirmed_identity(&key.session))
                .map(|identity| identity.locator)
                .or_else(|| {
                    self.state
                        .sessions
                        .opening
                        .native
                        .get(&key.session)
                        .cloned()
                })
                .or_else(|| {
                    resource.summary().session_file.as_ref().and_then(|path| {
                        catalog_result
                            .as_ref()
                            .and_then(|res| res.as_ref().ok())?
                            .native_ref(&resource.summary().workspace_root, path)
                    })
                })
        };
        let native_session_id = self
            .state
            .services
            .runtime
            .native_session_id(&key.session)
            .cloned();
        let revision = resource.transcript_revision().sources;
        let root = resource.summary().workspace_root.clone();
        if let Some(native_session_id) = native_session_id {
            self.state
                .sessions
                .sessions
                .get_mut(&key.session)
                .expect("resource")
                .adopt_native_session_id(native_session_id);
            self.invalidate_read_registry_cache();
        }
        self.state.sessions.opening.sessions.insert(
            key.session.clone(),
            RetainedOpening {
                incarnation,
                draft_agent_editable,
                catalog: 0,
                catalog_context: 0,
                source_revision: revision,
                history_loading: false,
                reading: None,
                needs_full_reconciliation: false,
                transitioned: false,
                history_error: None,
                deferred_catalog_diagnostics: Vec::new(),
            },
        );
        if catalog_busy {
            self.opening_history_refused(
                key,
                session_error(
                    key,
                    ErrorCode::Busy,
                    "Registry is busy; retry loading session history",
                ),
            );
            return;
        }
        let runtime_history = catalog_result
            .as_ref()
            .and_then(|res| res.as_ref().ok())
            .is_some_and(|catalog| catalog.requires_runtime_history(&key.session));
        if !runtime_history && let Some(native) = native {
            let catalog = match self.state.services.runtime.session_catalog(&key.session) {
                Ok(catalog) => catalog,
                Err(error) => {
                    let code = if matches!(
                        error,
                        morino_agent_protocol::AgentCatalogError::RegistryBusy
                    ) {
                        ErrorCode::Busy
                    } else {
                        ErrorCode::Unsupported
                    };
                    self.opening_history_refused(key, session_error(key, code, error.to_string()));
                    return;
                }
            };
            // Only a source this owner already confirmed may serve a window;
            // discovery alone is not a durable binding.
            match self.admit_cold_open(key, &native) {
                Ok(indexed) => {
                    let job_key = key.clone();
                    let tx = self.state.sessions.opening.tx.clone();
                    match self.state.sessions.opening.producer() {
                        Ok(mut producer) => {
                            self.state
                                .sessions
                                .opening
                                .sessions
                                .get_mut(&key.session)
                                .expect("opening")
                                .history_loading = true;
                            self.state
                                .services
                                .runtime
                                .opening_workers()
                                .spawn(Box::new(move || {
                                    let result = super::cold::load_opening(
                                        indexed,
                                        catalog.as_ref(),
                                        &root,
                                        &job_key.session,
                                        &native,
                                    );
                                    producer.submitted = tx
                                        .send(OpeningResult {
                                            id: producer.id,
                                            outcome: Outcome::History(
                                                job_key,
                                                incarnation,
                                                revision,
                                                Box::new(result),
                                                catalog,
                                            ),
                                        })
                                        .is_ok();
                                    drop(producer);
                                }));
                        }
                        Err(error) => self.opening_history_refused(key, error),
                    }
                }
                Err(error) => {
                    self.opening_history_refused(key, session_error(key, error.code, error.detail));
                }
            }
        } else if runtime_history
            && let Some(native) = native
            && self
                .state
                .sessions
                .sessions
                .get(&key.session)
                .is_some_and(|resource| resource.conversation().history_entries.is_empty())
            && self
                .state
                .history
                .durable_history
                .exists(&key.session, &native)
            && let Ok(catalog) = self.state.services.runtime.session_catalog(&key.session)
            && let Ok(mut producer) = self.state.sessions.opening.producer()
        {
            const COLD_TAIL_HYDRATION_ENTRIES: usize = 1024;
            let durable_history = self.state.history.durable_history.clone();
            let tx = self.state.sessions.opening.tx.clone();
            let job_key = key.clone();
            self.state
                .services
                .runtime
                .opening_workers()
                .spawn(Box::new(move || {
                    let outcome = match durable_history.read_tail_window(
                        &job_key.session,
                        &native,
                        COLD_TAIL_HYDRATION_ENTRIES,
                    ) {
                        Ok(Some(tail)) if !tail.entries.is_empty() => {
                            let omitted = tail.omitted_entries;
                            let reading_window = (omitted > 0).then_some(ReadingWindow {
                                timeline_start: omitted as u64,
                                omitted_entries: omitted as u64,
                            });
                            let meta_epoch = tail.meta.epoch;
                            match catalog.retained_history(&tail.entries, tail.meta.leaf_id) {
                                Ok(batch) if !batch.entries.is_empty() => {
                                    Outcome::DurableRuntimeHistory {
                                        key: job_key,
                                        native,
                                        batch: Box::new(batch),
                                        reading_window,
                                        meta_epoch,
                                    }
                                }
                                _ => Outcome::PageCleanup,
                            }
                        }
                        _ => Outcome::PageCleanup,
                    };
                    producer.submitted = tx
                        .send(OpeningResult {
                            id: producer.id,
                            outcome,
                        })
                        .is_ok();
                    drop(producer);
                }));
        }
        if let Err(error) = self.start_opening_catalog(key) {
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .expect("resource");
            resource.settings.catalog_error = Some(error.detail.clone());
            resource
                .settings
                .fail(SettingsFailureKind::Read, error.detail);
        }
    }

    pub(in crate::backend) fn start_opening_catalog(
        &mut self,
        key: &SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.ensure_opening_workspace(&key.workspace)?;
        let root = self.workspace_root(&key.workspace)?;
        let incarnation = self
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .ok_or_else(|| session_error(key, ErrorCode::NotOpen, "session is not open"))?
            .incarnation;
        let revision = self.state.sessions.sessions[&key.session]
            .transcript_revision()
            .sources;
        let reader = if self.state.services.runtime.agent_directory().is_some() {
            let catalog = self
                .state
                .services
                .runtime
                .session_catalog(&key.session)
                .map_err(|error| session_error(key, ErrorCode::Unsupported, error.to_string()))?;
            Arc::new(move |workspace: &Path| {
                catalog
                    .model_catalog(workspace)
                    .map_err(|error| error.to_string())
            }) as ModelCatalogReader
        } else {
            self.state.services.offline_reader.clone()
        };
        let tx = self.state.sessions.opening.tx.clone();
        self.retry_opening_history(key);
        let mut producer = self.state.sessions.opening.producer()?;
        let token = self.state.sessions.opening.token();
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get_mut(&key.session)
            .expect("validated opening");
        opening.catalog = token;
        opening.transitioned = false;
        opening.source_revision = revision;
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("resource");
        opening.catalog_context = resource
            .settings
            .begin(SettingsStage::Loading, Instant::now());
        resource.settings.catalog_loading = true;
        resource.settings.catalog_error = None;
        self.state
            .sessions
            .opening
            .pending
            .insert(token, Pending::Catalog(key.clone(), None));
        let job_key = key.clone();
        self.state
            .services
            .runtime
            .opening_workers()
            .spawn(Box::new(move || {
                let result = reader(&root);
                producer.submitted = tx
                    .send(OpeningResult {
                        id: producer.id,
                        outcome: Outcome::Catalog(job_key, incarnation, token, result),
                    })
                    .is_ok();
                drop(producer);
            }));
        self.publish_session(&key.session)?;
        Ok(CommandResult::Applied { revision: 0 })
    }
}

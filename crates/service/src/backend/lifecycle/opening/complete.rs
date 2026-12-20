//! Opening completion phase: outcome settlement, transition fencing and selection checks.
//!
//! Retained outcomes are applied in arrival order under the current incarnation; a transition
//! fences the work it superseded instead of settling it.

use octarium_agent_protocol::ModelCatalog as OfflineSettings;
use octarium_api::{BackendError, CommandResult, ErrorCode, identity::SessionKey};

use super::{ColdHistory, ColdReadingState, LoadedHistory, Outcome, Pending, session_error};
use crate::backend::LocalBackendWorker;
use crate::domain::HistoryApplyMode;
use crate::domain::HistoryEffect;
use crate::domain::SessionId;
use crate::sessions::SettingsFailureKind;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn invalidate_opening_transitions(
        &mut self,
        changed: &mut Vec<SessionId>,
    ) {
        let ids: Vec<_> = self
            .state
            .sessions
            .opening
            .sessions
            .keys()
            .cloned()
            .collect();
        for id in ids {
            if self.invalidate_opening_transition(&id) {
                changed.push(id);
            }
        }
    }

    /// Finalizes an opening fence before publishing the transition it protects.
    pub(in crate::backend) fn invalidate_opening_transition(&mut self, id: &SessionId) -> bool {
        let Some(opening) = self.state.sessions.opening.sessions.get(id) else {
            return false;
        };
        let transitioning = self.state.services.runtime.is_starting(id)
            || self.opening_workspace_prepared(&self.state.services.workspace)
            || self.state.services.runtime.generation(id).is_some()
            || self
                .state
                .sessions
                .sessions
                .get(id)
                .is_some_and(|resource| {
                    !matches!(
                        resource.close_phase(),
                        octarium_domain::session::presentation::ClosePhase::Open
                    ) || resource.workspace_switch_prepared()
                });
        if !transitioning || opening.transitioned {
            return false;
        }
        let incarnation = self.state.sessions.opening.token();
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get_mut(id)
            .expect("opening");
        opening.incarnation = incarnation;
        self.state
            .sessions
            .opening
            .open_epochs
            .insert(id.clone(), incarnation);
        opening.transitioned = true;
        // A native tail window belongs to the superseded incarnation; neither its
        // snapshot facts nor its exact reads may survive the transition.
        // A durable runtime window remains active until authoritative Full history arrives.
        if matches!(opening.reading, Some(ColdReadingState::NativeIndex(_))) {
            opening.reading = None;
        }
        if opening.history_loading {
            opening.history_loading = false;
            opening.history_error = Some(session_error(
                &SessionKey {
                    workspace: self.state.services.workspace.clone(),
                    session: id.clone(),
                },
                ErrorCode::ReadFailed,
                "History load interrupted by session transition; Retry after returning to the session",
            ));
        }
        self.flush_catalog_diagnostics(id);
        true
    }

    pub(in crate::backend) fn receive_opening(&mut self, changed: &mut Vec<SessionId>) {
        self.settle_history_previews();
        for _ in 0..crate::sessions::service::EVENT_QUOTA {
            let Ok(outcome) = self.state.sessions.opening.rx.try_recv() else {
                break;
            };
            if !self.state.sessions.opening.claim_producer(outcome.id) {
                continue;
            }
            match outcome.outcome {
                Outcome::PageCleanup => {}
                Outcome::DurableRuntimeHistory {
                    key,
                    native,
                    batch,
                    reading_window,
                    meta_epoch,
                } => {
                    let can_apply =
                        self.state
                            .sessions
                            .sessions
                            .get(&key.session)
                            .is_some_and(|resource| {
                                matches!(
                                    resource.close_phase(),
                                    octarium_domain::session::presentation::ClosePhase::Open
                                ) && !resource.workspace_switch_prepared()
                                    && resource.conversation().history_entries.is_empty()
                                    && resource.conversation().timeline.is_empty()
                            })
                            && self.session_native_locator(&key.session).as_ref() == Some(&native)
                            && !self.state.sessions.prompts.contains_key(&key.session);
                    if can_apply {
                        let resource = self
                            .state
                            .sessions
                            .sessions
                            .get_mut(&key.session)
                            .expect("resource");
                        let before_sources = resource.transcript_revision().sources;
                        for entry in &batch.entries {
                            if let crate::domain::session::history::SessionEntryKind::Message(
                                message,
                            ) = &entry.kind
                            {
                                resource.cache_first_message(message);
                            }
                        }
                        for effect in
                            resource.apply_labeled_history_batch(*batch, HistoryApplyMode::Full)
                        {
                            let HistoryEffect::SessionName(name) = effect;
                            resource.set_observed_name(name);
                        }
                        let confirmed =
                            crate::backend::history::retained::snapshot_confirmed_entries(
                                resource.conversation(),
                                crate::backend::history::pages::INDEX_RECORDS,
                            );
                        let leaf_id = resource.conversation().leaf_id.clone();
                        let after_sources = resource.transcript_revision().sources;
                        if !confirmed.is_empty() {
                            self.state.history.durable_fingerprints.insert(
                                key.session.clone(),
                                crate::backend::history::durable_writer::DurableHistoryFingerprint::from_entries(
                                    leaf_id,
                                    &confirmed,
                                    Some(meta_epoch),
                                    reading_window.is_some(),
                                ),
                            );
                        }
                        self.state
                            .history
                            .history_needs_full_reconciliation
                            .insert(key.session.clone());
                        if let Some(opening) =
                            self.state.sessions.opening.sessions.get_mut(&key.session)
                        {
                            opening.reading = reading_window.map(ColdReadingState::DurableWindow);
                            if opening.source_revision == before_sources {
                                opening.source_revision = after_sources;
                            }
                        }
                        changed.push(key.session);
                    }
                }
                Outcome::Project(token, result) => {
                    if let Some(Pending::Project(completion)) =
                        self.state.sessions.opening.pending.remove(&token)
                    {
                        self.complete_opening_query(completion, result);
                    }
                }
                Outcome::WorkspaceSearch(token, result) => {
                    if let Some(Pending::WorkspaceSearch(completion)) =
                        self.state.sessions.opening.pending.remove(&token)
                    {
                        self.complete_opening_query(completion, result);
                    }
                }
                Outcome::Preview(token, result) => {
                    if let Some(pending) = self.state.sessions.opening.previews.get_mut(&token)
                        && pending.result.is_none()
                    {
                        pending.result = Some(result);
                    }
                    self.settle_history_previews();
                }
                Outcome::Discovery(token, result) => {
                    let Some(pending) = self.state.sessions.opening.pending.remove(&token) else {
                        continue;
                    };
                    match pending {
                        Pending::Open(key, incarnation, completion) => {
                            let result = result
                                .map_err(|detail| {
                                    session_error(&key, ErrorCode::ReadFailed, detail)
                                })
                                .and_then(|summaries| {
                                    self.validate_session(&key)?;
                                    if self.state.sessions.opening.open_epochs.get(&key.session)
                                        != Some(&incarnation)
                                    {
                                        return Err(session_error(
                                            &key,
                                            ErrorCode::Rejected,
                                            "Session opening was replaced",
                                        ));
                                    }
                                    if token == self.state.sessions.opening.discovery {
                                        self.merge_catalog_sessions(summaries)?;
                                    } else if !self
                                        .state
                                        .sessions
                                        .sessions
                                        .contains_key(&key.session)
                                    {
                                        self.merge_catalog_sessions(
                                            summaries
                                                .into_iter()
                                                .filter(|saved| saved.summary.id == key.session)
                                                .collect(),
                                        )?;
                                    }
                                    #[cfg(test)]
                                    if std::mem::take(
                                        &mut self
                                            .state
                                            .sessions
                                            .opening
                                            .hold_next_saved_registration,
                                    ) {
                                        return self.test_with_opening_producers_held(|worker| {
                                            worker.open_session(key)
                                        });
                                    }
                                    self.open_session(key)
                                });
                            self.complete_opening_command(completion, result);
                        }
                        Pending::Discover(workspace, completion) => {
                            let result = result
                                .map_err(|detail| BackendError::new(ErrorCode::ReadFailed, detail))
                                .and_then(|summaries| {
                                    self.validate_workspace(&workspace)?;
                                    if token != self.state.sessions.opening.discovery {
                                        return Err(BackendError::new(
                                            ErrorCode::Rejected,
                                            "Session discovery was superseded",
                                        ));
                                    }
                                    self.merge_catalog_sessions(summaries)?;
                                    self.discover_sessions(workspace)
                                });
                            self.complete_opening_query(completion, result);
                        }
                        Pending::Catalog(_, _)
                        | Pending::Project(_)
                        | Pending::WorkspaceSearch(_) => {
                            unreachable!("discovery token belongs to discovery")
                        }
                    }
                }
                Outcome::History(key, incarnation, revision, result, catalog) => {
                    if !self
                        .state
                        .sessions
                        .opening
                        .sessions
                        .get(&key.session)
                        .is_some_and(|opening| opening.incarnation == incarnation)
                    {
                        continue;
                    }
                    self.state
                        .sessions
                        .opening
                        .sessions
                        .get_mut(&key.session)
                        .expect("opening")
                        .history_loading = false;
                    changed.push(key.session.clone());
                    if !self.opening_eligible(&key, incarnation)
                        || self.state.sessions.sessions[&key.session]
                            .transcript_revision()
                            .sources
                            != revision
                    {
                        let detail = "History load interrupted by session transition; Retry after returning to the session";
                        self.state
                            .sessions
                            .opening
                            .sessions
                            .get_mut(&key.session)
                            .expect("opening")
                            .history_error =
                            Some(session_error(&key, ErrorCode::ReadFailed, detail));
                        if self
                            .state
                            .services
                            .runtime
                            .generation(&key.session)
                            .is_none()
                        {
                            let resource = self
                                .state
                                .sessions
                                .sessions
                                .get_mut(&key.session)
                                .expect("resource");
                            let loading = resource.settings.catalog_loading;
                            let operation = resource.settings.operation.clone();
                            resource.settings.fail(SettingsFailureKind::Read, detail);
                            resource.settings.catalog_loading = loading;
                            if loading {
                                resource.settings.operation = operation;
                            }
                            changed.push(key.session.clone());
                        }
                        self.flush_catalog_diagnostics(&key.session);
                        continue;
                    }
                    let result = (*result).and_then(|loaded| match loaded {
                        LoadedHistory::Full(opening) => catalog
                            .admit_opening(*opening)
                            .map(|opening| LoadedHistory::Full(Box::new(opening)))
                            .map_err(|error| {
                                BackendError::new(ErrorCode::ReadFailed, error.to_string())
                            }),
                        // The window and the exact promotion were both read and
                        // re-validated under the pinned revision. Publishing does
                        // not re-take that reader: a concurrent page read is not
                        // a source change.
                        LoadedHistory::Cold(..) | LoadedHistory::Hydrated(..) => Ok(loaded),
                    });
                    let native = if result.is_ok() {
                        self.state
                            .services
                            .runtime
                            .refresh_native_identity(&key.session)
                    } else {
                        None
                    };
                    let resource = self
                        .state
                        .sessions
                        .sessions
                        .get_mut(&key.session)
                        .expect("resource");
                    if let Some(native) = native {
                        resource.adopt_native_session_id(native);
                    }
                    match result {
                        Ok(loaded) => {
                            let (batch, mode, selection, cold) = match loaded {
                                LoadedHistory::Full(opening) => {
                                    let saved = opening.history;
                                    resource
                                        .conversation_mut()
                                        .subagent_observation
                                        .restore(*saved.observation);
                                    (saved.batch, HistoryApplyMode::Full, saved.selection, None)
                                }
                                LoadedHistory::Cold(pin, selection, window) => {
                                    let conversation = resource.conversation_mut();
                                    conversation
                                        .subagent_observation
                                        .restore(*window.observation);
                                    conversation.context_tokens = window.context_tokens_before;
                                    resource.cache_first_message_title(window.first_message);
                                    if let Some(name) = window.name_update {
                                        resource.set_observed_name(name);
                                    }
                                    let cold = ColdHistory {
                                        pin,
                                        messages: window.canonical_messages,
                                        selection: selection.clone(),
                                        window: octarium_api::snapshots::ReadingWindow {
                                            timeline_start: window.omitted_timeline_items as u64,
                                            omitted_entries: window.omitted_entries as u64,
                                        },
                                    };
                                    let batch = octarium_domain::session::history::HistoryBatch {
                                        entries: window.entries,
                                        leaf_id: Some(window.leaf_id),
                                        usage: None,
                                        hooks: Vec::new(),
                                        hook_retention: None,
                                    };
                                    (
                                        batch,
                                        HistoryApplyMode::Incremental,
                                        window.selection,
                                        Some(cold),
                                    )
                                }
                                LoadedHistory::Hydrated(batch) => {
                                    let selection = self
                                        .state
                                        .sessions
                                        .opening
                                        .sessions
                                        .get(&key.session)
                                        .and_then(|opening| match opening.reading.as_ref() {
                                            Some(ColdReadingState::NativeIndex(cold)) => Some(cold),
                                            _ => None,
                                        })
                                        .map(|cold| cold.selection.clone())
                                        .unwrap_or_default();
                                    (batch, HistoryApplyMode::Full, selection, None)
                                }
                            };
                            let fallback_unmatched_model = self
                                .state
                                .services
                                .runtime
                                .session_profile(&key.session)
                                .is_some_and(|profile| {
                                    profile.offline_unmatched_model_falls_back_to_default()
                                });
                            let resource = self
                                .state
                                .sessions
                                .sessions
                                .get_mut(&key.session)
                                .expect("resource");
                            for entry in &batch.entries {
                                if let crate::domain::session::history::SessionEntryKind::Message(
                                    message,
                                ) = &entry.kind
                                {
                                    resource.cache_first_message(message);
                                }
                            }
                            for effect in resource.apply_labeled_history_batch(batch, mode) {
                                if cold.is_none() {
                                    let HistoryEffect::SessionName(name) = effect;
                                    resource.set_observed_name(name);
                                }
                            }
                            let conversation = resource.conversation_mut();
                            conversation.current_provider =
                                selection.model.as_ref().map(|m| m.provider.clone());
                            conversation.current_model =
                                selection.model.as_ref().map(|m| m.id.clone());
                            conversation.current_thinking_level = selection
                                .thinking
                                .as_ref()
                                .map(|level| level.as_str().to_owned());
                            resource.settings.recorded = Some(selection);
                            if !resource.settings.local_explicit
                                && !resource.settings.catalog_loading
                                && resource.settings.catalog_loaded
                                && resource.settings.catalog_error.is_none()
                                && let Some(default) = &resource.settings.local_default
                            {
                                resource.settings.local = Some(offline_local_selection(
                                    &resource.settings.models,
                                    &resource.settings.local_capabilities,
                                    default,
                                    resource.settings.recorded.as_ref(),
                                    &key.session.0,
                                    fallback_unmatched_model,
                                ));
                                resource.settings.sync_local_levels();
                            }
                            if !resource.settings.catalog_loading {
                                resource.settings.operation = None;
                            }
                            let opening = self
                                .state
                                .sessions
                                .opening
                                .sessions
                                .get_mut(&key.session)
                                .expect("opening");
                            opening.source_revision = resource.transcript_revision().sources;
                            opening.reading = cold.map(ColdReadingState::NativeIndex);
                        }
                        Err(error) => {
                            let detail = error.detail.clone();
                            let loading = resource.settings.catalog_loading;
                            let operation = resource.settings.operation.clone();
                            resource
                                .settings
                                .fail(SettingsFailureKind::Read, detail.clone());
                            resource.settings.catalog_loading = loading;
                            if loading {
                                resource.settings.operation = operation;
                            }
                            self.state
                                .sessions
                                .opening
                                .sessions
                                .get_mut(&key.session)
                                .expect("opening")
                                .history_error = Some(session_error(&key, error.code, detail));
                        }
                    }
                    self.flush_catalog_diagnostics(&key.session);
                    self.check_opening_selection(&key);
                    changed.push(key.session);
                }
                Outcome::Catalog(key, incarnation, token, result) => {
                    let Some(Pending::Catalog(pending_key, completion)) =
                        self.state.sessions.opening.pending.remove(&token)
                    else {
                        continue;
                    };
                    let eligible = pending_key == key
                        && self.opening_eligible(&key, incarnation)
                        && self
                            .state
                            .sessions
                            .opening
                            .sessions
                            .get(&key.session)
                            .is_some_and(|opening| {
                                opening.catalog == token
                                    && self.state.sessions.sessions[&key.session]
                                        .settings
                                        .catalog_loading
                                    && self.state.sessions.sessions[&key.session]
                                        .transcript_revision()
                                        .sources
                                        == opening.source_revision
                                    && self.state.sessions.sessions[&key.session].settings.context
                                        == opening.catalog_context
                            });
                    if !eligible {
                        let matching_attempt = self
                            .state
                            .sessions
                            .opening
                            .sessions
                            .get(&key.session)
                            .is_some_and(|opening| {
                                opening.incarnation == incarnation
                                    && opening.catalog == token
                                    && self.state.sessions.sessions[&key.session].settings.context
                                        == opening.catalog_context
                            });
                        if self
                            .state
                            .services
                            .runtime
                            .generation(&key.session)
                            .is_some()
                        {
                            if self
                                .state
                                .sessions
                                .opening
                                .sessions
                                .get(&key.session)
                                .is_some_and(|opening| {
                                    opening.incarnation == incarnation && opening.catalog == token
                                })
                                && let Some(resource) = self.state.sessions.get_mut(&key.session)
                            {
                                resource.settings.catalog_loading = false;
                            }
                        } else if matching_attempt {
                            self.state.sessions.sessions.get_mut(&key.session).expect("resource").settings.fail(SettingsFailureKind::Read, "Settings load interrupted by session transition; Retry after returning to the session");
                            changed.push(key.session.clone());
                        }
                        if let Some(completion) = completion {
                            self.complete_opening_command(completion, Err(session_error(&key, ErrorCode::Rejected, "Settings load interrupted by session transition; Retry after returning to the session")));
                        }
                        continue;
                    }
                    let history_pending =
                        self.state.sessions.opening.sessions[&key.session].history_loading;
                    let history_failed = self.state.sessions.opening.sessions[&key.session]
                        .history_error
                        .is_some();
                    let fallback_unmatched_model = self
                        .state
                        .services
                        .runtime
                        .session_profile(&key.session)
                        .is_some_and(|profile| {
                            profile.offline_unmatched_model_falls_back_to_default()
                        });
                    let resource = self
                        .state
                        .sessions
                        .sessions
                        .get_mut(&key.session)
                        .expect("resource");
                    resource.settings.catalog_loading = false;
                    let result = match result {
                        Ok(data) => {
                            if !resource.settings.local_explicit
                                && !history_pending
                                && !history_failed
                            {
                                resource.settings.local = Some(offline_local_selection(
                                    &data.models,
                                    &data.capabilities,
                                    &data.default,
                                    resource.settings.recorded.as_ref(),
                                    &key.session.0,
                                    fallback_unmatched_model,
                                ));
                            }
                            // Resolve a restored identity on first load only. Refreshing
                            // the catalog must preserve the selected model's metadata.
                            if resource.settings.local_explicit
                                && !resource.settings.catalog_loaded
                                && let Some(model) = resource
                                    .settings
                                    .local
                                    .as_mut()
                                    .and_then(|s| s.model.as_mut())
                                && let Some(current) = data
                                    .models
                                    .iter()
                                    .find(|m| m.provider == model.provider && m.id == model.id)
                            {
                                *model = current.clone();
                            }
                            resource.settings.models = data.models;
                            resource.settings.local_capabilities = data.capabilities;
                            resource.settings.local_default = Some(data.default);
                            resource.settings.catalog_options = data.session_options;
                            if !resource.settings.catalog_options.is_empty() {
                                resource.settings.local_options.retain(|change| {
                                    resource.settings.catalog_options.iter().any(|option| {
                                        option.id == change.id && option.accepts(&change.value)
                                    })
                                });
                            }
                            resource.settings.catalog_loaded = true;
                            resource.settings.catalog_error = None;
                            resource.settings.sync_local_levels();
                            resource.settings.finish_explicit_recovery();
                            resource.settings.operation = None;
                            Ok(CommandResult::Applied { revision: 0 })
                        }
                        Err(detail) => {
                            resource.settings.catalog_error = Some(detail.clone());
                            self.state
                                .sessions
                                .opening
                                .sessions
                                .get_mut(&key.session)
                                .expect("opening")
                                .deferred_catalog_diagnostics
                                .push(detail.clone());
                            resource
                                .settings
                                .fail(SettingsFailureKind::Read, detail.clone());
                            Err(session_error(&key, ErrorCode::ReadFailed, detail))
                        }
                    };
                    self.flush_catalog_diagnostics(&key.session);
                    if let Some(completion) = completion {
                        self.complete_opening_command(completion, result);
                    }
                    self.check_opening_selection(&key);
                    changed.push(key.session);
                }
            }
        }
        let queries = std::mem::take(&mut self.state.sessions.opening.history_queries);
        for (key, incarnation, since, completion) in queries {
            if !self
                .state
                .sessions
                .opening
                .sessions
                .get(&key.session)
                .is_some_and(|opening| opening.incarnation == incarnation)
            {
                self.complete_opening_query(
                    completion,
                    Err(session_error(
                        &key,
                        ErrorCode::Rejected,
                        "Session opening was replaced",
                    )),
                );
            } else if self.state.sessions.opening.sessions[&key.session].history_loading {
                self.state.sessions.opening.history_queries.push((
                    key,
                    incarnation,
                    since,
                    completion,
                ));
            } else {
                if self.cold_history(&key.session).is_some() {
                    self.queue_exact_history(key, since, completion);
                } else {
                    let result = self.session_history(key, since);
                    self.complete_opening_query(completion, result);
                }
            }
        }
    }

    fn opening_eligible(&self, key: &SessionKey, incarnation: u64) -> bool {
        self.state.services.workspace == key.workspace
            && !self.opening_workspace_prepared(&key.workspace)
            && self
                .state
                .sessions
                .opening
                .sessions
                .get(&key.session)
                .is_some_and(|opening| opening.incarnation == incarnation)
            && !self.state.services.runtime.is_starting(&key.session)
            && self
                .state
                .services
                .runtime
                .generation(&key.session)
                .is_none()
            && self
                .state
                .sessions
                .sessions
                .get(&key.session)
                .is_some_and(|resource| {
                    matches!(
                        resource.close_phase(),
                        octarium_domain::session::presentation::ClosePhase::Open
                    ) && !resource.workspace_switch_prepared()
                })
    }

    fn check_opening_selection(&mut self, key: &SessionKey) {
        let opening = &self.state.sessions.opening.sessions[&key.session];
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .expect("resource");
        // Choices a product discovers only after attachment are opaque until then,
        // and a catalog that lists no models is no evidence either: neither may
        // invalidate a recorded model or replay it into another conversation.
        if opening.history_loading
            || opening.history_error.is_some()
            || resource.settings.catalog_loading
            || resource.settings.catalog_error.is_some()
            || !resource.settings.catalog_loaded
            || resource.settings.models.is_empty()
        {
            return;
        }
        if resource
            .settings
            .recorded
            .as_ref()
            .is_some_and(|selection| selection.model.is_some())
            && resource
                .settings
                .local
                .as_ref()
                .and_then(|selection| selection.model.as_ref())
                .is_none()
        {
            resource.settings.fail(
                SettingsFailureKind::Read,
                "Saved model is unavailable; select an available model",
            );
        } else if resource
            .settings
            .local
            .as_ref()
            .and_then(|selection| selection.model.as_ref())
            .is_some_and(|selected| {
                !resource
                    .settings
                    .models
                    .iter()
                    .any(|model| model.identity() == selected.identity())
            })
        {
            resource.settings.fail(
                SettingsFailureKind::Read,
                "Selected model is unavailable; select an available model",
            );
        }
    }
}

/// Resolves offline local settings from the catalog and recorded selection.
/// Claude Code transcripts record resolved model IDs while its offline catalog
/// advertises selectable aliases, so an unmatched saved model falls back to
/// the catalog default rather than blocking session delivery.
fn offline_local_selection(
    models: &[octarium_agent_protocol::AvailableModel],
    capabilities: &[octarium_agent_protocol::ModelCapabilities],
    default: &octarium_agent_protocol::ModelDefaults,
    recorded: Option<&octarium_agent_protocol::RecordedSelection>,
    session: &str,
    fallback_to_default: bool,
) -> octarium_agent_protocol::SessionSelection {
    let selection = OfflineSettings::selection(models, capabilities, default, recorded, session);
    if selection.model.is_none() && fallback_to_default {
        OfflineSettings::selection(models, capabilities, default, None, session)
    } else {
        selection
    }
}

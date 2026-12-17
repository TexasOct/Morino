//! Presentation adoption after a client validates its Backend cursor and scope.
use octarium_agent_protocol::{
    AvailableModel, ModelIdentity, SessionSelection as SelectionSnapshot, ThinkingLevel,
};
use octarium_api::{
    BackendError, ErrorCode,
    snapshots::{Selection, SessionSnapshot, SettingsSnapshot},
};

use super::{RuntimeSlot, SessionResource};

impl SessionResource {
    pub fn queue_state(&self) -> Option<octarium_domain::session::queue::QueueState> {
        self.runtime_generation().and(self.queue_state)
    }

    /// Adopt authoritative facts without running a reducer or changing local
    /// drafts, expansion, activation or close intent. This grants no execution
    /// authority; commands still require the originating Backend handle.
    pub fn adopt_observation(&mut self, snapshot: SessionSnapshot) -> Result<(), BackendError> {
        if snapshot.reading_window.is_some() {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "a reading window cannot replace authoritative conversation state",
            ));
        }
        if snapshot.key.session != self.summary.id
            || snapshot.summary.id != self.summary.id
            || snapshot.summary.workspace_root != self.summary.workspace_root
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "observation changed retained session identity",
            ));
        }
        let generation = snapshot.generation;
        if generation.is_some_and(|generation| generation == 0 || generation < self.runtime.latest)
        {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "observed generation regressed",
            ));
        }
        // Adoption is not independently verified native history, even when
        // the locator and revision happen to repeat. The native read marker
        // still rotates only for an actual file change.
        self.revoke_viewport_custody();
        if snapshot.summary.session_file != self.summary.session_file {
            self.history_source = super::HistorySource::allocate();
        }
        self.summary = snapshot.summary;
        if self.user_title.is_some() {
            self.refresh_name();
        } else {
            self.observed_name = self.summary.name.clone();
        }
        self.summary.runtime_state = snapshot.runtime;
        if self.presentation.is_active() {
            self.summary.unread_activity = false;
        }
        self.runtime = RuntimeSlot {
            // A UI snapshot is not a source of task outcome evidence.
            task: Default::default(),
            generation: generation.unwrap_or(self.runtime.generation),
            attached: generation.is_some(),
            parent_settled: generation == Some(self.runtime.generation)
                && self.runtime.attached
                && self.runtime.parent_settled,
            latest: generation
                .unwrap_or(self.runtime.latest)
                .max(self.runtime.latest),
        };
        self.queue_state = generation.and(snapshot.queue_state);
        self.prompt_history_revision += 1;
        self.queue_source_revision += 1;
        self.conversation.replace_observation(snapshot.conversation);
        self.transcript_revision.sources = snapshot.transcript.sources;
        self.transcript_revision.stream = snapshot.transcript.stream;
        self.transcript_revision.active = snapshot.transcript.active;
        self.transcript_revision.retained = snapshot.transcript.retained;
        self.transcript_revision.completed = snapshot.transcript.completed;
        self.settings = observed_settings(&self.summary.id.0, snapshot.settings);
        Ok(())
    }
}

fn model_identity(choice: octarium_api::commands::ModelChoice) -> ModelIdentity {
    ModelIdentity {
        provider: choice.provider,
        id: choice.id,
    }
}

fn observed_model(
    provider: String,
    id: String,
    name: String,
    reasoning: bool,
    context_window: Option<u64>,
) -> AvailableModel {
    let mut metadata = serde_json::Map::new();
    if let Some(context_window) = context_window {
        metadata.insert("contextWindow".into(), context_window.into());
    }
    AvailableModel {
        provider,
        id,
        name,
        reasoning,
        metadata,
    }
}

fn observed_selection(
    id: &str,
    selection: Selection,
    models: &[AvailableModel],
) -> SelectionSnapshot {
    let model = selection
        .selected_model
        .map(|model| {
            observed_model(
                model.identity.provider,
                model.identity.id,
                model.name,
                model.reasoning,
                model.context_window,
            )
        })
        .or_else(|| {
            selection.model.and_then(|choice| {
                let identity = model_identity(choice);
                models
                    .iter()
                    .find(|model| model.identity() == identity)
                    .cloned()
                    .or_else(|| {
                        Some(observed_model(
                            identity.provider,
                            identity.id.clone(),
                            identity.id,
                            false,
                            None,
                        ))
                    })
            })
        });
    SelectionSnapshot {
        settings: None,
        session_id: id.into(),
        model,
        thinking_level: selection
            .thinking
            .map(|choice| ThinkingLevel::from(choice.0)),
        is_streaming: None,
        is_compacting: None,
        session_name: None,
        session_file: None,
    }
}

fn observed_settings(id: &str, snapshot: SettingsSnapshot) -> super::settings::SessionSettings {
    use super::settings::{
        SessionSettings, SettingsFailure, SettingsFailureKind, SettingsOperation, SettingsStage,
    };
    let models = snapshot
        .models
        .into_iter()
        .map(|model| {
            observed_model(
                model.identity.provider,
                model.identity.id,
                model.name,
                model.reasoning,
                model.context_window,
            )
        })
        .collect::<Vec<_>>();
    let observe_selection = |selection| {
        let mut selection = observed_selection(id, selection, &models);
        selection.settings = snapshot.session_settings.as_ref().map(|facts| {
            let mut observed = octarium_agent_protocol::SessionSettingsFacts::discovered(
                facts.revision,
                models.clone(),
                facts.model_available,
                facts.thinking_available,
            )
            .with_thinking_levels(
                snapshot
                    .levels
                    .iter()
                    .map(|choice| ThinkingLevel::from(choice.0.clone()))
                    .collect(),
            );
            observed.input = facts.input;
            observed.options = facts.options.clone();
            observed
        });
        selection
    };
    let confirmed = snapshot.confirmed.map(&observe_selection);
    let local = snapshot.local.map(&observe_selection);
    SessionSettings {
        context: snapshot.context,
        confirmed,
        runtime_confirmed: snapshot.confirmed_lease.is_some(),
        local,
        local_explicit: snapshot.local_explicit,
        recorded: snapshot
            .recorded
            .map(|selection| octarium_agent_protocol::RecordedSelection {
                model: selection.model.map(model_identity),
                thinking: selection
                    .thinking
                    .map(|choice| ThinkingLevel::from(choice.0)),
                ..Default::default()
            }),
        models,
        levels: snapshot
            .levels
            .into_iter()
            .map(|choice| ThinkingLevel::from(choice.0))
            .collect(),
        levels_model: snapshot.levels_model.map(model_identity),
        operation: snapshot.operation.map(|operation| SettingsOperation {
            setter: None,
            stage: match operation.stage {
                octarium_api::snapshots::SettingsStage::Loading => SettingsStage::Loading,
                octarium_api::snapshots::SettingsStage::Setting => SettingsStage::Setting,
                octarium_api::snapshots::SettingsStage::Synchronizing => {
                    SettingsStage::Synchronizing
                }
            },
            // Backend owns the deadline. Presentation never expires this value.
            deadline: std::time::Instant::now(),
            state_done: operation.state_done,
            levels_done: operation.levels_done,
            history_done: operation.history_done,
        }),
        failure: snapshot.failure.map(|error| SettingsFailure {
            kind: match error.code {
                ErrorCode::SynchronizationFailed => SettingsFailureKind::Sync,
                ErrorCode::UnknownOutcome => SettingsFailureKind::UnknownOutcome,
                ErrorCode::Busy => SettingsFailureKind::Busy,
                ErrorCode::Rejected => SettingsFailureKind::Rejected,
                _ => SettingsFailureKind::Read,
            },
            detail: error.detail,
        }),
        catalog_loading: snapshot.catalog_loading,
        catalog_loaded: snapshot.catalog_loaded,
        catalog_error: snapshot.catalog_error,
        ..Default::default()
    }
}

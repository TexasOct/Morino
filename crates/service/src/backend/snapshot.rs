use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_api::{
    BackendError, ErrorCode, SessionReadState,
    identity::{ResourceKey, ServiceId, SessionKey},
    snapshots::SessionSnapshot,
};

use super::{session::settings::project_settings_controls, worker::LocalBackendWorker};
use crate::domain::SessionId;
use crate::sessions::resource::SessionResource;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(super) fn session_snapshot(
        &self,
        key: &SessionKey,
    ) -> Result<SessionSnapshot, BackendError> {
        let resource = self
            .state
            .sessions
            .sessions
            .get(&key.session)
            .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
        let mut snapshot = session_snapshot(
            resource,
            key,
            &self.inner.identity.service,
            self.state.sessions.opening.snapshot(&key.session),
            self.extension_version(&key.session),
            self.state.interaction.editor_text.snapshot(&key.session),
            !self.session_preparations(key).is_empty(),
        );
        snapshot.queue = self.projected_queue(key);
        snapshot.input_capabilities = self.input_capabilities(&key.session);
        self.decorate_cold_reading(&key.session, &mut snapshot);
        snapshot.read_state = self.session_read_state(&key.session, &snapshot.conversation);
        if matches!(snapshot.read_state.unread, octarium_api::UnreadCount::Count(0)) {
            snapshot.summary.unread_activity = false;
        }
        self.decorate_agent_settings(&key.session, &mut snapshot.settings);
        Ok(snapshot)
    }

    pub(crate) fn input_capabilities(
        &self,
        id: &SessionId,
    ) -> Option<octarium_api::snapshots::InputCapabilities> {
        use octarium_agent_protocol::Capability;
        self.state
            .services
            .runtime()
            .session_profile(id)
            .map(|profile| {
                let capabilities = profile.capabilities();
                octarium_api::snapshots::InputCapabilities::new(
                    capabilities.supports(Capability::QueueSteering),
                    capabilities.supports(Capability::QueueFollowUp),
                    capabilities.supports(Capability::Compaction),
                )
                .with_command_targets(capabilities.supports(Capability::CommandTargets))
                .with_queue_resume(capabilities.supports(Capability::QueueResume))
                .with_settings(
                    capabilities.supports(Capability::ModelSwitch),
                    capabilities.supports(Capability::ThinkingLevels),
                )
            })
    }

    pub(crate) fn decorate_agent_settings(
        &self,
        id: &SessionId,
        settings: &mut octarium_api::snapshots::SettingsSnapshot,
    ) {
        settings.session_settings_required = self
            .state
            .services
            .runtime()
            .session_profile(id)
            .is_some_and(|profile| {
                profile.settings_discovery() == octarium_agent_protocol::SettingsDiscovery::Session
            });
        if let Some(directory) = self.state.services.runtime().agent_directory() {
            settings.agent = directory.key(id).ok().map(|key| key.as_str().to_owned());
            settings.agents = directory.descriptors();
            settings.project = self
                .state
                .services
                .registry
                .registered(&self.state.services.workspace().workspace)
                .map(|(_, project)| project.id);
            settings.project_agent = self
                .state
                .services
                .registry
                .registered(&self.state.services.workspace().workspace)
                .and_then(|(_, project)| {
                    self.state
                        .services
                        .registry
                        .project_agent(&project.id, directory.default_key().as_str())
                        .ok()
                });
        }
        let key = SessionKey {
            workspace: self.state.services.workspace().clone(),
            session: id.clone(),
        };
        let resource = self.state.sessions.get(id);
        let starting = self.state.services.runtime.start_reservation(id).is_some()
            || resource.is_some_and(|resource| {
                resource.runtime_state() == &crate::domain::RuntimeState::Starting
            });
        project_settings_controls(
            settings,
            self.input_capabilities(id),
            resource.map(|resource| resource.conversation()),
            &key,
            resource.is_some_and(|resource| resource.runtime_generation().is_some()),
            starting,
        );
        if settings.controls.options.is_none()
            && let Some(resource) = resource
        {
            settings.controls.options = octarium_api::snapshots::offline_options_control(
                &resource.settings.catalog_options,
                &resource.settings.local_options,
            );
        }
        settings.controls.agent = self.draft_agent_control(&key, settings);
    }
}

/// Build the observer projection of one authoritative session resource. The
/// projection excludes unsubmitted client drafts; the transcript stamps are the
/// production revision's own snapshot.
///
/// The caller supplies the observation scope and the separately owned opening,
/// extension, editor and preparation facts. This immutable projection grants no
/// execution authority and never exposes the resource's mutable state.
pub fn session_snapshot(
    resource: &SessionResource,
    key: &SessionKey,
    service: &ServiceId,
    opening: Option<octarium_api::snapshots::OpeningSnapshot>,
    extension_request_version: Option<octarium_api::identity::ExtensionRequestVersion>,
    editor_text: Option<octarium_api::snapshots::EditorTextObservation>,
    transition_prepared: bool,
) -> SessionSnapshot {
    SessionSnapshot {
        reading_window: None,
        read_state: SessionReadState::default(),
        key: key.clone(),
        summary: resource.summary().clone(),
        opening,
        generation: resource.runtime_generation(),
        input_capabilities: None,
        permissions: resource.permissions().to_vec(),
        permission_timeout: resource.permission_timeout().cloned(),
        commands: resource.command_inventory().map(|inventory| {
            octarium_api::snapshots::SessionCommandInventory::new(
                resource.command_inventory_version(),
                inventory
                    .commands
                    .iter()
                    .map(|command| octarium_api::queries::SessionCommand {
                        name: command.name.clone(),
                        description: command.description.clone(),
                        input_hint: command.input_hint.clone(),
                        source: command.source.clone(),
                    })
                    .collect(),
            )
        }),
        transition_prepared,
        extension_request_version,
        editor_text,
        revision: resource.transcript_revision().sources,
        transcript: resource.transcript_revision().snapshot(),
        conversation: {
            use octarium_domain::session::projection::{ConversationSnapshot, WorkCompletion};
            let state = resource.conversation();
            let mut snapshot = ConversationSnapshot::from(state);
            snapshot.work_completion = WorkCompletion::observe(state, resource.runtime_state());
            snapshot
        },
        settings: settings_snapshot(resource, key, service),
        runtime: resource.runtime_state().clone(),
        queue: Vec::new(),
        queue_state: resource.queue_state(),
    }
}

pub(crate) fn settings_snapshot(
    resource: &SessionResource,
    key: &SessionKey,
    service: &ServiceId,
) -> octarium_api::snapshots::SettingsSnapshot {
    let settings = &resource.settings;
    octarium_api::snapshots::SettingsSnapshot {
        controls: Default::default(),
        agent: None,
        project_agent: None,
        project: None,
        agents: Vec::new(),
        local: settings.local.as_ref().map(selection_from_snapshot),
        recorded_model: settings.recorded_model().map(model_choice),
        recorded: settings
            .recorded
            .as_ref()
            .map(|recorded| octarium_api::snapshots::Selection {
                model: recorded.model.as_ref().map(model_choice),
                selected_model: None,
                thinking: recorded
                    .thinking
                    .as_ref()
                    .map(|level| octarium_api::commands::ThinkingChoice(level.as_str().to_owned())),
            }),
        confirmed: settings
            .runtime_confirmed
            .then_some(settings.confirmed.as_ref())
            .flatten()
            .map(selection_from_snapshot),
        confirmed_lease: settings
            .runtime_confirmed
            .then(|| resource.runtime_generation())
            .flatten()
            .map(|generation| octarium_api::identity::RuntimeLease {
                service: service.clone(),
                session: key.clone(),
                generation,
            }),
        context: settings.context,
        session_settings_required: false,
        session_settings: settings
            .runtime_confirmed
            .then_some(settings.confirmed.as_ref())
            .flatten()
            .and_then(|selection| selection.settings.as_ref())
            .map(|facts| {
                octarium_api::snapshots::SessionSettingsAvailability::new(
                    facts.revision,
                    facts.model_available,
                    facts.thinking_available,
                )
                .with_input(facts.input)
                .with_choices(facts.model_choices.clone(), facts.thinking_choices.clone())
                .with_options(facts.options.clone())
            }),
        models: settings
            .models
            .iter()
            .map(|model| {
                let mut option = model_option(model);
                // Runtime levels take precedence for their exact model; the offline
                // catalog supplies capabilities for other initial model choices.
                let levels = if settings.levels_model.as_ref() == Some(&model.identity()) {
                    Some(&settings.levels)
                } else {
                    settings
                        .local_capabilities
                        .iter()
                        .find(|c| c.model == model.identity())
                        .map(|c| &c.levels)
                };
                option.levels = levels
                    .into_iter()
                    .flatten()
                    .map(|level| octarium_api::commands::ThinkingChoice(level.as_str().to_owned()))
                    .collect();
                option
            })
            .collect(),
        levels_model: settings.levels_model.as_ref().map(model_choice),
        levels: settings
            .levels
            .iter()
            .map(|level| octarium_api::commands::ThinkingChoice(level.as_str().to_owned()))
            .collect(),
        pending: settings.operation.is_some(),
        operation: settings.operation.as_ref().map(|operation| {
            use octarium_api::snapshots::{SettingsProgress, SettingsStage};
            SettingsProgress {
                stage: match operation.stage {
                    crate::sessions::SettingsStage::Loading => SettingsStage::Loading,
                    crate::sessions::SettingsStage::Setting => SettingsStage::Setting,
                    crate::sessions::SettingsStage::Synchronizing => SettingsStage::Synchronizing,
                },
                state_done: operation.state_done,
                levels_done: operation.levels_done,
                history_done: operation.history_done,
            }
        }),
        local_explicit: settings.local_explicit,
        catalog_loading: settings.catalog_loading,
        catalog_loaded: settings.catalog_loaded,
        catalog_error: settings.catalog_error.clone(),
        failure: settings.failure.as_ref().map(|failure| {
            use crate::sessions::SettingsFailureKind;
            let code = match failure.kind {
                SettingsFailureKind::Read => ErrorCode::ReadFailed,
                SettingsFailureKind::Rejected => ErrorCode::Rejected,
                SettingsFailureKind::Sync => ErrorCode::SynchronizationFailed,
                SettingsFailureKind::UnknownOutcome => ErrorCode::UnknownOutcome,
                SettingsFailureKind::Busy => ErrorCode::Busy,
            };
            let mut error = BackendError::new(code, failure.detail.clone());
            error.resource = Some(Box::new(ResourceKey::Session(key.clone())));
            error
        }),
    }
}

pub(in crate::backend) fn selection_from_snapshot(
    selection: &octarium_agent_protocol::SessionSelection,
) -> octarium_api::snapshots::Selection {
    octarium_api::snapshots::Selection {
        model: selection.model.as_ref().map(model_choice_from_available),
        selected_model: selection.model.as_ref().map(|model| {
            octarium_api::snapshots::SelectedModel {
                identity: model_choice_from_available(model),
                name: model.name.clone(),
                reasoning: model.reasoning,
                context_window: model_context_window(model),
            }
        }),
        thinking: selection
            .thinking_level
            .as_ref()
            .map(|level| octarium_api::commands::ThinkingChoice(level.as_str().to_owned())),
    }
}

fn model_choice(
    model: &octarium_agent_protocol::ModelIdentity,
) -> octarium_api::commands::ModelChoice {
    octarium_api::commands::ModelChoice {
        provider: model.provider.clone(),
        id: model.id.clone(),
    }
}

fn model_choice_from_available(
    model: &octarium_agent_protocol::AvailableModel,
) -> octarium_api::commands::ModelChoice {
    octarium_api::commands::ModelChoice {
        provider: model.provider.clone(),
        id: model.id.clone(),
    }
}

pub(in crate::backend) fn model_option(
    model: &octarium_agent_protocol::AvailableModel,
) -> octarium_api::snapshots::ModelOption {
    octarium_api::snapshots::ModelOption {
        supports_image_input: model.supports_image_input(),
        identity: model_choice_from_available(model),
        name: model.name.clone(),
        reasoning: model.reasoning,
        context_window: model_context_window(model),
        // Per-model levels are read from the runtime's level catalog, not the
        // model metadata map; the composed owner fills them on sync.
        levels: Vec::new(),
    }
}

fn model_context_window(model: &octarium_agent_protocol::AvailableModel) -> Option<u64> {
    model
        .metadata
        .get("contextWindow")
        .and_then(serde_json::Value::as_u64)
}

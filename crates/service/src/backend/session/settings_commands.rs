//! Session settings commands: catalog refresh, local defaults and explicit setters.
//!
//! Settings are staged against the displayed runtime and revision; a stale or ambiguous outcome
//! is refused rather than retried implicitly.

use std::time::Instant;

use morino_agent_protocol::{
    AgentRuntimeHost, Capability, ModelIdentity, SessionIntent, SessionSelection,
    SettingsDiscovery, ThinkingLevel,
};
use morino_api::{
    BackendError, ErrorCode,
    commands::{CommandResult, SettingsChange, SettingsIntent, ThinkingChoice},
    identity::{ResourceKey, SessionKey},
};
use morino_domain::{SessionId, session::presentation::ClosePhase};
use morino_sessions::{
    SessionSettings, SettingsFailureKind, SettingsStage,
    service::{ExecutionFeedback, ExecutionReady},
};

use super::feedback_error;
use crate::backend::LocalBackendWorker;

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn settings(
        &mut self,
        session: SessionKey,
        intent: SettingsIntent,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&session)?;
        if self.reserved_start_pending(&session.session) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "reserved startup owns the original settings",
            ));
        }
        let intent = match intent {
            SettingsIntent::SwitchDraftAgent {
                incarnation,
                membership_epoch,
                agent,
            } => {
                return self.switch_draft_agent(&session, incarnation, membership_epoch, &agent);
            }
            SettingsIntent::Fenced { fence, change } => {
                if fence.lease.session != session {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "Settings belong to another session",
                    ));
                }
                self.validate_lease(&fence.lease)?;
                let valid = self
                    .state
                    .sessions
                    .sessions
                    .get(&session.session)
                    .is_some_and(|resource| {
                        resource.settings.runtime_confirmed
                            && resource
                                .settings
                                .confirmed
                                .as_ref()
                                .and_then(|selection| selection.settings.as_ref())
                                .is_some_and(|facts| facts.revision == fence.revision)
                    });
                if !valid {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "Session settings changed; choose again from the current options",
                    ));
                }
                match change {
                    SettingsChange::Model(choice) => SettingsIntent::Model(choice),
                    SettingsChange::Thinking(choice) => SettingsIntent::Thinking(choice),
                    SettingsChange::Option(choice) => SettingsIntent::Option(choice),
                }
            }
            SettingsIntent::Option(change) => {
                if self
                    .state
                    .services
                    .runtime
                    .generation(&session.session)
                    .is_some()
                {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "Session options require the displayed runtime and revision",
                    ));
                }
                SettingsIntent::Option(change)
            }
            intent @ (SettingsIntent::Model(_) | SettingsIntent::Thinking(_)) => {
                if self
                    .state
                    .services
                    .runtime
                    .session_profile(&session.session)
                    .is_some_and(|profile| {
                        profile.settings_discovery() == SettingsDiscovery::Session
                    })
                {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "Session-discovered settings require the displayed runtime and revision",
                    ));
                }
                intent
            }
            intent => intent,
        };
        let bootstrap_model = {
            let resource = self
                .state
                .sessions
                .sessions
                .get(&session.session)
                .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
            matches!(intent, SettingsIntent::Model(_))
                && resource.settings.bootstrap_read.as_ref().is_some_and(
                    |(generation, context, request)| {
                        self.state.services.runtime.generation(&session.session)
                            == Some(*generation)
                            && resource.settings.context == *context
                            && self.state.services.runtime.has_settings_read(
                                &session.session,
                                request,
                                *context,
                            )
                    },
                )
                && resource.settings.confirmed.is_none()
                && resource.settings.failure.is_none()
                && !resource.settings.catalog_loading
                && matches!(resource.close_phase(), ClosePhase::Open)
                && !resource.workspace_switch_prepared()
                && resource.settings.operation.as_ref().is_some_and(|op| {
                    op.stage == SettingsStage::Synchronizing
                        && !op.state_done
                        && !op.levels_done
                        && !op.history_done
                })
        };
        {
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&session.session)
                .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
            // Validate lifecycle: a settled settings operation is single-flight.
            if resource.settings.operation.is_some()
                && !bootstrap_model
                && !(resource.settings.catalog_loading
                    && matches!(intent, SettingsIntent::Refresh | SettingsIntent::Retry))
            {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "a settings operation is already in flight",
                ));
            }
        }
        if self
            .state
            .services
            .runtime
            .generation(&session.session)
            .is_none()
        {
            if self.state.services.runtime.is_starting(&session.session) {
                return Err(BackendError::new(
                    ErrorCode::Starting,
                    "runtime start is in flight",
                ));
            }
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&session.session)
                .expect("validated open");
            if matches!(
                intent,
                SettingsIntent::Model(_) | SettingsIntent::Thinking(_)
            ) && resource.settings.failure.as_ref().is_some_and(|failure| {
                matches!(
                    failure.kind,
                    SettingsFailureKind::Sync | SettingsFailureKind::UnknownOutcome
                )
            }) {
                // Refusing a new choice must retain the accepted setter's
                // failure and confirmation until explicit recovery.
                self.publish_session(&session.session)?;
                let mut error = BackendError::new(
                    ErrorCode::Busy,
                    "Refresh or retry settings before changing the local selection",
                );
                error.resource = Some(Box::new(ResourceKey::Session(session.clone())));
                return Err(error);
            }
            if !matches!(resource.close_phase(), ClosePhase::Open)
                || resource.workspace_switch_prepared()
            {
                resource.settings.fail(
                    SettingsFailureKind::Busy,
                    "Session is closing or switching workspace",
                );
                self.publish_session(&session.session)?;
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "Session is closing or switching workspace",
                ));
            }
            if matches!(
                intent,
                SettingsIntent::Model(_) | SettingsIntent::Thinking(_) | SettingsIntent::Option(_)
            ) {
                return self.apply_local_choice(&session, intent);
            }
        }
        match intent {
            SettingsIntent::Fenced { .. } | SettingsIntent::SwitchDraftAgent { .. } => {
                unreachable!("settings intent normalized before admission")
            }
            SettingsIntent::Refresh | SettingsIntent::Retry => {
                self.state
                    .services
                    .runtime
                    .revoke_queue_dispatch(&session.session);
                let result = if self
                    .state
                    .services
                    .runtime
                    .generation(&session.session)
                    .is_some()
                {
                    self.refresh_attached_settings(&session)
                } else {
                    // Read the workspace's offline model/thinking catalog without
                    // starting Pi, then publish the refreshed snapshot. A read
                    // failure is recorded on the settings and reported as a typed
                    // error rather than a fabricated success.
                    self.refresh_settings_catalog(&session)
                };
                if result.is_ok() {
                    self.state
                        .sessions
                        .sessions
                        .get_mut(&session.session)
                        .expect("validated session")
                        .settings
                        .arm_explicit_recovery();
                }
                result
            }
            SettingsIntent::Model(choice) => {
                let identity = ModelIdentity {
                    provider: choice.provider.clone(),
                    id: choice.id.clone(),
                };
                self.apply_setter_command(
                    &session,
                    SessionIntent::SetModel { model: identity },
                    "model change was refused",
                )
            }
            SettingsIntent::Option(choice) => self.apply_setter_command(
                &session,
                SessionIntent::SetOption(choice),
                "session option change was refused",
            ),
            SettingsIntent::Thinking(ThinkingChoice(level)) => {
                let parsed = ThinkingLevel::from(level.clone());
                self.apply_setter_command(
                    &session,
                    SessionIntent::SetThinking { level: parsed },
                    "thinking change was refused",
                )
            }
        }
    }

    fn apply_local_choice(
        &mut self,
        session: &SessionKey,
        intent: SettingsIntent,
    ) -> Result<CommandResult, BackendError> {
        let thinking_supported = self
            .state
            .services
            .runtime
            .session_profile(&session.session)
            .as_ref()
            .is_none_or(|profile| profile.capabilities().supports(Capability::ThinkingLevels));
        let prompt_waits_for_reads = self.prompt_waits_for_reads(&session.session);
        let cached_catalog = self
            .workspace_root(&session.workspace)
            .ok()
            .and_then(|root| {
                self.state
                    .services
                    .runtime
                    .session_catalog(&session.session)
                    .ok()
                    .and_then(|catalog| catalog.cached_model_catalog(&root))
            });
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&session.session)
            .expect("validated open");
        if !matches!(resource.close_phase(), ClosePhase::Open)
            || resource.workspace_switch_prepared()
            || resource.has_active_work()
            || resource.settings.catalog_loading
            || self
                .state
                .services
                .runtime
                .deferred_prompt(&session.session)
                .is_some()
                && !prompt_waits_for_reads
        {
            resource
                .settings
                .fail(SettingsFailureKind::Busy, "Wait until the session settles");
            self.publish_session(&session.session)?;
            return Err(BackendError::new(
                ErrorCode::Busy,
                "Wait until the session settles",
            ));
        }
        if resource
            .settings
            .local
            .as_ref()
            .is_some_and(|selection| selection.settings.is_some())
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "Connect the session before changing session-discovered settings",
            ));
        }
        if matches!(intent, SettingsIntent::Thinking(_)) && !thinking_supported {
            return Err(feedback_error(
                session,
                ExecutionFeedback::Unsupported {
                    capability: Capability::ThinkingLevels,
                },
            ));
        }
        let mut next = resource.settings.clone();
        if next.catalog_loaded
            && let Some(fresh) = cached_catalog
        {
            next.models = fresh.models;
            next.local_capabilities = fresh.capabilities;
            next.local_default = Some(fresh.default);
            next.catalog_options = fresh.session_options;
            if !next.catalog_options.is_empty() {
                next.local_options.retain(|change| {
                    next.catalog_options
                        .iter()
                        .any(|option| option.id == change.id && option.accepts(&change.value))
                });
            }
            if matches!(intent, SettingsIntent::Thinking(_)) {
                next.sync_local_levels();
            }
        }
        let settings = &mut next;
        let option_only = matches!(&intent, SettingsIntent::Option(_));
        let result = match intent {
            SettingsIntent::Option(change) => settings.set_local_option(change),
            SettingsIntent::Model(choice) => {
                let identity = ModelIdentity {
                    provider: choice.provider,
                    id: choice.id,
                };
                let model = settings
                    .models
                    .iter()
                    .find(|m| m.identity() == identity)
                    .cloned();
                let capability = settings
                    .local_capabilities
                    .iter()
                    .find(|c| c.model == identity);
                match (model, capability) {
                    // The catalog owns the level vocabulary: a default it lists is
                    // selectable even when the agent names levels opaquely (ACP).
                    (Some(model), Some(capability))
                        if thinking_supported
                            && !capability.levels.is_empty()
                            && capability.levels.contains(&capability.default_thinking) =>
                    {
                        settings.local = Some(SessionSelection {
                            session_id: session.session.0.clone(),
                            model: Some(model),
                            thinking_level: Some(capability.default_thinking.clone()),
                            settings: None,
                            is_streaming: None,
                            is_compacting: None,
                            session_name: None,
                            session_file: None,
                        });
                        settings.sync_local_levels();
                        Ok(())
                    }
                    // A known model is always selectable. A catalog that names no
                    // usable default level for it (ACP scopes levels to the model
                    // it has selected, and states `off` for models with none)
                    // chooses the model alone; the agent reports the level it
                    // actually applies once the session is live.
                    (Some(model), _) => {
                        settings.local = Some(SessionSelection {
                            session_id: session.session.0.clone(),
                            model: Some(model),
                            thinking_level: None,
                            ..Default::default()
                        });
                        settings.levels.clear();
                        settings.levels_model = None;
                        Ok(())
                    }
                    (None, _) => Err("Model is not in the offline catalog".to_owned()),
                }
            }
            SettingsIntent::Thinking(ThinkingChoice(level)) => {
                let level = ThinkingLevel::from(level);
                let model = settings.local.as_ref().and_then(|s| s.model.as_ref());
                // The catalog is the authority for what this model offers; ACP
                // names its levels opaquely, so a canonical name is not required.
                if settings.levels.contains(&level)
                    && model.is_some_and(|m| Some(m.identity()) == settings.levels_model)
                {
                    settings
                        .local
                        .as_mut()
                        .expect("validated selection")
                        .thinking_level = Some(level);
                    Ok(())
                } else {
                    Err("Thinking level is unavailable for this model".to_owned())
                }
            }
            _ => unreachable!(),
        };
        if let Err(message) = result {
            resource
                .settings
                .fail(SettingsFailureKind::Rejected, message.clone());
            self.publish_session(&session.session)?;
            let mut error = BackendError::new(ErrorCode::Rejected, message);
            error.resource = Some(Box::new(ResourceKey::Session(session.clone())));
            return Err(error);
        }
        if !option_only {
            settings.local_explicit = true;
            settings.runtime_confirmed = false;
        }
        settings.failure = None;
        self.persist_composer(&session.session, &next)?;
        self.state
            .sessions
            .get_mut(&session.session)
            .expect("retained")
            .settings = next;
        self.publish_session(&session.session)?;
        Ok(CommandResult::Applied { revision: 0 })
    }

    fn persist_composer(
        &self,
        id: &SessionId,
        settings: &SessionSettings,
    ) -> Result<(), BackendError> {
        // Direct, unscoped runtime hosts have no durable workspace membership.
        if let Some(epoch) = self
            .state
            .services
            .reading
            .residents
            .get(id)
            .and_then(|resident| resident.membership_epoch)
        {
            self.state.services.registry.set_session_composer(
                id,
                epoch,
                settings.composer_settings(),
            )?;
        }
        Ok(())
    }

    pub(super) fn finish_settings_read(&mut self, id: &SessionId) {
        let Some(resource) = self.state.sessions.get_mut(id) else {
            return;
        };
        if resource.settings.finish_if_ready()
            && let Err(error) =
                self.persist_composer(id, &self.state.sessions.sessions[id].settings)
        {
            self.state
                .sessions
                .get_mut(id)
                .expect("retained")
                .settings
                .fail(SettingsFailureKind::Read, error.detail);
        }
    }

    /// Reads the workspace's offline model/thinking catalog without starting Pi
    /// and adopts it into the session settings. A read failure is recorded as a
    /// typed settings failure; a success replaces the catalog and re-derives
    /// the local selection.
    fn refresh_settings_catalog(
        &mut self,
        session: &SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.start_opening_catalog(session)
    }

    /// Delivers one settings setter after ensuring a live generation. A start in
    /// flight is a typed `Starting` refusal rather than an accepted command the
    /// service cannot yet deliver; a delivery refusal records a settings
    /// failure and returns the typed error.
    fn apply_setter_command(
        &mut self,
        session: &SessionKey,
        command: SessionIntent,
        refusal: &str,
    ) -> Result<CommandResult, BackendError> {
        if let Some(resource) = self.state.sessions.get(&session.session) {
            let settings = &resource.settings;
            if settings.uncertain() {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "The previous settings outcome is unknown; recover it before changing settings",
                ));
            }
            if matches!(command, SessionIntent::SetOption(_))
                && (!settings.runtime_confirmed
                    || settings
                        .confirmed
                        .as_ref()
                        .is_none_or(|selection| selection.settings.is_none()))
            {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "Session options require live discovery",
                ));
            }
            if let Some(facts) = settings
                .confirmed
                .as_ref()
                .filter(|_| settings.runtime_confirmed)
                .and_then(|selection| selection.settings.as_ref())
            {
                let available = match &command {
                    SessionIntent::SetModel { model } => {
                        facts.model_available
                            && facts
                                .models
                                .iter()
                                .any(|option| option.identity() == *model)
                    }
                    SessionIntent::SetThinking { level } => {
                        facts.thinking_available && facts.thinking_levels.contains(level)
                    }
                    SessionIntent::SetOption(change) => facts
                        .options
                        .iter()
                        .any(|option| option.id == change.id && option.accepts(&change.value)),
                    _ => true,
                };
                if !available {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "The setting is no longer advertised by this session",
                    ));
                }
            }
        }
        self.state
            .services
            .runtime
            .runtime_intent_guard(&session.session)
            .map_err(|feedback| feedback_error(session, feedback))?;
        self.state
            .services
            .runtime
            .validate_intent(&session.session, &command)
            .map_err(|error| feedback_error(session, error.into()))?;
        self.lock_draft_agent(session);
        if !self.prepare_cold_runtime(session)? {
            return Err(BackendError::new(
                ErrorCode::Starting,
                "Saved history is being prepared",
            ));
        }
        let readiness = self
            .state
            .services
            .runtime
            .ensure_runtime(&session.session, self.startup_selection(&session.session))
            .map_err(|feedback| feedback_error(session, feedback))?;
        if readiness == ExecutionReady::Starting {
            return Err(BackendError::new(
                ErrorCode::Starting,
                "runtime start is in flight",
            ));
        }
        self.sync_session_runtimes();
        self.state
            .services
            .runtime
            .revoke_queue_dispatch(&session.session);
        if let Some(resource) = self.state.sessions.get_mut(&session.session) {
            let context = resource
                .settings
                .begin(SettingsStage::Setting, Instant::now());
            resource.settings.operation.as_mut().expect("begun").setter = Some(command.clone());
            self.state
                .services
                .runtime
                .set_settings_context(&session.session, context);
        }
        let result = self
            .state
            .services
            .runtime
            .send_settings_setter(&session.session, command)
            .map_err(|feedback| {
                if let Some(resource) = self.state.sessions.get_mut(&session.session) {
                    resource.settings.fail(
                        if feedback == ExecutionFeedback::Busy {
                            SettingsFailureKind::Busy
                        } else {
                            SettingsFailureKind::Rejected
                        },
                        refusal,
                    );
                }
                feedback_error(session, feedback)
            });
        self.publish_session(&session.session)?;
        result?;
        Ok(CommandResult::Applied { revision: 0 })
    }
}

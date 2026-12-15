//! Composer settings projection shared by snapshot queries, events and fixtures.
use octarium_api::{
    ErrorCode,
    commands::{SessionSettingsFence, SettingsChange, SettingsIntent, ThinkingChoice},
    snapshots::{
        InputCapabilities, SettingAction, SettingChoice, SettingConnection, SettingControl,
        SettingsControls, SettingsSnapshot,
    },
};

/// Resolve all capability and adapter policy before the client paints a slot.
/// The backend still validates every returned action at command admission.
pub fn project_settings_controls(
    settings: &mut SettingsSnapshot,
    capabilities: Option<InputCapabilities>,
    conversation: Option<&octarium_domain::session::projection::ConversationState>,
    key: &octarium_api::identity::SessionKey,
    attached: bool,
    starting: bool,
) {
    let ready = !settings.pending
        && settings.operation.is_none()
        && !settings.catalog_loading
        && !settings.failure.as_ref().is_some_and(|error| {
            matches!(
                error.code,
                ErrorCode::SynchronizationFailed | ErrorCode::UnknownOutcome
            )
        });
    let mut controls = SettingsControls::default();
    if !settings.agents.is_empty() {
        let choices = settings
            .project
            .as_ref()
            .map(|project| {
                settings
                    .agents
                    .iter()
                    .map(|agent| {
                        let mut choice = SettingChoice::new(
                            format!("session-agent-option-{}", agent.key),
                            &agent.name,
                            SettingAction::NewAgentSession {
                                project: project.clone(),
                                agent: agent.key.clone(),
                            },
                        );
                        choice.selected = settings.agent.as_ref() == Some(&agent.key);
                        choice.enabled = agent.available && !choice.selected;
                        choice.description = agent.unavailable_reason.clone();
                        choice
                    })
                    .collect()
            })
            .unwrap_or_default();
        let value = settings
            .agents
            .iter()
            .find(|agent| Some(&agent.key) == settings.agent.as_ref())
            .map(|agent| agent.name.clone())
            .or_else(|| settings.agent.clone())
            .unwrap_or_default();
        controls.agent = Some(SettingControl::new(
            value,
            settings.project.is_some(),
            choices,
        ));
    }
    if settings.session_settings_required && settings.confirmed_lease.is_none() {
        let loading = settings.pending
            || settings.operation.is_some()
            || starting
            || (attached && settings.failure.is_none());
        let action = if attached {
            SettingAction::Settings(SettingsIntent::Retry)
        } else {
            SettingAction::EnsureRuntime {
                session: key.clone(),
            }
        };
        controls.connect = Some(SettingConnection::new(
            action,
            !loading,
            loading,
            settings.failure.as_ref().map(user_facing_setting_failure),
        ));
        settings.controls = controls;
        return;
    }
    let facts = settings.session_settings.as_ref();
    let capability = capabilities.unwrap_or_default();
    let model_visible = facts.map_or(capability.model_switch, |facts| facts.model_available);
    let off_only = settings.levels == [ThinkingChoice("off".into())]
        && settings
            .displayed()
            .and_then(|selection| selection.selected_model.as_ref())
            .is_some_and(|model| !model.reasoning);
    let thinking_visible = facts.map_or(capability.thinking_levels && !off_only, |facts| {
        facts.thinking_available
    });
    let action = |change: SettingsChange| {
        let intent = match (facts, &settings.confirmed_lease) {
            (Some(facts), Some(lease)) => SettingsIntent::Fenced {
                fence: SessionSettingsFence::new(lease.clone(), facts.revision),
                change,
            },
            _ => match change {
                SettingsChange::Model(value) => SettingsIntent::Model(value),
                SettingsChange::Thinking(value) => SettingsIntent::Thinking(value),
                SettingsChange::Option(value) => SettingsIntent::Option(value),
            },
        };
        SettingAction::Settings(intent)
    };
    if model_visible {
        let selection = settings.displayed();
        let historical_model = conversation.and_then(|state| {
            Some(octarium_api::commands::ModelChoice {
                provider: state.current_provider.clone()?,
                id: state.current_model.clone()?,
            })
        });
        let selected = selection
            .and_then(|selection| selection.model.as_ref())
            .or(settings.recorded_model.as_ref())
            .or(historical_model.as_ref());
        let metadata = selection.and_then(|selection| selection.selected_model.as_ref());
        let advertised_value = selected.and_then(|pair| {
            facts.and_then(|facts| {
                facts
                    .model_choices
                    .iter()
                    .find(|choice| choice.value == pair.id)
            })
        });
        let value = advertised_value
            .map(|choice| choice.label.clone())
            .or_else(|| metadata.map(|model| model.name.clone()))
            .or_else(|| selected.map(|pair| settings.model_name(pair).to_owned()))
            .unwrap_or_default();
        let choices = settings
            .models
            .iter()
            .map(|model| {
                let advertised = facts.and_then(|facts| {
                    facts
                        .model_choices
                        .iter()
                        .find(|choice| choice.value == model.identity.id)
                });
                let mut choice = model.setting_choice(
                    selected,
                    action(SettingsChange::Model(model.identity.clone())),
                );
                if facts.is_some() {
                    choice.group = advertised.and_then(|choice| choice.group.clone());
                }
                if let Some(advertised) = advertised {
                    choice.label.clone_from(&advertised.label);
                    if advertised.description.is_some() {
                        choice.description.clone_from(&advertised.description);
                    }
                }
                choice
            })
            .collect();
        let mut control = SettingControl::new(
            value,
            ready && (!settings.session_settings_required || settings.confirmed_lease.is_some()),
            choices,
        );
        control.loading = settings.catalog_loading;
        control.error = settings.catalog_error.clone();
        control.description =
            selected.map(|pair| format!("{} / {} ({})", pair.provider, control.value, pair.id));
        controls.model = Some(control);
    }
    if thinking_visible {
        let historical_thinking = conversation
            .and_then(|state| state.current_thinking_level.as_ref())
            .map(|value| ThinkingChoice(value.clone()));
        let selected = settings
            .displayed()
            .and_then(|selection| selection.thinking.as_ref())
            .or(historical_thinking.as_ref());
        let advertised = |level: &ThinkingChoice| {
            facts.and_then(|facts| {
                facts
                    .thinking_choices
                    .iter()
                    .find(|choice| choice.value == level.0)
            })
        };
        let label = |level: &ThinkingChoice| {
            advertised(level)
                .map(|choice| choice.label.clone())
                .unwrap_or_else(|| level.display_label().to_owned())
        };
        let model_matches = settings.levels_model.as_ref().is_some_and(|model| {
            settings
                .displayed()
                .and_then(|selection| selection.model.as_ref())
                == Some(model)
        });
        let enabled = ready
            && facts.map_or(model_matches && !off_only, |_| {
                settings.confirmed_lease.is_some()
            });
        let choices = settings
            .levels
            .iter()
            .map(|level| {
                let mut choice = SettingChoice::new(
                    format!("session-thinking-option-{}", level.0),
                    label(level),
                    action(SettingsChange::Thinking(level.clone())),
                );
                choice.selected = selected == Some(level);
                choice.enabled = facts.is_some() || level.known_label().is_some();
                choice.tooltip = advertised(level).and_then(|choice| choice.description.clone());
                choice.group = advertised(level).and_then(|choice| choice.group.clone());
                choice
            })
            .collect();
        controls.thinking = Some(SettingControl::new(
            selected.map(label).unwrap_or_default(),
            enabled,
            choices,
        ));
    }
    if let Some(facts) = facts.filter(|facts| !facts.options.is_empty()) {
        // One toolbar control carries the agent's own selects: the mode and any
        // further select options it advertises. Booleans need a dedicated toggle
        // whose labels the client localizes, so they stay out of this list.
        let selects: Vec<&octarium_domain::session::settings::SessionOption> = facts
            .options
            .iter()
            .filter(|option| {
                option.kind == octarium_domain::session::settings::SessionOptionKind::Select
            })
            .collect();
        let choices: Vec<SettingChoice> = selects
            .iter()
            .flat_map(|option| {
                let action = &action;
                let duplicate = selects
                    .iter()
                    .filter(|other| other.label == option.label)
                    .count()
                    > 1;
                let group = if duplicate {
                    format!("{} ({})", option.label, option.id)
                } else {
                    option.label.clone()
                };
                option.choices.iter().map(move |candidate| {
                    let mut choice = SettingChoice::new(
                        format!(
                            "session-option-{}-{}-{}",
                            option.id.len(),
                            option.id,
                            candidate.value
                        ),
                        &candidate.label,
                        action(SettingsChange::Option(
                            octarium_domain::session::settings::SessionOptionChange::new(
                                &option.id,
                                &candidate.value,
                            ),
                        )),
                    );
                    choice.group = Some(match &candidate.group {
                        Some(subgroup) => format!("{group} / {subgroup}"),
                        None => group.clone(),
                    });
                    choice.description = candidate
                        .description
                        .clone()
                        .or_else(|| option.description.clone());
                    choice.selected = candidate.value == option.current;
                    choice
                })
            })
            .collect();
        // The trigger names the mode when one is advertised, else the first
        // select: an empty trigger would read as a control with no value.
        let primary = selects
            .iter()
            .find(|option| option.category.as_deref() == Some("mode"))
            .or_else(|| selects.first());
        let value = primary
            .and_then(|option| {
                option
                    .choices
                    .iter()
                    .find(|choice| choice.value == option.current)
                    .map(|choice| choice.label.clone())
                    .or_else(|| Some(option.current.clone()))
            })
            .unwrap_or_default();
        if !choices.is_empty() {
            controls.options = Some(SettingControl::new(
                value,
                ready && settings.confirmed_lease.is_some(),
                choices,
            ));
        }
    }
    if !settings.session_settings_required {
        controls.refresh = Some(SettingsIntent::Refresh);
    }
    if settings.failure.is_some() || settings.catalog_error.is_some() {
        controls.retry = Some(SettingConnection::new(
            SettingAction::Settings(if settings.session_settings_required {
                SettingsIntent::Retry
            } else {
                SettingsIntent::Refresh
            }),
            settings.operation.is_none() && !settings.pending,
            settings.pending,
            settings
                .failure
                .as_ref()
                .map(user_facing_setting_failure)
                .or_else(|| settings.catalog_error.clone()),
        ));
    }
    settings.controls = controls;
}

fn user_facing_setting_failure(failure: &octarium_api::BackendError) -> String {
    let lower = failure.detail.to_ascii_lowercase();
    if lower.contains("auth_required") || lower.contains("authentication") {
        return "Sign in to the agent again and retry.".into();
    }
    if matches!(
        failure.code,
        ErrorCode::StaleGeneration | ErrorCode::StaleRevision | ErrorCode::NotRunning
    ) || lower.contains("stalegeneration")
        || lower.contains("runtimelease")
        || lower.contains("generation mismatch")
        || lower.contains("runtime ownership")
        || lower.contains("incarnation mismatch")
        || lower.contains("queue custody")
        || lower.contains("internal transport error")
    {
        return match failure.code {
            ErrorCode::UnknownOutcome => {
                "Could not confirm whether settings were applied. Refresh and verify before continuing.".into()
            }
            ErrorCode::SynchronizationFailed => {
                "Session state changed while syncing settings. Refresh to reconnect.".into()
            }
            _ => "Session state changed. Please retry.".into(),
        };
    }
    failure.detail.clone()
}

#[cfg(test)]
mod tests {
    use octarium_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        commands::ModelChoice,
        identity::RuntimeLease,
        snapshots::{AgentOption, ModelOption, Selection, SessionSettingsAvailability},
    };
    use octarium_domain::{
        SessionId,
        session::settings::{SessionOption, SessionOptionChoice},
        workspace::{ProjectId, WorkspaceId},
    };

    use super::*;

    fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::parse("controls").unwrap(),
            },
            session: SessionId::new("session"),
        }
    }

    fn settings(key: &SessionKey) -> SettingsSnapshot {
        let model = ModelChoice {
            provider: "unfamiliar-provider".into(),
            id: "opaque/model".into(),
        };
        SettingsSnapshot {
            agent: Some("unfamiliar-agent".into()),
            project: Some(
                ProjectId::from_persisted_path(std::path::Path::new("/project")).unwrap(),
            ),
            agents: vec![AgentOption::new(
                "unfamiliar-agent",
                "Backend agent name",
                true,
                None,
            )],
            confirmed_lease: Some(RuntimeLease {
                service: ServiceId {
                    backend: key.workspace.backend.clone(),
                    epoch: 8,
                },
                session: key.clone(),
                generation: 3,
            }),
            confirmed: Some(Selection {
                model: Some(model.clone()),
                thinking: Some(ThinkingChoice("opaque-level".into())),
                ..Default::default()
            }),
            models: vec![ModelOption {
                supports_image_input: false,
                identity: model,
                name: "Backend model name".into(),
                reasoning: true,
                context_window: None,
                levels: Vec::new(),
            }],
            levels: vec![ThinkingChoice("opaque-level".into())],
            session_settings: Some(
                SessionSettingsAvailability::new(41, true, true)
                    .with_choices(
                        Vec::new(),
                        vec![
                            SessionOptionChoice::new("opaque-level", "Backend level label")
                                .with_details(Some("Hover explanation".into()), None),
                        ],
                    )
                    .with_options(vec![SessionOption::new(
                        "opaque-option",
                        "Backend option label",
                        "opaque-current",
                        vec![SessionOptionChoice::new(
                            "opaque-next",
                            "Backend choice label",
                        )],
                    )]),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn live_inventory_preserves_opaque_values_labels_and_original_fences() {
        let key = key();
        let mut settings = settings(&key);
        project_settings_controls(&mut settings, None, None, &key, true, false);
        let controls = &settings.controls;
        assert_eq!(controls.agent.as_ref().unwrap().value, "Backend agent name");
        assert_eq!(controls.model.as_ref().unwrap().value, "Backend model name");
        let thinking = controls.thinking.as_ref().unwrap();
        assert_eq!(thinking.value, "Backend level label");
        assert_eq!(
            thinking.choices[0].tooltip.as_deref(),
            Some("Hover explanation")
        );
        assert!(thinking.choices[0].description.is_none());
        let expected = SettingsIntent::Fenced {
            fence: SessionSettingsFence::new(settings.confirmed_lease.clone().unwrap(), 41),
            change: SettingsChange::Thinking(ThinkingChoice("opaque-level".into())),
        };
        assert_eq!(
            thinking.choices[0].action,
            SettingAction::Settings(expected)
        );
        let options = controls.options.as_ref().unwrap();
        assert_eq!(options.choices[0].label, "Backend choice label");
        assert!(
            matches!(&options.choices[0].action, SettingAction::Settings(SettingsIntent::Fenced { change: SettingsChange::Option(change), .. }) if change.id == "opaque-option" && change.value == "opaque-next")
        );
        settings.pending = true;
        project_settings_controls(&mut settings, None, None, &key, true, false);
        assert!(!settings.controls.model.as_ref().unwrap().enabled);
        assert!(!settings.controls.thinking.as_ref().unwrap().enabled);
        assert!(!settings.controls.options.as_ref().unwrap().enabled);
    }

    #[test]
    fn current_model_label_and_same_agent_eligibility_are_backend_owned() {
        let key = key();
        let mut settings = settings(&key);
        settings.session_settings.as_mut().unwrap().model_choices = vec![SessionOptionChoice::new(
            "opaque/model",
            "Advertised current model",
        )];
        project_settings_controls(&mut settings, None, None, &key, true, false);
        let model = settings.controls.model.as_ref().unwrap();
        assert_eq!(model.value, "Advertised current model");
        assert_eq!(model.choices[0].label, model.value);
        assert!(!settings.controls.agent.as_ref().unwrap().choices[0].enabled);
    }

    #[test]
    fn disconnected_inventory_advertises_explicit_connection_without_fabricated_choices() {
        let key = key();
        let mut settings = SettingsSnapshot {
            session_settings_required: true,
            ..Default::default()
        };
        project_settings_controls(&mut settings, None, None, &key, false, false);
        let connect = settings.controls.connect.as_ref().unwrap();
        assert!(connect.enabled);
        assert_eq!(
            connect.action,
            SettingAction::EnsureRuntime { session: key }
        );
        assert!(settings.controls.model.is_none());
        assert!(settings.controls.thinking.is_none());
        assert!(settings.controls.options.is_none());
    }

    #[test]
    fn an_automatically_starting_session_reports_progress_instead_of_a_connect_action() {
        let key = key();
        let mut settings = SettingsSnapshot {
            session_settings_required: true,
            ..Default::default()
        };
        project_settings_controls(&mut settings, None, None, &key, false, true);
        let connect = settings.controls.connect.as_ref().unwrap();
        assert!(connect.loading);
        assert!(!connect.enabled);
        assert_eq!(
            connect.action,
            SettingAction::EnsureRuntime { session: key }
        );
    }
}

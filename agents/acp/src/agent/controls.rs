//! Canonical session configuration. ACP IDs and category interpretation never
//! escape this module; all projections are derived from one full snapshot.
use agent_client_protocol::v1::schema::{
    self, AvailableCommandInput, NewSessionResponse, SessionConfigId, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigOptionValue, SessionConfigSelect,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionConfigValueId, SessionModeId,
    SessionUpdate,
};
use octarium_agent_protocol::{
    AutoApproveMode, AvailableModel, ModelIdentity, SessionSettingsFacts, ThinkingLevel,
    response::{AgentCommand, CommandInventory},
};
use octarium_domain::session::settings::{SessionOption, SessionOptionChange, SessionOptionChoice};

const SYNTHETIC_MODE_OPTION_ID: &str = "octarium:mode";
const SYNTHETIC_DEFAULT_MODE_VALUE: &str = "default";

pub(super) struct Controls {
    /// Model and command provenance of the product this session belongs to.
    provider: String,
    auto_approve: Option<AutoApproveMode>,
    auto_approve_active: bool,
    response: Option<NewSessionResponse>,
    // Notifications may precede session/new. Install its baseline first, then
    // replay the latest accepted same-session snapshot; never lose early facts.
    early: Option<Vec<SessionConfigOption>>,
    early_mode: Option<SessionModeId>,
    mode_observation: u64,
    commands: CommandInventory,
    command_error: Option<String>,
    revision: u64,
}

#[derive(Clone, Debug)]
pub(super) enum RemoteModeChange {
    Configuration(SessionConfigId, SessionConfigOptionValue),
    Mode(SessionModeId),
}

pub(super) enum OptionChange {
    Configuration(SessionConfigId, SessionConfigOptionValue),
    Mode(SessionModeId),
    EnterAutoApprove {
        remote: Option<RemoteModeChange>,
    },
    ExitAutoApprove {
        remote: Option<RemoteModeChange>,
        already_at_remote: bool,
    },
}

impl Controls {
    pub(super) fn new(provider: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            auto_approve: None,
            auto_approve_active: false,
            response: None,
            // Notifications may precede session/new. Install its baseline first,
            // then replay the latest accepted same-session snapshot.
            early: None,
            early_mode: None,
            mode_observation: 0,
            commands: CommandInventory::default(),
            command_error: None,
            revision: 0,
        }
    }

    pub(super) fn with_auto_approve(mut self, mode: Option<AutoApproveMode>) -> Self {
        self.auto_approve = mode;
        self
    }

    pub(super) fn auto_approve_active(&self) -> bool {
        self.auto_approve_active
    }

    pub(super) fn set_auto_approve(&mut self, active: bool) {
        if self.auto_approve_active != active {
            self.auto_approve_active = active;
            self.advance();
        }
    }

    fn remote_mode_value(&self) -> Option<String> {
        let response = self.response.as_ref()?;
        if response.config_options.is_some() {
            self.select(SessionConfigOptionCategory::Mode)
                .map(|select| select.current_value.to_string())
        } else {
            response
                .modes
                .as_ref()
                .map(|modes| modes.current_mode_id.to_string())
        }
    }

    fn has_native_mode_choice(&self, value: &str) -> bool {
        let Some(response) = self.response.as_ref() else {
            return false;
        };
        if response.config_options.is_some() {
            self.select(SessionConfigOptionCategory::Mode)
                .is_some_and(|select| {
                    Self::choices(select)
                        .into_iter()
                        .any(|choice| choice.value.0.as_ref() == value)
                })
        } else {
            response.modes.as_ref().is_some_and(|modes| {
                modes
                    .available_modes
                    .iter()
                    .any(|mode| mode.id.0.as_ref() == value)
            })
        }
    }

    fn sync_native_auto_approve(&mut self) {
        if let Some(auto) = &self.auto_approve
            && self.has_native_mode_choice(&auto.value)
        {
            self.auto_approve_active =
                self.remote_mode_value().as_deref() == Some(auto.value.as_str());
        }
    }

    pub(super) fn started(&mut self, response: NewSessionResponse) {
        if self.response.is_some() {
            return;
        }
        self.response = Some(response);
        self.advance();
        if let Some(options) = self.early.take() {
            self.replace(options);
        }
        if let Some(mode) = self.early_mode.take() {
            self.mode_changed(mode);
        }
        self.sync_native_auto_approve();
    }

    pub(super) fn update(&mut self, update: &SessionUpdate) {
        match update {
            SessionUpdate::ConfigOptionUpdate(update) => {
                self.replace(update.config_options.clone());
            }
            SessionUpdate::AvailableCommandsUpdate(update) => {
                let revision = Some(self.commands.revision.unwrap_or(0).saturating_add(1));
                let inventory = CommandInventory {
                    revision,
                    commands: update
                        .available_commands
                        .iter()
                        .map(|command| AgentCommand {
                            name: command.name.clone(),
                            description: Some(command.description.clone()),
                            input_hint: command.input.as_ref().and_then(|input| match input {
                                AvailableCommandInput::Unstructured(input) => {
                                    Some(input.hint.clone())
                                }
                                _ => None,
                            }),
                            source: self.provider.clone(),
                        })
                        .collect(),
                    ..CommandInventory::default()
                };
                self.command_error = None;
                self.commands = inventory
                    .normalized_without_conflicts()
                    .map(|(inventory, _)| inventory)
                    .unwrap_or_else(|error| {
                        self.command_error = Some(error);
                        // A malformed replacement withdraws earlier authority; it
                        // must not keep a now-removed command actionable.
                        CommandInventory {
                            revision,
                            ..CommandInventory::default()
                        }
                    });
                // Command discovery is independent of settings authority. A late
                // inventory notification must not invalidate an open selector.
            }
            SessionUpdate::CurrentModeUpdate(update) => {
                self.mode_changed(update.current_mode_id.clone());
            }
            _ => {}
        }
    }

    pub(super) fn command_error(&self) -> Option<&str> {
        self.command_error.as_deref()
    }

    /// Adopt a setter's answer. The response is specified to carry the full
    /// option set; an agent that echoes none has not said the session lost its
    /// options, so the last snapshot stands until the update it owes arrives.
    pub(super) fn settle(&mut self, options: Vec<SessionConfigOption>) {
        let had_options = self
            .response
            .as_ref()
            .and_then(|response| response.config_options.as_ref())
            .is_some_and(|options| !options.is_empty())
            || self
                .early
                .as_ref()
                .is_some_and(|options| !options.is_empty());
        if options.is_empty() && had_options {
            return;
        }
        self.replace(options);
    }

    pub(super) fn replace(&mut self, options: Vec<SessionConfigOption>) {
        let previous_mode = self.remote_mode_value();
        if let Some(response) = &mut self.response {
            if response.config_options.as_ref() == Some(&options) {
                return;
            }
            response.config_options = Some(options);
        } else {
            if self.early.as_ref() == Some(&options) {
                return;
            }
            self.early = Some(options);
        }
        if self.response.is_some() {
            let next_mode = self.remote_mode_value();
            if let Some(auto) = &self.auto_approve {
                if self.has_native_mode_choice(&auto.value) {
                    self.auto_approve_active = next_mode.as_deref() == Some(auto.value.as_str());
                } else if previous_mode != next_mode {
                    self.auto_approve_active = false;
                }
            }
        }
        self.advance();
    }

    fn advance(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    fn select(&self, category: SessionConfigOptionCategory) -> Option<&SessionConfigSelect> {
        self.response
            .as_ref()?
            .config_options
            .as_ref()?
            .iter()
            .find_map(|option| {
                if option.category.as_ref() != Some(&category) {
                    return None;
                }
                match &option.kind {
                    schema::SessionConfigKind::Select(select) => Some(select),
                    _ => None,
                }
            })
    }

    fn choices(select: &SessionConfigSelect) -> Vec<&SessionConfigSelectOption> {
        match &select.options {
            SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
            SessionConfigSelectOptions::Grouped(groups) => {
                groups.iter().flat_map(|group| &group.options).collect()
            }
            _ => Vec::new(),
        }
    }

    fn presentation(select: &SessionConfigSelect) -> Vec<SessionOptionChoice> {
        match &select.options {
            SessionConfigSelectOptions::Ungrouped(choices) => choices
                .iter()
                .map(|choice| {
                    SessionOptionChoice::new(choice.value.to_string(), choice.name.clone())
                        .with_details(choice.description.clone(), None)
                })
                .collect(),
            SessionConfigSelectOptions::Grouped(groups) => groups
                .iter()
                .flat_map(|group| {
                    group.options.iter().map(|choice| {
                        SessionOptionChoice::new(choice.value.to_string(), choice.name.clone())
                            .with_details(choice.description.clone(), Some(group.name.clone()))
                    })
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn models(&self) -> Vec<AvailableModel> {
        let Some(select) = self.select(SessionConfigOptionCategory::Model) else {
            return Vec::new();
        };
        Self::choices(select)
            .into_iter()
            .map(|option| AvailableModel {
                provider: self.provider.clone(),
                id: option.value.to_string(),
                name: option.name.clone(),
                // Reasoning advertisement is scoped to the selected model. Never
                // infer another model's reasoning from this session's current list.
                reasoning: option.value == select.current_value
                    && self
                        .select(SessionConfigOptionCategory::ThoughtLevel)
                        .is_some(),
                metadata: Default::default(),
            })
            .collect()
    }

    pub(super) fn model(&self) -> Option<AvailableModel> {
        let select = self.select(SessionConfigOptionCategory::Model)?;
        Some(
            self.models()
                .into_iter()
                .find(|model| model.id == select.current_value.to_string())
                .unwrap_or_else(|| AvailableModel {
                    provider: self.provider.clone(),
                    id: select.current_value.to_string(),
                    name: select.current_value.to_string(),
                    reasoning: self
                        .select(SessionConfigOptionCategory::ThoughtLevel)
                        .is_some(),
                    metadata: Default::default(),
                }),
        )
    }

    pub(super) fn thinking(&self) -> Option<ThinkingLevel> {
        self.select(SessionConfigOptionCategory::ThoughtLevel)
            .map(|select| ThinkingLevel::from(select.current_value.to_string()))
    }

    pub(super) fn levels(&self) -> Vec<ThinkingLevel> {
        self.select(SessionConfigOptionCategory::ThoughtLevel)
            .map(|select| {
                Self::choices(select)
                    .into_iter()
                    .map(|option| ThinkingLevel::from(option.value.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn facts(&self) -> SessionSettingsFacts {
        SessionSettingsFacts::discovered(
            self.revision,
            self.models(),
            self.select(SessionConfigOptionCategory::Model).is_some(),
            self.select(SessionConfigOptionCategory::ThoughtLevel)
                .is_some(),
        )
        .with_thinking_levels(self.levels())
        .with_choices(
            self.select(SessionConfigOptionCategory::Model)
                .map(Self::presentation)
                .unwrap_or_default(),
            self.select(SessionConfigOptionCategory::ThoughtLevel)
                .map(Self::presentation)
                .unwrap_or_default(),
        )
        .with_options(self.options())
    }

    pub(super) fn mode_observation(&self) -> u64 {
        self.mode_observation
    }

    pub(super) fn confirms_mode(&self, after: u64, mode: &SessionModeId) -> bool {
        self.mode_observation > after
            && self.response.as_ref().is_some_and(|response| {
                response.config_options.is_none()
                    && response
                        .modes
                        .as_ref()
                        .is_some_and(|modes| &modes.current_mode_id == mode)
            })
    }

    pub(super) fn mode_changed(&mut self, mode: SessionModeId) {
        self.mode_observation = self.mode_observation.saturating_add(1);
        let Some(response) = self.response.as_mut() else {
            self.early_mode = Some(mode);
            return;
        };
        // Config options supersede legacy modes, even if the list is empty.
        if response.config_options.is_some() {
            return;
        }
        if let Some(modes) = response.modes.as_mut() {
            if modes.current_mode_id == mode {
                return;
            }
            modes.current_mode_id = mode;
            if let Some(auto) = &self.auto_approve {
                if self.has_native_mode_choice(&auto.value) {
                    self.auto_approve_active =
                        self.remote_mode_value().as_deref() == Some(auto.value.as_str());
                } else {
                    self.auto_approve_active = false;
                }
            }
            self.advance();
        }
    }

    fn append_auto_approve_choice(&self, mut option: SessionOption) -> SessionOption {
        let Some(auto) = &self.auto_approve else {
            return option;
        };
        if !option
            .choices
            .iter()
            .any(|choice| choice.value == auto.value)
        {
            option.choices.push(
                SessionOptionChoice::new(auto.value.clone(), auto.label.clone())
                    .with_details(auto.description.clone(), None),
            );
        }
        if self.auto_approve_active {
            option.current = auto.value.clone();
        }
        option
    }

    fn synthetic_mode_option(&self) -> Option<SessionOption> {
        let auto = self.auto_approve.as_ref()?;
        let current = if self.auto_approve_active {
            auto.value.clone()
        } else {
            SYNTHETIC_DEFAULT_MODE_VALUE.to_owned()
        };
        let mut choices = vec![
            SessionOptionChoice::new(SYNTHETIC_DEFAULT_MODE_VALUE, "Default").with_details(
                Some("Ask before running sensitive operations.".into()),
                None,
            ),
        ];
        if auto.value != SYNTHETIC_DEFAULT_MODE_VALUE {
            choices.push(
                SessionOptionChoice::new(auto.value.clone(), auto.label.clone())
                    .with_details(auto.description.clone(), None),
            );
        }
        Some(
            SessionOption::new(SYNTHETIC_MODE_OPTION_ID, "Mode", current, choices)
                .with_details(None, Some("mode".into())),
        )
    }

    pub(super) fn options(&self) -> Vec<SessionOption> {
        let Some(response) = &self.response else {
            return Vec::new();
        };
        let Some(options) = &response.config_options else {
            return response
                .modes
                .as_ref()
                .map(|modes| {
                    let option = SessionOption::new(
                        "mode",
                        "Mode",
                        modes.current_mode_id.to_string(),
                        modes
                            .available_modes
                            .iter()
                            .map(|mode| {
                                SessionOptionChoice::new(mode.id.to_string(), mode.name.clone())
                                    .with_details(mode.description.clone(), None)
                            })
                            .collect(),
                    )
                    .with_details(None, Some("mode".into()));
                    vec![self.append_auto_approve_choice(option)]
                })
                .unwrap_or_else(|| self.synthetic_mode_option().into_iter().collect());
        };
        let primary_mode = self.select(SessionConfigOptionCategory::Mode);
        let mut projected_options: Vec<SessionOption> = options
            .iter()
            .filter_map(|option| {
                // Only the selected primary select belongs to the common toolbar.
                // Additional options in the same category remain independently usable.
                if let schema::SessionConfigKind::Select(select) = &option.kind
                    && [
                        SessionConfigOptionCategory::Model,
                        SessionConfigOptionCategory::ThoughtLevel,
                    ]
                    .into_iter()
                    .any(|category| {
                        self.select(category)
                            .is_some_and(|primary| std::ptr::eq(primary, select))
                    })
                {
                    return None;
                }
                let id = format!("config:{}", option.id);
                let is_primary_mode = matches!(
                    &option.kind,
                    schema::SessionConfigKind::Select(select)
                        if primary_mode.is_some_and(|primary| std::ptr::eq(primary, select))
                );
                let projected = match &option.kind {
                    schema::SessionConfigKind::Select(select) => {
                        let choices = Self::presentation(select);
                        SessionOption::new(
                            id,
                            option.name.clone(),
                            select.current_value.to_string(),
                            choices,
                        )
                    }
                    schema::SessionConfigKind::Boolean(boolean) => {
                        SessionOption::boolean(id, option.name.clone(), boolean.current_value)
                    }
                    _ => return None,
                };
                let category = option.category.as_ref().and_then(|category| {
                    serde_json::to_value(category)
                        .ok()?
                        .as_str()
                        .map(str::to_owned)
                });
                let projected = projected.with_details(option.description.clone(), category);
                Some(if is_primary_mode {
                    self.append_auto_approve_choice(projected)
                } else {
                    projected
                })
            })
            .collect();
        if primary_mode.is_none()
            && let Some(synthetic) = self.synthetic_mode_option()
        {
            projected_options.push(synthetic);
        }
        projected_options
    }

    fn pick_companion<'a>(
        auto: &'a AutoApproveMode,
        available: impl IntoIterator<Item = &'a str> + Clone,
    ) -> Option<&'a str> {
        if let Some(companion) = auto.companion_mode.as_deref()
            && available
                .clone()
                .into_iter()
                .any(|value| value == companion)
        {
            return Some(companion);
        }
        available
            .into_iter()
            .find(|value| *value != auto.value && !auto.is_restricted(value))
    }

    fn mode_transition<'a>(
        &'a self,
        value: &str,
        available: impl IntoIterator<Item = &'a str> + Clone,
        build: impl Fn(&str) -> RemoteModeChange,
    ) -> Option<OptionChange> {
        if let Some(auto) = &self.auto_approve
            && !self.has_native_mode_choice(&auto.value)
        {
            if value == auto.value {
                let remote = if self
                    .remote_mode_value()
                    .as_deref()
                    .is_some_and(|current| auto.is_restricted(current))
                {
                    let companion = Self::pick_companion(auto, available)?;
                    Some(build(companion))
                } else {
                    None
                };
                return Some(OptionChange::EnterAutoApprove { remote });
            }
            if self.auto_approve_active {
                let already_at_remote = self.remote_mode_value().as_deref() == Some(value);
                let remote = (!already_at_remote).then(|| build(value));
                return Some(OptionChange::ExitAutoApprove {
                    remote,
                    already_at_remote,
                });
            }
        }
        Some(match build(value) {
            RemoteModeChange::Configuration(id, value) => OptionChange::Configuration(id, value),
            RemoteModeChange::Mode(mode) => OptionChange::Mode(mode),
        })
    }

    pub(super) fn option_change(&self, change: &SessionOptionChange) -> Option<OptionChange> {
        if !self
            .options()
            .iter()
            .any(|option| option.id == change.id && option.accepts(&change.value))
        {
            return None;
        }
        if change.id == SYNTHETIC_MODE_OPTION_ID {
            let auto = self.auto_approve.as_ref()?;
            return Some(if change.value == auto.value {
                OptionChange::EnterAutoApprove { remote: None }
            } else {
                OptionChange::ExitAutoApprove {
                    remote: None,
                    already_at_remote: true,
                }
            });
        }
        if change.id == "mode" {
            let modes = self.response.as_ref()?.modes.as_ref()?;
            return self.mode_transition(
                &change.value,
                modes.available_modes.iter().map(|mode| mode.id.0.as_ref()),
                |value| RemoteModeChange::Mode(SessionModeId::new(value.to_owned())),
            );
        }
        let id = change.id.strip_prefix("config:")?;
        let option = self
            .response
            .as_ref()?
            .config_options
            .as_ref()?
            .iter()
            .find(|option| option.id.0.as_ref() == id)?;
        if let schema::SessionConfigKind::Select(select) = &option.kind
            && self
                .select(SessionConfigOptionCategory::Mode)
                .is_some_and(|primary| std::ptr::eq(primary, select))
        {
            return self.mode_transition(
                &change.value,
                Self::choices(select)
                    .into_iter()
                    .map(|choice| choice.value.0.as_ref()),
                |value| {
                    RemoteModeChange::Configuration(
                        option.id.clone(),
                        SessionConfigOptionValue::value_id(SessionConfigValueId::new(
                            value.to_owned(),
                        )),
                    )
                },
            );
        }
        let value = match &option.kind {
            schema::SessionConfigKind::Boolean(_) => {
                SessionConfigOptionValue::boolean(change.value.parse().ok()?)
            }
            schema::SessionConfigKind::Select(_) => {
                SessionConfigOptionValue::value_id(SessionConfigValueId::new(change.value.clone()))
            }
            _ => return None,
        };
        Some(OptionChange::Configuration(option.id.clone(), value))
    }

    pub(super) fn commands(&self) -> CommandInventory {
        self.commands.clone()
    }

    pub(super) fn model_change(
        &self,
        model: &ModelIdentity,
    ) -> Option<(SessionConfigId, SessionConfigOptionValue)> {
        if model.provider != self.provider {
            return None;
        }
        self.change(SessionConfigOptionCategory::Model, &model.id)
    }

    pub(super) fn thinking_change(
        &self,
        level: &ThinkingLevel,
    ) -> Option<(SessionConfigId, SessionConfigOptionValue)> {
        self.change(SessionConfigOptionCategory::ThoughtLevel, level.as_str())
    }

    fn change(
        &self,
        category: SessionConfigOptionCategory,
        value: &str,
    ) -> Option<(SessionConfigId, SessionConfigOptionValue)> {
        let option = self
            .response
            .as_ref()?
            .config_options
            .as_ref()?
            .iter()
            .find(|option| {
                option.category.as_ref() == Some(&category)
                    && matches!(option.kind, schema::SessionConfigKind::Select(_))
            })?;
        let schema::SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        Self::choices(select)
            .into_iter()
            .find(|option| option.value.0.as_ref() == value)
            .map(|choice| {
                (
                    option.id.clone(),
                    SessionConfigOptionValue::value_id(choice.value.clone()),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use octarium_agent_protocol::AutoApproveMode;
    use serde_json::json;

    use super::*;

    fn options(model: &str, reasoning: bool) -> Vec<schema::SessionConfigOption> {
        let mut options = vec![
            json!({"id":"opaque-model", "name":"Model", "category":"model", "type":"select",
            "currentValue":model, "options":[{"group":"group", "name":"Models", "options":[
                {"value":"a", "name":"Model A"}, {"value":"b", "name":"Model B"}]}]}),
        ];
        if reasoning {
            options.push(json!({"id":"opaque-effort", "name":"Effort", "category":"thought_level", "type":"select",
                "currentValue":"balanced", "options":[{"value":"balanced", "name":"Balanced"}, {"value":"deep", "name":"Deep"}]}));
        }
        serde_json::from_value(json!(options)).unwrap()
    }

    #[test]
    fn baseline_replays_early_snapshot_then_later_snapshots_replace_every_option() {
        let mut controls = Controls::new(super::super::KEY);
        controls.replace(options("b", false));
        controls
            .started(schema::NewSessionResponse::new("session").config_options(options("a", true)));
        assert_eq!(controls.model().unwrap().id, "b");
        assert!(controls.levels().is_empty());
        assert!(!controls.facts().thinking_available);
        controls.replace(options("a", true));
        assert_eq!(controls.model().unwrap().id, "a");
        assert_eq!(controls.thinking().unwrap().as_str(), "balanced");
        assert_eq!(
            controls
                .levels()
                .iter()
                .map(ThinkingLevel::as_str)
                .collect::<Vec<_>>(),
            ["balanced", "deep"]
        );
        assert!(controls.models()[0].reasoning);
        assert!(!controls.models()[1].reasoning);
        assert!(!controls.facts().can_resolve_uncertainty);
        controls.replace(Vec::new());
        assert!(controls.model().is_none());
        assert!(!controls.facts().model_available);
    }

    #[test]
    fn a_setter_echo_without_options_never_blanks_the_last_snapshot() {
        let mut controls = Controls::new(super::super::KEY);
        controls
            .started(schema::NewSessionResponse::new("session").config_options(options("a", true)));
        let revision = controls.facts().revision;
        // Some agents answer `session/set_config_option` without the option set. That
        // is not evidence the session lost its model or thinking lists.
        controls.settle(Vec::new());
        assert_eq!(
            controls.facts().revision,
            revision,
            "keeping the snapshot publishes no new facts"
        );
        assert_eq!(controls.model().unwrap().id, "a");
        assert_eq!(controls.levels().len(), 2);
        // The authoritative update the agent still owes arrives as an update.
        controls.replace(Vec::new());
        assert!(controls.model().is_none());
    }

    #[test]
    fn setters_use_advertised_ids_not_categories_labels_or_builtin_thinking_names() {
        let mut controls = Controls::new(super::super::KEY);
        controls
            .started(schema::NewSessionResponse::new("session").config_options(options("a", true)));
        let (id, value) = controls
            .model_change(&ModelIdentity::new(super::super::KEY, "b"))
            .unwrap();
        assert_eq!(id.to_string(), "opaque-model");
        assert_eq!(serde_json::to_value(value).unwrap(), json!({"value": "b"}));
        assert!(
            controls
                .model_change(&ModelIdentity::new("other", "b"))
                .is_none()
        );
        assert!(
            controls
                .model_change(&ModelIdentity::new(super::super::KEY, "Model B"))
                .is_none()
        );
        let (id, value) = controls
            .thinking_change(&ThinkingLevel::from("balanced"))
            .unwrap();
        assert_eq!(id.to_string(), "opaque-effort");
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            json!({"value": "balanced"})
        );
        assert!(
            controls
                .thinking_change(&ThinkingLevel::from("high"))
                .is_none()
        );
    }

    #[test]
    fn command_notifications_do_not_invalidate_configuration_choices() {
        let mut controls = Controls::new(super::super::KEY);
        controls
            .started(schema::NewSessionResponse::new("session").config_options(options("a", true)));
        let revision = controls.facts().revision;
        let update = serde_json::from_value(json!({"sessionUpdate":"available_commands_update", "availableCommands":[{"name":"review","description":"Review"}]})).unwrap();
        controls.update(&update);
        assert_eq!(controls.facts().revision, revision);
        assert_eq!(controls.commands().commands[0].name, "review");
        assert_eq!(controls.commands().revision, Some(1));
    }

    #[test]
    fn command_snapshots_preserve_unknown_empty_and_early_observations_without_settings_authority()
    {
        let mut controls = Controls::new(super::super::KEY);
        assert_eq!(controls.commands().revision, None);
        let update = |commands| {
            serde_json::from_value(json!({
                "sessionUpdate":"available_commands_update", "availableCommands":commands,
            }))
            .unwrap()
        };
        controls.update(&update(json!([{"name":"review", "description":"Review"}])));
        controls.started(schema::NewSessionResponse::new("session"));
        assert_eq!(
            controls.commands().commands[0].name,
            "review",
            "startup cannot discard an early inventory"
        );
        let settings = controls.facts().revision;
        controls.update(&update(json!([])));
        assert_eq!(controls.commands().revision, Some(2));
        assert!(controls.commands().commands.is_empty());
        controls.update(&update(json!([
            {"name":"review", "description":"Review"}, {"name":"review", "description":"Conflicting definition"},
            {"name":"compact", "description":"Compact"},
        ])));
        assert_eq!(controls.commands().revision, Some(3));
        assert_eq!(controls.commands().commands.len(), 1);
        assert_eq!(controls.commands().commands[0].name, "compact");
        assert!(controls.command_error().is_none());
        controls.update(&update(
            json!([{"name":"safe", "description":"Valid replacement"}]),
        ));
        assert!(controls.command_error().is_none());
        assert_eq!(controls.commands().commands[0].name, "safe");
        assert_eq!(
            controls.facts().revision,
            settings,
            "commands must not invalidate settings pickers"
        );
    }

    #[test]
    fn command_hints_are_metadata_and_conflicting_hints_withdraw_authority() {
        let mut controls = Controls::new(super::super::KEY);
        let update = |commands| {
            serde_json::from_value(json!({
                "sessionUpdate":"available_commands_update", "availableCommands":commands
            }))
            .unwrap()
        };
        let command =
            |hint: &str| json!({"name":"review", "description":"Review", "input":{"hint":hint}});
        controls.update(&update(json!([command("[path] Review a path")])));
        assert_eq!(
            controls.commands().commands[0].input_hint.as_deref(),
            Some("[path] Review a path")
        );
        controls.update(&update(json!([command("first"), command("second")])));
        assert!(controls.commands().commands.is_empty());
        assert!(controls.command_error().is_none());
        controls.update(&update(json!([command("safe"), command("safe")])));
        assert_eq!(controls.commands().commands.len(), 1);
        assert_eq!(
            controls.commands().commands[0].input_hint.as_deref(),
            Some("safe")
        );
        assert!(controls.command_error().is_none());
    }

    #[test]
    fn extra_options_preserve_groups_boolean_types_and_unlisted_current_values() {
        let mut controls = Controls::new(super::super::KEY);
        let options: Vec<schema::SessionConfigOption> = serde_json::from_value(json!([
            {"id":"opaque-policy", "name":"Policy", "type":"select", "category":"mode", "currentValue":"unlisted",
             "options":[{"group":"guard", "name":"Guard", "options":[{"value":"safe", "name":"Safe", "description":"Ask first"}]}]},
            {"id":"opaque-fast", "name":"Fast", "type":"boolean", "category":"model_config", "currentValue":false}
        ])).unwrap();
        controls.started(schema::NewSessionResponse::new("session").config_options(options));
        let facts = controls.facts();
        assert_eq!(facts.options.len(), 2);
        assert_eq!(facts.options[0].current, "unlisted");
        assert_eq!(facts.options[0].choices[0].group.as_deref(), Some("Guard"));
        assert_eq!(
            facts.options[0].choices[0].description.as_deref(),
            Some("Ask first")
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new(
                    "config:opaque-policy",
                    "unlisted"
                ))
                .is_none()
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new("mode", "safe"))
                .is_none()
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new("config:opaque-fast", "On"))
                .is_none()
        );
        let Some(OptionChange::Configuration(id, value)) =
            controls.option_change(&SessionOptionChange::new("config:opaque-fast", "true"))
        else {
            panic!("boolean change missing")
        };
        assert_eq!(id.to_string(), "opaque-fast");
        assert_eq!(
            serde_json::to_value(value).unwrap(),
            json!({"type":"boolean", "value":true})
        );
        controls.replace(Vec::new());
        assert!(controls.facts().options.is_empty());
        assert!(
            controls
                .option_change(&SessionOptionChange::new("config:opaque-fast", "true"))
                .is_none()
        );
    }

    #[test]
    fn legacy_modes_replay_early_updates_but_never_override_modern_config_options() {
        let mut controls = Controls::new(super::super::KEY);
        controls.mode_changed(schema::SessionModeId::new("safe"));
        let modes: schema::SessionModeState =
            serde_json::from_value(json!({"currentModeId":"auto", "availableModes":[
                {"id":"safe", "name":"Safe"}, {"id":"auto", "name":"Auto"}
            ]}))
            .unwrap();
        controls.started(schema::NewSessionResponse::new("session").modes(modes));
        assert_eq!(controls.options()[0].current, "safe");
        assert!(
            matches!(controls.option_change(&SessionOptionChange::new("mode", "auto")), Some(OptionChange::Mode(mode)) if mode.to_string() == "auto")
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new("mode", "Safe"))
                .is_none()
        );
        controls.replace(Vec::new());
        let revision = controls.facts().revision;
        controls.mode_changed(schema::SessionModeId::new("auto"));
        assert_eq!(controls.facts().revision, revision);
        assert!(controls.options().is_empty());
    }

    #[test]
    fn primary_selector_metadata_and_secondary_categories_remain_accessible() {
        let mut controls = Controls::new(super::super::KEY);
        let options: Vec<schema::SessionConfigOption> = serde_json::from_value(json!([
            {"id":"primary-model", "name":"Model", "category":"model", "type":"select", "currentValue":"a",
             "options":[{"group":"models", "name":"Server models", "options":[{"value":"a", "name":"Advertised A", "description":"Model detail"}]}]},
            {"id":"secondary-model", "name":"Worker model", "category":"model", "type":"select", "currentValue":"worker",
             "options":[{"value":"worker", "name":"Worker"}]},
            {"id":"primary-effort", "name":"Effort", "category":"thought_level", "type":"select", "currentValue":"opaque",
             "options":[{"group":"efforts", "name":"Server efforts", "options":[{"value":"opaque", "name":"Server label", "description":"Effort detail"}]}]},
            {"id":"secondary-effort", "name":"Worker effort", "category":"thought_level", "type":"select", "currentValue":"other",
             "options":[{"value":"other", "name":"Other"}]}
        ])).unwrap();
        controls.started(schema::NewSessionResponse::new("session").config_options(options));
        let facts = controls.facts();
        assert_eq!(facts.model_choices[0].label, "Advertised A");
        assert_eq!(
            facts.model_choices[0].group.as_deref(),
            Some("Server models")
        );
        assert_eq!(
            facts.model_choices[0].description.as_deref(),
            Some("Model detail")
        );
        assert_eq!(facts.thinking_choices[0].value, "opaque");
        assert_eq!(facts.thinking_choices[0].label, "Server label");
        assert_eq!(
            facts.thinking_choices[0].group.as_deref(),
            Some("Server efforts")
        );
        assert_eq!(
            facts.thinking_choices[0].description.as_deref(),
            Some("Effort detail")
        );
        assert_eq!(
            facts
                .options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>(),
            ["config:secondary-model", "config:secondary-effort"]
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new(
                    "config:secondary-model",
                    "worker"
                ))
                .is_some()
        );
        assert!(
            controls
                .option_change(&SessionOptionChange::new(
                    "config:secondary-effort",
                    "other"
                ))
                .is_some()
        );
    }

    #[test]
    fn unknown_effective_choice_is_preserved_without_becoming_an_advertised_choice() {
        let mut controls = Controls::new(super::super::KEY);
        controls.started(
            schema::NewSessionResponse::new("session").config_options(options("unlisted", false)),
        );
        assert_eq!(controls.model().unwrap().id, "unlisted");
        assert!(
            controls
                .model_change(&ModelIdentity::new(super::super::KEY, "unlisted"))
                .is_none()
        );
    }

    #[test]
    fn provenance_follows_the_registered_product_not_the_crate_default() {
        let mut controls = Controls::new("agy");
        controls
            .started(schema::NewSessionResponse::new("session").config_options(options("a", true)));
        assert!(
            controls
                .models()
                .iter()
                .all(|model| model.provider == "agy")
        );
        assert_eq!(controls.model().unwrap().provider, "agy");
        assert!(
            controls
                .model_change(&ModelIdentity::new(super::super::KEY, "b"))
                .is_none()
        );
        assert!(
            controls
                .model_change(&ModelIdentity::new("agy", "b"))
                .is_some()
        );
    }

    #[test]
    fn host_auto_approve_appends_to_mode_and_exits_restricted_modes() {
        let auto = AutoApproveMode::new("turbo", "Turbo")
            .with_description("Run all commands without restrictions.")
            .with_companion_mode("auto")
            .with_restricted_modes(["plan"]);
        let mode_options = |current_mode: &str,
                            current_model: &str|
         -> Vec<schema::SessionConfigOption> {
            serde_json::from_value(json!([
                    {"id":"model", "name":"Model", "category":"model", "type":"select", "currentValue":current_model,
                     "options":[{"value":"m1", "name":"Model 1"}, {"value":"m2", "name":"Model 2"}]},
                    {"id":"mode", "name":"Mode", "category":"mode", "type":"select", "currentValue":current_mode,
                     "options":[
                        {"value":"default", "name":"Default", "description":"Ask first"},
                        {"value":"auto", "name":"Auto", "description":"Auto safe"},
                        {"value":"plan", "name":"Plan", "description":"Plan only"}
                     ]}
                ]))
                .unwrap()
        };

        let mut controls = Controls::new("agy").with_auto_approve(Some(auto));
        controls.started(
            schema::NewSessionResponse::new("session").config_options(mode_options("plan", "m1")),
        );
        let mode_option = controls
            .options()
            .into_iter()
            .find(|o| o.id == "config:mode")
            .unwrap();
        assert_eq!(
            mode_option
                .choices
                .iter()
                .map(|c| c.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "auto", "plan", "turbo"]
        );
        assert_eq!(mode_option.current, "plan");

        // Entering Turbo from restricted "plan" switches remote mode to companion "auto".
        let Some(OptionChange::EnterAutoApprove {
            remote: Some(remote),
        }) = controls.option_change(&SessionOptionChange::new("config:mode", "turbo"))
        else {
            panic!("expected companion mode switch when entering turbo from plan")
        };
        assert!(matches!(
            remote,
            RemoteModeChange::Configuration(id, schema::SessionConfigOptionValue::ValueId { value })
                if id.0.as_ref() == "mode" && value.0.as_ref() == "auto"
        ));

        // Apply remote mode update to "auto", then activate host auto-approve.
        controls.settle(mode_options("auto", "m1"));
        controls.set_auto_approve(true);
        assert_eq!(controls.options()[0].current, "turbo");

        // Switching model while in Turbo preserves auto-approve when remote mode is unchanged.
        controls.replace(mode_options("auto", "m2"));
        assert!(controls.auto_approve_active());
        assert_eq!(controls.options()[0].current, "turbo");

        // Exiting Turbo back to the current underlying remote mode ("auto") requires no remote write.
        assert!(matches!(
            controls.option_change(&SessionOptionChange::new("config:mode", "auto")),
            Some(OptionChange::ExitAutoApprove {
                remote: None,
                already_at_remote: true
            })
        ));

        // Exiting Turbo to another remote mode ("default") issues a remote mode change.
        assert!(matches!(
            controls.option_change(&SessionOptionChange::new("config:mode", "default")),
            Some(OptionChange::ExitAutoApprove {
                remote: Some(_),
                already_at_remote: false
            })
        ));

        // Server-pushed remote mode transition clears host auto-approve.
        controls.replace(mode_options("plan", "m2"));
        assert!(!controls.auto_approve_active());
        assert_eq!(controls.options()[0].current, "plan");
    }

    #[test]
    fn host_auto_approve_synthesizes_mode_when_absent_and_skips_duplicate_when_native() {
        let auto = AutoApproveMode::new("turbo", "Turbo")
            .with_description("Run all commands without restrictions.");

        let mut without_mode = Controls::new("agy").with_auto_approve(Some(auto.clone()));
        without_mode.started(schema::NewSessionResponse::new("s1"));
        let synthesized = without_mode.options();
        assert_eq!(synthesized.len(), 1);
        assert_eq!(synthesized[0].id, "octarium:mode");
        assert_eq!(synthesized[0].category.as_deref(), Some("mode"));
        assert_eq!(
            synthesized[0]
                .choices
                .iter()
                .map(|c| c.value.as_str())
                .collect::<Vec<_>>(),
            ["default", "turbo"]
        );
        assert!(matches!(
            without_mode.option_change(&SessionOptionChange::new("octarium:mode", "turbo")),
            Some(OptionChange::EnterAutoApprove { remote: None })
        ));

        let native_options: Vec<schema::SessionConfigOption> = serde_json::from_value(json!([
            {"id":"mode", "name":"Mode", "category":"mode", "type":"select", "currentValue":"turbo",
             "options":[{"value":"default", "name":"Default"}, {"value":"turbo", "name":"Turbo"}]}
        ]))
        .unwrap();
        let mut with_native = Controls::new("agy").with_auto_approve(Some(auto));
        with_native.started(schema::NewSessionResponse::new("s2").config_options(native_options));
        assert!(with_native.auto_approve_active());
        assert_eq!(with_native.options()[0].choices.len(), 2);
    }
}

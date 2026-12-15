//! Settings catalogs, selections and confirmation projections.
use super::controls::{SettingAction, SettingChoice, SettingsControls};
use crate::{
    commands::{ModelChoice, ThinkingChoice},
    error::BackendError,
    identity::RuntimeLease,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub identity: ModelChoice,
    pub name: String,
    pub reasoning: bool,
    /// Originating model capacity; zero is known, None is unknown.
    pub context_window: Option<u64>,
    pub levels: Vec<ThinkingChoice>,
    /// Affirmative image input evidence from the model catalog.
    pub supports_image_input: bool,
}
impl ModelOption {
    /// Catalog presentation shared by project drafts and ordinary sessions.
    pub fn setting_choice(
        &self,
        selected: Option<&ModelChoice>,
        action: SettingAction,
    ) -> SettingChoice {
        let ModelChoice { provider, id } = &self.identity;
        let mut choice = SettingChoice::new(
            format!("session-model-option-{}-{provider}-{id}", provider.len()),
            &self.name,
            action,
        );
        choice.group = Some(provider.clone());
        choice.description = Some(id.clone());
        choice.aria_label = Some(format!("{provider} / {} ({id})", self.name));
        choice.selected = selected == Some(&self.identity);
        choice
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub model: Option<ModelChoice>,
    /// Metadata from this selection, independently of the current catalog.
    pub selected_model: Option<SelectedModel>,
    pub thinking: Option<ThinkingChoice>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedModel {
    pub identity: ModelChoice,
    pub name: String,
    pub reasoning: bool,
    /// Selected model capacity, independently of the current catalog.
    pub context_window: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsStage {
    Loading,
    Setting,
    Synchronizing,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsProgress {
    pub stage: SettingsStage,
    pub state_done: bool,
    pub levels_done: bool,
    pub history_done: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentOption {
    pub key: String,
    pub name: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
}
impl AgentOption {
    pub fn new(
        key: impl Into<String>,
        name: impl Into<String>,
        available: bool,
        unavailable_reason: Option<String>,
    ) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            available,
            unavailable_reason,
        }
    }
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ProjectAgentSettings {
    pub agents: Vec<AgentOption>,
    pub selected_agent: String,
    pub settings: SettingsSnapshot,
}

impl ProjectAgentSettings {
    pub fn new(
        agents: Vec<AgentOption>,
        selected_agent: impl Into<String>,
        settings: SettingsSnapshot,
    ) -> Self {
        Self {
            agents,
            selected_agent: selected_agent.into(),
            settings,
        }
    }
}

/// Availability discovered in the exact confirmed runtime, not an offline
/// catalog or permission to execute a stale picker choice.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionSettingsAvailability {
    pub revision: u64,
    pub model_available: bool,
    pub thinking_available: bool,
    pub input: Option<octarium_domain::session::prompt::PromptInputPolicy>,
    pub options: Vec<octarium_domain::session::settings::SessionOption>,
    pub model_choices: Vec<octarium_domain::session::settings::SessionOptionChoice>,
    pub thinking_choices: Vec<octarium_domain::session::settings::SessionOptionChoice>,
}

impl SessionSettingsAvailability {
    pub fn new(revision: u64, model_available: bool, thinking_available: bool) -> Self {
        Self {
            revision,
            model_available,
            thinking_available,
            input: None,
            options: Vec::new(),
            model_choices: Vec::new(),
            thinking_choices: Vec::new(),
        }
    }

    pub fn with_choices(
        mut self,
        models: Vec<octarium_domain::session::settings::SessionOptionChoice>,
        thinking: Vec<octarium_domain::session::settings::SessionOptionChoice>,
    ) -> Self {
        self.model_choices = models;
        self.thinking_choices = thinking;
        self
    }

    pub fn with_options(
        mut self,
        options: Vec<octarium_domain::session::settings::SessionOption>,
    ) -> Self {
        self.options = options;
        self
    }

    pub fn with_input(
        mut self,
        input: Option<octarium_domain::session::prompt::PromptInputPolicy>,
    ) -> Self {
        self.input = input;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsSnapshot {
    /// Complete backend-owned presentation and submission inventory.
    pub controls: SettingsControls,
    /// Session ownership is independent of the mutable project default.
    pub agent: Option<String>,
    pub project_agent: Option<String>,
    pub project: Option<octarium_domain::workspace::ProjectId>,
    pub agents: Vec<AgentOption>,
    pub local: Option<Selection>,
    pub recorded: Option<Selection>,
    /// Backend-resolved display identity, including a registered virtual marker.
    /// The original recorded selection remains separate and unchanged.
    pub recorded_model: Option<ModelChoice>,
    pub confirmed: Option<Selection>,
    pub confirmed_lease: Option<RuntimeLease>,
    pub context: u64,
    /// This agent discovers settings only after explicit connection or a prompt.
    /// Inspecting an empty offline catalog must not implicitly start it.
    pub session_settings_required: bool,
    /// None preserves the adapter's session-free settings contract.
    pub session_settings: Option<SessionSettingsAvailability>,
    pub models: Vec<ModelOption>,
    pub levels_model: Option<ModelChoice>,
    pub levels: Vec<ThinkingChoice>,
    pub operation: Option<SettingsProgress>,
    pub local_explicit: bool,
    pub catalog_loading: bool,
    pub catalog_loaded: bool,
    pub catalog_error: Option<String>,
    pub pending: bool,
    pub failure: Option<BackendError>,
}

impl SettingsSnapshot {
    pub fn model_option(&self, identity: &ModelChoice) -> Option<&ModelOption> {
        self.models
            .iter()
            .find(|option| &option.identity == identity)
    }

    pub fn model_name<'a>(&'a self, identity: &'a ModelChoice) -> &'a str {
        self.model_option(identity)
            .map_or(identity.id.as_str(), |option| option.name.as_str())
    }

    /// Runtime confirmation is eligible only with its observed lease. Dormant
    /// presentation uses the independent local selection instead.
    pub fn displayed(&self) -> Option<&Selection> {
        if self.confirmed_lease.is_some() {
            self.confirmed.as_ref()
        } else {
            self.local.as_ref()
        }
    }
}

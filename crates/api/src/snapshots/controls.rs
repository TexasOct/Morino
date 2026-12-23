//! Backend-owned composer slots. Clients render these descriptions and return
//! the advertised actions unchanged; neither labels nor picker values are IDs.
use std::sync::Arc;

use octarium_domain::{
    session::settings::{SessionOption, SessionOptionChange, SessionOptionKind},
    workspace::ProjectId,
};

use crate::{commands::SettingsIntent, identity::SessionKey};

/// Offline/draft select control for provider-advertised session options.
/// Values are opaque; the action carries the exact option/value pair back before
/// the session's first runtime start.
pub fn offline_options_control(
    options: &[SessionOption],
    selected: &[SessionOptionChange],
) -> Option<SettingControl> {
    let selects: Vec<&SessionOption> = options
        .iter()
        .filter(|option| option.kind == SessionOptionKind::Select && !option.choices.is_empty())
        .collect();
    if selects.is_empty() {
        return None;
    }
    let current = |option: &SessionOption| -> String {
        selected
            .iter()
            .rev()
            .find(|change| change.id == option.id)
            .map_or_else(|| option.current.clone(), |change| change.value.clone())
    };
    let duplicate_label = |option: &SessionOption| {
        selects
            .iter()
            .filter(|other| other.label == option.label)
            .count()
            > 1
    };
    let mut choices = Vec::new();
    for option in &selects {
        let group = duplicate_label(option).then(|| option.label.clone());
        let selected_value = current(option);
        for choice in &option.choices {
            let mut projected = SettingChoice::new(
                format!(
                    "session-option-{}-{}-{}",
                    option.id.len(),
                    option.id,
                    choice.value
                ),
                choice.label.clone(),
                SettingAction::Settings(SettingsIntent::Option(SessionOptionChange::new(
                    option.id.clone(),
                    choice.value.clone(),
                ))),
            );
            projected.description = choice.description.clone();
            projected.group = match (&choice.group, &group) {
                (Some(subgroup), Some(group)) => Some(format!("{group} / {subgroup}")),
                (Some(subgroup), None) => Some(subgroup.clone()),
                (None, Some(group)) => Some(group.clone()),
                (None, None) => None,
            };
            projected.selected = selected_value == choice.value;
            choices.push(projected);
        }
    }
    let primary = selects
        .iter()
        .find(|option| option.category.as_deref() == Some("mode"))
        .copied()
        .unwrap_or(selects[0]);
    let current_primary = current(primary);
    let value = primary
        .choices
        .iter()
        .find(|choice| choice.value == current_primary)
        .map_or_else(|| current_primary.clone(), |choice| choice.label.clone());
    let mut control = SettingControl::new(value, true, choices);
    control.description = primary.description.clone();
    Some(control)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingsControls {
    pub agent: Option<SettingControl>,
    pub model: Option<SettingControl>,
    pub thinking: Option<SettingControl>,
    pub options: Option<SettingControl>,
    pub connect: Option<SettingConnection>,
    pub refresh: Option<SettingsIntent>,
    pub retry: Option<SettingConnection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingConnection {
    pub action: SettingAction,
    pub enabled: bool,
    pub loading: bool,
    pub error: Option<String>,
}
impl SettingConnection {
    pub fn new(action: SettingAction, enabled: bool, loading: bool, error: Option<String>) -> Self {
        Self {
            action,
            enabled,
            loading,
            error,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingControl {
    pub value: String,
    pub description: Option<String>,
    pub enabled: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Snapshot clones share the advertised choices and their action payloads.
    pub choices: Arc<[SettingChoice]>,
}
impl SettingControl {
    pub fn new(value: impl Into<String>, enabled: bool, choices: Vec<SettingChoice>) -> Self {
        Self {
            value: value.into(),
            enabled,
            choices: choices.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingChoice {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    /// Supporting text and hover-only explanations have distinct layout roles.
    pub tooltip: Option<String>,
    pub aria_label: Option<String>,
    pub group: Option<String>,
    pub selected: bool,
    pub enabled: bool,
    pub action: SettingAction,
}
impl SettingChoice {
    pub fn new(id: impl Into<String>, label: impl Into<String>, action: SettingAction) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            action,
            description: None,
            tooltip: None,
            aria_label: None,
            group: None,
            selected: false,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SettingAction {
    Settings(SettingsIntent),
    EnsureRuntime {
        session: SessionKey,
    },
    /// The source session remains immutable. Only a confirmed preference receipt
    /// permits the client to ask its dock host for a distinct session.
    NewAgentSession {
        project: ProjectId,
        agent: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ModelChoice;

    #[test]
    fn control_clones_share_choices_without_hiding_selection_changes() {
        let choice = SettingChoice::new(
            "model-id",
            "Model",
            SettingAction::Settings(SettingsIntent::Model(ModelChoice::new("p", "m"))),
        );
        let control = SettingControl::new("Model", true, vec![choice.clone()]);
        let mut pending = control.clone();
        pending.loading = true;
        assert!(Arc::ptr_eq(&control.choices, &pending.choices));
        assert_ne!(control, pending);

        let rebuilt = SettingControl::new("Model", true, vec![choice.clone()]);
        assert_eq!(control, rebuilt);

        let mut selected = choice;
        selected.selected = true;
        let updated = SettingControl::new("Model", true, vec![selected]);
        assert_ne!(control, updated);
        assert!(!control.choices[0].selected);
    }
}

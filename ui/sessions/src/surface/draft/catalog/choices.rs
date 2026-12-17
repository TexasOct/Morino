//! Adapt the project settings catalog to choices owned by the local draft.

use std::rc::Rc;

use nsh_core::prelude::Signal;
use octarium_api::{
    ServiceId,
    commands::SettingsIntent,
    snapshots::{SettingAction, SettingChoice},
    workspace::drafts::{WorkspaceDraftModel, WorkspaceDraftSettings, WorkspaceDraftTarget},
};

use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;

use super::{Controls, Discovery, Locale, tr};
use crate::composer::view::ComposerPickerOption;
use crate::window::draft::{agent_label, selected_model, thinking_levels};

pub(super) type SettingsRequest = (u64, ServiceId, ProjectId, Option<String>);

fn apply(
    state: &Controls,
    discovery: Signal<Discovery>,
    observed: Rc<octarium_api::snapshots::ProjectAgentSettings>,
    edit: impl Fn(&mut WorkspaceDraftTarget) + 'static,
) -> Rc<dyn Fn()> {
    let target = state.target;
    let original = target.get_untracked();
    Rc::new(move || {
        let Some(mut next) = target.get_untracked() else {
            return;
        };
        if original.as_ref() != Some(&next)
            || !discovery.with_untracked(|state| matches!(state, Discovery::Ready(current) if Rc::ptr_eq(current, &observed)))
        {
            return;
        }
        edit(&mut next);
        if original.as_ref() == Some(&next) {
            return;
        }

        target.set(Some(next));
    })
}

pub(super) fn agent_choices(
    discovery: Signal<Discovery>,
    state: &Controls,
    copy: Locale,
) -> Vec<ComposerPickerOption> {
    let Discovery::Ready(settings) = discovery.get() else {
        return Vec::new();
    };
    let selected = state.target.get().map(|target| agent_label(&target.agent));
    settings
        .agents
        .iter()
        .map(|option| {
            let key = option.key.clone();
            let available = option.available;
            ComposerPickerOption {
                id: key.clone(),
                label: option.name.clone(),
                mark: octarium_ui_kit::brand::agent_mark(&option.key),
                description: if available {
                    None
                } else {
                    Some(
                        option
                            .unavailable_reason
                            .clone()
                            .unwrap_or_else(|| tr(copy, MessageId::WorkspaceDraftUnavailable)),
                    )
                },
                tooltip: None,
                aria_label: None,
                group: None,
                selected: selected.as_deref() == Some(option.key.as_str()),
                enabled: Rc::new(move || available),
                select: apply(state, discovery, settings.clone(), move |target| {
                    let agent = octarium_api::workspace::drafts::WorkspaceDraftAgent::Session {
                        agent: key.clone(),
                    };
                    if target.agent != agent {
                        target.agent = agent;
                        target.settings = WorkspaceDraftSettings::default();
                    }
                }),
            }
        })
        .collect()
}

pub(super) fn model_value(
    discovery: &Discovery,
    target: Option<&WorkspaceDraftTarget>,
) -> Option<String> {
    let model = selected_model(target)?;
    Some(match discovery {
        Discovery::Ready(settings) => settings.settings.model_name(&model).to_owned(),
        _ => model.id,
    })
}

pub(super) fn model_choices(
    discovery: Signal<Discovery>,
    state: &Controls,
) -> Vec<ComposerPickerOption> {
    let Discovery::Ready(settings) = discovery.get() else {
        return Vec::new();
    };
    let selected = selected_model(state.target.get().as_ref());
    settings
        .settings
        .models
        .iter()
        .map(|option| {
            let model = option.identity.clone();
            let choice = option.setting_choice(
                selected.as_ref(),
                SettingAction::Settings(SettingsIntent::Model(model.clone())),
            );
            let levels = option.levels.clone();
            let select = apply(state, discovery, settings.clone(), move |target| {
                target.settings.model = Some(WorkspaceDraftModel {
                    provider: model.provider.clone(),
                    id: model.id.clone(),
                });
                if target
                    .settings
                    .thinking
                    .as_ref()
                    .is_some_and(|value| !levels.iter().any(|level| &level.0 == value))
                {
                    target.settings.thinking = None;
                }
            });
            ComposerPickerOption::setting(&choice, || true, move || select())
        })
        .collect()
}

pub(super) fn options_value(
    discovery: &Discovery,
    target: Option<&WorkspaceDraftTarget>,
) -> Option<String> {
    let Discovery::Ready(settings) = discovery else {
        return None;
    };
    let control = settings.settings.controls.options.as_ref()?;
    if let Some(target) = target {
        let primary_option_id = control.choices.iter().find_map(|choice| {
            let SettingAction::Settings(SettingsIntent::Option(change)) = &choice.action else {
                return None;
            };
            (choice.selected && choice.label == control.value).then(|| change.id.as_str())
        });
        let find_override_label = |option_id: &str| {
            let selected = target
                .settings
                .options
                .iter()
                .rev()
                .find(|current| current.id == option_id)?;
            control.choices.iter().find_map(|choice| {
                let SettingAction::Settings(SettingsIntent::Option(change)) = &choice.action else {
                    return None;
                };
                (change == selected).then(|| choice.label.clone())
            })
        };
        if let Some(label) = primary_option_id.and_then(find_override_label) {
            return Some(label);
        }
        for selected in target.settings.options.iter().rev() {
            if let Some(label) = control.choices.iter().find_map(|choice| {
                let SettingAction::Settings(SettingsIntent::Option(change)) = &choice.action else {
                    return None;
                };
                (change == selected).then(|| choice.label.clone())
            }) {
                return Some(label);
            }
        }
    }
    Some(control.value.clone())
}

pub(super) fn options_choices(
    discovery: Signal<Discovery>,
    state: &Controls,
) -> Vec<ComposerPickerOption> {
    let Discovery::Ready(settings) = discovery.get() else {
        return Vec::new();
    };
    let Some(control) = settings.settings.controls.options.clone() else {
        return Vec::new();
    };
    control
        .choices
        .iter()
        .filter_map(|choice| {
            let SettingAction::Settings(SettingsIntent::Option(change)) = &choice.action else {
                return None;
            };
            let change = change.clone();
            let default_selected = choice.selected;
            let selected = state.target.get().map_or(default_selected, |target| {
                target
                    .settings
                    .options
                    .iter()
                    .rev()
                    .find(|current| current.id == change.id)
                    .map_or(default_selected, |current| *current == change)
            });
            let select = apply(state, discovery, settings.clone(), move |target| {
                target
                    .settings
                    .options
                    .retain(|current| current.id != change.id);
                target.settings.options.push(change.clone());
            });
            Some(ComposerPickerOption::setting(
                choice,
                move || selected,
                move || select(),
            ))
        })
        .collect()
}

pub(super) fn thinking_choices(
    discovery: Signal<Discovery>,
    state: &Controls,
) -> Vec<ComposerPickerOption> {
    let Discovery::Ready(settings) = discovery.get() else {
        return Vec::new();
    };
    let target = state.target.get();
    let selected = target
        .as_ref()
        .and_then(|target| target.settings.thinking.as_deref());
    thinking_levels(&settings.settings, target.as_ref())
        .iter()
        .map(|level| {
            let mut choice = SettingChoice::new(
                format!("session-thinking-option-{}", level.0),
                level.display_label(),
                SettingAction::Settings(SettingsIntent::Thinking(level.clone())),
            );
            choice.enabled =
                crate::window::draft::thinking_enabled(&settings.settings, target.as_ref(), level);
            choice.selected = selected == Some(level.0.as_str());
            let value = level.0.clone();
            let select = apply(state, discovery, settings.clone(), move |target| {
                target.settings.thinking = Some(value.clone())
            });
            ComposerPickerOption::setting(&choice, || true, move || select())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use octarium_api::{
        BackendId,
        snapshots::{ProjectAgentSettings, SettingControl, SettingsSnapshot},
        workspace::drafts::WorkspaceDraftAgent,
    };
    use octarium_domain::session::settings::SessionOptionChange;

    use super::*;

    #[test]
    fn options_value_prefers_selected_draft_override_over_catalog_default() {
        let mut settings = SettingsSnapshot::default();
        let default_change = SessionOptionChange::new("permissionMode", "default");
        let plan_change = SessionOptionChange::new("permissionMode", "plan");
        let mut default_choice = SettingChoice::new(
            "opt-default",
            "Default",
            SettingAction::Settings(SettingsIntent::Option(default_change)),
        );
        default_choice.selected = true;
        let plan_choice = SettingChoice::new(
            "opt-plan",
            "Plan",
            SettingAction::Settings(SettingsIntent::Option(plan_change.clone())),
        );
        settings.controls.options = Some(SettingControl::new(
            "Default",
            true,
            vec![default_choice, plan_choice],
        ));
        let discovery = Discovery::Ready(Rc::new(ProjectAgentSettings::new(
            Vec::new(),
            "claude",
            settings,
        )));
        let mut target = WorkspaceDraftTarget {
            backend: BackendId::parse("local").unwrap(),
            project: ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap(),
            agent: WorkspaceDraftAgent::Session {
                agent: "claude".into(),
            },
            settings: WorkspaceDraftSettings::default(),
            worktree_base: None,
        };
        assert_eq!(
            options_value(&discovery, Some(&target)).as_deref(),
            Some("Default")
        );
        target.settings.options.push(plan_change);
        assert_eq!(
            options_value(&discovery, Some(&target)).as_deref(),
            Some("Plan")
        );
    }
}

//! Adapt the project settings catalog to choices owned by the local draft.

use octarium_api::{
    commands::SettingsIntent,
    snapshots::{SettingAction, SettingChoice},
};

use super::*;

pub(super) type SettingsRequest = (u64, ServiceId, ProjectId, Option<String>);

pub(super) struct ChoiceState {
    pub(super) target: Signal<Option<WorkspaceDraftTarget>>,
    pub(super) save_error: SaveFeedback,
    pub(super) dirty: Signal<bool>,
}

fn apply(
    state: &ChoiceState,
    discovery: Signal<Discovery>,
    observed: Rc<octarium_api::snapshots::ProjectAgentSettings>,
    edit: impl Fn(&mut WorkspaceDraftTarget) + 'static,
) -> Rc<dyn Fn()> {
    let (target, save_error, dirty) = (state.target, state.save_error, state.dirty);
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
        dirty.set(true);
        target.set(Some(next));
        edited(save_error);
    })
}

pub(super) fn agent_choices(
    discovery: Signal<Discovery>,
    state: &ChoiceState,
    copy: Copy,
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
                mark: octarium_ui_theme::brand::agent_mark(&option.key),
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

pub(super) use octarium_ui_sessions::window::draft::{selected_model, thinking_levels};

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
    state: &ChoiceState,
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

pub(super) fn thinking_choices(
    discovery: Signal<Discovery>,
    state: &ChoiceState,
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
            choice.enabled = octarium_ui_sessions::window::draft::thinking_enabled(
                &settings.settings,
                target.as_ref(),
                level,
            );
            choice.selected = selected == Some(level.0.as_str());
            let value = level.0.clone();
            let select = apply(state, discovery, settings.clone(), move |target| {
                target.settings.thinking = Some(value.clone())
            });
            ComposerPickerOption::setting(&choice, || true, move || select())
        })
        .collect()
}

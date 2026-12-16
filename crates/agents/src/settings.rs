//! Snapshot projection of an offline model catalog into project/session settings.
use octarium_agent_protocol::ModelCatalog;

/// Flatten an offline model catalog into the settings snapshot for a new project
/// or session.
pub fn settings_snapshot(catalog: &ModelCatalog) -> octarium_api::snapshots::SettingsSnapshot {
    use octarium_api::{
        commands::{ModelChoice, ThinkingChoice},
        snapshots::{ModelOption, SelectedModel, Selection, SettingsSnapshot},
    };
    let models = catalog
        .models
        .iter()
        .map(|model| ModelOption {
            supports_image_input: model.supports_image_input(),
            identity: ModelChoice {
                provider: model.provider.clone(),
                id: model.id.clone(),
            },
            name: model.name.clone(),
            reasoning: model.reasoning,
            context_window: model
                .metadata
                .get("contextWindow")
                .and_then(serde_json::Value::as_u64),
            levels: catalog
                .capabilities_of(&model.identity())
                .map(|cap| {
                    cap.levels
                        .iter()
                        .map(|level| ThinkingChoice(level.as_str().into()))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    let choice = catalog.default.model.as_ref().map(|model| ModelChoice {
        provider: model.provider.clone(),
        id: model.id.clone(),
    });
    let selected = catalog
        .default
        .model
        .as_ref()
        .and_then(|model| catalog.model(model));
    let local = Selection {
        model: choice.clone(),
        selected_model: selected.map(|model| SelectedModel {
            identity: choice.clone().unwrap(),
            name: model.name.clone(),
            reasoning: model.reasoning,
            context_window: model
                .metadata
                .get("contextWindow")
                .and_then(serde_json::Value::as_u64),
        }),
        thinking: catalog
            .default
            .thinking
            .as_ref()
            .map(|level| ThinkingChoice(level.as_str().into())),
    };
    let levels = catalog
        .default
        .model
        .as_ref()
        .and_then(|model| catalog.capabilities_of(model))
        .map(|cap| {
            cap.levels
                .iter()
                .map(|level| ThinkingChoice(level.as_str().into()))
                .collect()
        })
        .unwrap_or_default();
    let mut controls = octarium_api::snapshots::SettingsControls::default();
    controls.options =
        octarium_api::snapshots::offline_options_control(&catalog.session_options, &[]);
    SettingsSnapshot {
        controls,
        local: Some(local),
        models,
        levels_model: choice,
        levels,
        catalog_loaded: true,
        ..Default::default()
    }
}

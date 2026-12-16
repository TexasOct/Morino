//! Models, reasoning levels and the selection the product actually records.
//!
//! These are the *product's* vocabulary for what an agent runs. Implementations
//! map their own identifier schemes onto [`ModelIdentity`]; the product never
//! parses provider-specific model strings.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use octarium_domain::session::settings::SessionOption;
use octarium_domain::session::{model::ThinkingLevel, settings::SessionOptionChange};

/// Stable model identity: provider namespace plus model id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ModelIdentity {
    pub provider: String,
    #[serde(alias = "modelId", alias = "model")]
    pub id: String,
}

impl ModelIdentity {
    pub fn new(provider: impl Into<String>, id: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            id: id.into(),
        }
    }
}

impl std::fmt::Display for ModelIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.provider, self.id)
    }
}

/// One selectable model as the agent reports it. Unrecognized metadata is kept
/// verbatim so a richer agent does not need an older UI to understand it.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct AvailableModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(flatten, default)]
    pub metadata: Map<String, Value>,
}

impl AvailableModel {
    /// Whether the model registry explicitly declares image input.
    pub fn supports_image_input(&self) -> bool {
        self.metadata
            .get("input")
            .and_then(Value::as_array)
            .is_some_and(|input| input.iter().any(|kind| kind.as_str() == Some("image")))
    }

    pub fn identity(&self) -> ModelIdentity {
        ModelIdentity::new(self.provider.clone(), self.id.clone())
    }
}

/// Reasoning levels a specific model supports and the defaults around them.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub model: ModelIdentity,
    pub levels: Vec<ThinkingLevel>,
    pub default_thinking: ThinkingLevel,
    /// Level used when continuing a session that already has messages.
    pub continuation_thinking: ThinkingLevel,
    /// True when the entry is a synthetic/alias model rather than a real one.
    #[serde(rename = "isVirtual")]
    pub virtual_model: bool,
}

/// Session-free catalog. Implementations may read it from disk, a subprocess, a
/// network service or a cache; nothing above this type knows which.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct ModelCatalog {
    pub models: Vec<AvailableModel>,
    pub capabilities: Vec<ModelCapabilities>,
    pub default: ModelDefaults,
    /// Session options advertised by the provider without starting a conversation
    /// (for example ACP modes/permission presets or provider-declared static modes).
    #[serde(default)]
    pub session_options: Vec<SessionOption>,
}

/// Agent-supplied defaults, independent of recorded and requested choices.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct ModelDefaults {
    pub model: Option<ModelIdentity>,
    pub thinking: Option<ThinkingLevel>,
}

/// Compatibility reader for clients that need only the session-free model catalog.
pub type ModelCatalogReader =
    std::sync::Arc<dyn Fn(&std::path::Path) -> Result<ModelCatalog, String> + Send + Sync>;

impl ModelCatalog {
    pub fn recorded_identity<'a>(
        capabilities: &[ModelCapabilities],
        recorded: Option<&'a RecordedSelection>,
    ) -> Option<&'a ModelIdentity> {
        recorded.and_then(|s| {
            s.preceding_model_change
                .as_ref()
                .filter(|marker| {
                    capabilities
                        .iter()
                        .any(|c| &c.model == *marker && c.virtual_model)
                })
                .or(s.model.as_ref())
        })
    }

    pub fn selection(
        models: &[AvailableModel],
        capabilities: &[ModelCapabilities],
        default: &ModelDefaults,
        recorded: Option<&RecordedSelection>,
        session: &str,
    ) -> SessionSelection {
        let recorded_identity = Self::recorded_identity(capabilities, recorded);
        let identity = recorded_identity.or(default.model.as_ref());
        let model = models
            .iter()
            .find(|m| Some(&m.identity()) == identity)
            .or_else(|| {
                let target = identity?;
                models.iter().find(|m| {
                    m.provider == target.provider
                        && m.metadata.get("resolvedModel").and_then(Value::as_str)
                            == Some(target.id.as_str())
                })
            })
            .cloned();
        let capability = model
            .as_ref()
            .and_then(|m| capabilities.iter().find(|c| c.model == m.identity()));
        SessionSelection {
            session_id: session.to_owned(),
            model,
            thinking_level: recorded.and_then(|s| s.thinking.clone()).or_else(|| {
                if recorded.is_some_and(|s| s.has_messages) {
                    capability.map(|c| c.continuation_thinking.clone())
                } else if recorded_identity.is_some() {
                    capability.map(|c| c.default_thinking.clone())
                } else {
                    default.thinking.clone()
                }
            }),
            is_streaming: None,
            is_compacting: None,
            session_name: None,
            session_file: None,
            settings: None,
        }
    }

    pub fn model(&self, identity: &ModelIdentity) -> Option<&AvailableModel> {
        self.models
            .iter()
            .find(|model| &model.identity() == identity)
    }

    pub fn capabilities_of(&self, identity: &ModelIdentity) -> Option<&ModelCapabilities> {
        self.capabilities
            .iter()
            .find(|capability| &capability.model == identity)
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }
}

/// A selection the product asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub model: Option<ModelIdentity>,
    pub thinking: Option<ThinkingLevel>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.thinking.is_none()
    }
}

/// A selection recovered from an existing transcript rather than chosen now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordedSelection {
    pub model: Option<ModelIdentity>,
    pub thinking: Option<ThinkingLevel>,
    /// Marker preceding the latest physical reply. Catalog facts determine whether
    /// it still names a registered virtual model.
    pub preceding_model_change: Option<ModelIdentity>,
    pub has_messages: bool,
    /// Explicit user-selected launch options for the first turn (permission/mode/
    /// provider options). Historical session-only observations must not populate this.
    pub options: Vec<SessionOptionChange>,
}

impl RecordedSelection {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.thinking.is_none() && self.options.is_empty()
    }

    pub fn with_options(mut self, options: Vec<SessionOptionChange>) -> Self {
        self.options = options;
        self
    }
}

impl From<&Selection> for RecordedSelection {
    fn from(selection: &Selection) -> Self {
        Self {
            model: selection.model.clone(),
            thinking: selection.thinking.clone(),
            ..Self::default()
        }
    }
}

impl From<&RecordedSelection> for Selection {
    fn from(recorded: &RecordedSelection) -> Self {
        Self {
            model: recorded.model.clone(),
            thinking: recorded.thinking.clone(),
        }
    }
}

/// Session-discovered settings, supplied atomically with effective selection.
/// Absence preserves the adapter's static catalog/selection contract. A cached
/// observation may display facts but cannot resolve an uncertain remote setter.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SessionSettingsFacts {
    pub revision: u64,
    pub models: Vec<AvailableModel>,
    pub model_available: bool,
    pub thinking_available: bool,
    /// Complete advertised values for this exact settings observation.
    pub thinking_levels: Vec<ThinkingLevel>,
    /// Advertised presentation only; opaque values remain the selection identity.
    pub model_choices: Vec<octarium_domain::session::settings::SessionOptionChoice>,
    pub thinking_choices: Vec<octarium_domain::session::settings::SessionOptionChoice>,
    pub input: Option<octarium_domain::session::prompt::PromptInputPolicy>,
    pub options: Vec<octarium_domain::session::settings::SessionOption>,
    pub can_resolve_uncertainty: bool,
}

impl SessionSettingsFacts {
    pub fn discovered(
        revision: u64,
        models: Vec<AvailableModel>,
        model_available: bool,
        thinking_available: bool,
    ) -> Self {
        Self {
            revision,
            models,
            model_available,
            thinking_available,
            thinking_levels: Vec::new(),
            model_choices: Vec::new(),
            thinking_choices: Vec::new(),
            input: None,
            options: Vec::new(),
            can_resolve_uncertainty: false,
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
        input: octarium_domain::session::prompt::PromptInputPolicy,
    ) -> Self {
        self.input = Some(input);
        self
    }

    pub fn with_thinking_levels(mut self, levels: Vec<ThinkingLevel>) -> Self {
        self.thinking_levels = levels;
        self
    }
}

/// Confirmed runtime facts. Missing activity flags cannot establish idleness.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionSelection {
    pub session_id: String,
    pub model: Option<AvailableModel>,
    pub thinking_level: Option<ThinkingLevel>,
    pub session_name: Option<String>,
    pub session_file: Option<String>,
    pub is_streaming: Option<bool>,
    pub is_compacting: Option<bool>,
    pub settings: Option<SessionSettingsFacts>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn saved_message_defaults_use_continuation_for_recorded_and_fallback_models() {
        let data: ModelCatalog = serde_json::from_value(json!({
            "models":[{"provider":"p","id":"a","name":"A","reasoning":true}],
            "capabilities":[{"model":{"provider":"p","modelId":"a"},"levels":["low","high"],
                "defaultThinking":"high","continuationThinking":"low","isVirtual":false}],
            "default":{"model":{"provider":"p","modelId":"a"},"thinking":"high"}
        }))
        .unwrap();
        for model in [None, Some(data.models[0].identity())] {
            for has_messages in [false, true] {
                for thinking in [None, Some(ThinkingLevel::Max)] {
                    let recorded = RecordedSelection {
                        model: model.clone(),
                        thinking: thinking.clone(),
                        has_messages,
                        ..Default::default()
                    };
                    let selected = ModelCatalog::selection(
                        &data.models,
                        &data.capabilities,
                        &data.default,
                        Some(&recorded),
                        "s",
                    );
                    assert_eq!(
                        selected.model.as_ref().unwrap().identity(),
                        data.models[0].identity()
                    );
                    assert_eq!(
                        selected.thinking_level,
                        thinking.or(Some(if has_messages {
                            ThinkingLevel::Low
                        } else {
                            ThinkingLevel::High
                        }))
                    );
                }
            }
        }
    }

    #[test]
    fn unavailable_registered_virtual_model_keeps_identity_without_forcing_fallback_thinking() {
        let data: ModelCatalog = serde_json::from_value(json!({
            "models":[{"provider":"physical","id":"answer","name":"Answer","reasoning":true}],
            "capabilities":[{"model":{"provider":"router","modelId":"auto"},
                "levels":["low"],"defaultThinking":"low","continuationThinking":"low","isVirtual":true}],
            "default":{"model":{"provider":"physical","modelId":"answer"},"thinking":"high"}
        })).unwrap();
        let mut recorded = RecordedSelection {
            model: Some(data.models[0].identity()),
            preceding_model_change: Some(data.capabilities[0].model.clone()),
            has_messages: true,
            ..Default::default()
        };
        assert_eq!(
            ModelCatalog::recorded_identity(&data.capabilities, Some(&recorded)),
            Some(&data.capabilities[0].model)
        );
        let select = |recorded: &RecordedSelection| {
            ModelCatalog::selection(
                &data.models,
                &data.capabilities,
                &data.default,
                Some(recorded),
                "s",
            )
        };
        let selected = select(&recorded);
        assert!(selected.model.is_none());
        assert!(selected.thinking_level.is_none());
        recorded.thinking = Some(ThinkingLevel::High);
        assert_eq!(select(&recorded).thinking_level, Some(ThinkingLevel::High));
    }

    #[test]
    fn selection_matches_resolved_model_metadata_when_exact_id_is_an_alias() {
        let data: ModelCatalog = serde_json::from_value(json!({
            "models":[{
                "provider":"claude",
                "id":"default",
                "name":"Default",
                "reasoning":true,
                "resolvedModel":"claude-sonnet-4-5"
            }],
            "capabilities":[{
                "model":{"provider":"claude","modelId":"default"},
                "levels":["low","medium","high"],
                "defaultThinking":"medium",
                "continuationThinking":"medium",
                "isVirtual":true
            }],
            "default":{"model":{"provider":"claude","modelId":"default"},"thinking":"medium"}
        }))
        .unwrap();
        let recorded = RecordedSelection {
            model: Some(ModelIdentity::new("claude", "claude-sonnet-4-5")),
            has_messages: true,
            ..Default::default()
        };
        let selected = ModelCatalog::selection(
            &data.models,
            &data.capabilities,
            &data.default,
            Some(&recorded),
            "s",
        );
        assert_eq!(
            selected.model.as_ref().map(AvailableModel::identity),
            Some(ModelIdentity::new("claude", "default"))
        );
        assert_eq!(selected.thinking_level, Some(ThinkingLevel::Medium));
    }
}

//! Bounded evidence from explicit settings reads. Validation never initiates discovery.
use std::{collections::HashMap, sync::Arc};

use octarium_agent_protocol::{
    AgentAvailability, ModelCatalog, ModelDefaults, ModelIdentity, SettingsDiscovery, ThinkingLevel,
};
use octarium_api::workspace::{
    drafts::{WorkspaceDraftAttachment, WorkspaceDraftPayload, WorkspaceDraftSettings},
    provisioning::WorkspaceReservationPreflight,
};
use octarium_api::{BackendError, ErrorCode};
use octarium_domain::{
    session::{PromptFile, prompt::prompt_delivery_text},
    workspace::ProjectId,
};
use octarium_sync::PoisonExt;

use super::AgentDirectory;

const MAX_CACHED_PROJECT_AGENTS: usize = 64;
const MAX_CACHED_MODELS: usize = 512;

#[derive(Default)]
pub(super) struct SettingsCache {
    sequence: u64,
    entries: HashMap<(ProjectId, String), CacheEntry>,
}
struct CacheEntry {
    sequence: u64,
    catalog: Option<CachedCatalog>,
}
struct CachedCatalog {
    models: HashMap<ModelIdentity, Vec<ThinkingLevel>>,
    image_models: std::collections::HashSet<ModelIdentity>,
    default: ModelDefaults,
}
impl CachedCatalog {
    fn capture(catalog: &ModelCatalog) -> Option<Self> {
        let valid_identity = |id: &ModelIdentity| {
            [&id.provider, &id.id]
                .into_iter()
                .all(|s| !s.is_empty() && s.len() <= 512)
        };
        if catalog.models.is_empty()
            || catalog.models.len() > MAX_CACHED_MODELS
            || catalog.capabilities.len() > MAX_CACHED_MODELS
        {
            return None;
        }
        let mut models = HashMap::new();
        let mut image_models = std::collections::HashSet::new();
        for model in &catalog.models {
            let identity = model.identity();
            if model.supports_image_input() {
                image_models.insert(identity.clone());
            }
            if !valid_identity(&identity) || models.insert(identity, Vec::new()).is_some() {
                return None;
            }
        }
        let mut seen = std::collections::HashSet::new();
        for capability in &catalog.capabilities {
            if capability.levels.len() > 32 || !seen.insert(&capability.model) {
                return None;
            }
            if let Some(levels) = models.get_mut(&capability.model) {
                *levels = capability
                    .levels
                    .iter()
                    .filter(|level| level.is_known())
                    .cloned()
                    .collect();
            }
        }
        if catalog
            .default
            .model
            .as_ref()
            .is_some_and(|id| !valid_identity(id))
            || catalog
                .default
                .thinking
                .as_ref()
                .is_some_and(|level| !level.is_known())
        {
            return None;
        }
        Some(Self {
            models,
            image_models,
            default: catalog.default.clone(),
        })
    }

    fn validate(
        &self,
        settings: &WorkspaceDraftSettings,
        images: bool,
    ) -> Result<(), BackendError> {
        let requested = settings
            .model
            .as_ref()
            .map(|model| ModelIdentity::new(&model.provider, &model.id));
        let model = requested
            .as_ref()
            .or(self.default.model.as_ref())
            .ok_or_else(|| unavailable("No cached effective model is known"))?;
        let levels = self
            .models
            .get(model)
            .ok_or_else(|| unavailable("Requested model is not in the cached catalog"))?;
        if images && !self.image_models.contains(model) {
            return Err(unavailable(
                "The selected model does not declare image input",
            ));
        }
        if let Some(level) = &settings.thinking {
            let level = ThinkingLevel::from(level.as_str());
            if !level.is_known() || !levels.contains(&level) {
                return Err(unavailable(
                    "Requested thinking level is not in the cached model policy",
                ));
            }
        }
        Ok(())
    }
}

impl AgentDirectory {
    /// This is the explicit, possibly process-backed discovery path, NOT preflight.
    pub(super) fn read_project_catalog(
        &self,
        project: &ProjectId,
        key: &str,
    ) -> Result<ModelCatalog, String> {
        let registration = self.registration(key).map_err(|error| error.to_string())?;
        let cache_key = (project.clone(), key.to_owned());
        let sequence = {
            let mut cache = self.settings_cache.lock_or_recover();
            let sequence = cache
                .sequence
                .checked_add(1)
                .ok_or("Settings cache sequence exhausted")?;
            cache.sequence = sequence;
            if !cache.entries.contains_key(&cache_key)
                && cache.entries.len() == MAX_CACHED_PROJECT_AGENTS
                && let Some(oldest) = cache
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.sequence)
                    .map(|(key, _)| key.clone())
            {
                cache.entries.remove(&oldest);
            }
            // Invalidate old evidence before a refresh; an older in-flight read
            // must not revive it after a newer read fails.
            cache.entries.insert(
                cache_key.clone(),
                CacheEntry {
                    sequence,
                    catalog: None,
                },
            );
            sequence
        };
        let result = registration
            .catalog
            .ok_or("Agent has no catalog")?
            .model_catalog(project.as_path())
            .map_err(|error| error.to_string());
        let mut cache = self.settings_cache.lock_or_recover();
        if let Some(entry) = cache
            .entries
            .get_mut(&cache_key)
            .filter(|entry| entry.sequence == sequence)
        {
            entry.catalog = result.as_ref().ok().and_then(CachedCatalog::capture);
        }
        result
    }

    pub fn workspace_reservation_preflight(
        &self,
        project: &ProjectId,
    ) -> Arc<dyn WorkspaceReservationPreflight + Send + Sync> {
        Arc::new(Preflight {
            directory: self.clone(),
            project: project.clone(),
        })
    }
}

struct Preflight {
    directory: AgentDirectory,
    project: ProjectId,
}
impl WorkspaceReservationPreflight for Preflight {
    fn validate_session(
        &self,
        agent: &str,
        settings: &WorkspaceDraftSettings,
        payload: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        let registration = self.directory.registration(agent)?;
        if matches!(
            registration.profile.availability(),
            AgentAvailability::Unavailable(_)
        ) || registration.profile.settings_discovery() != SettingsDiscovery::Offline
        {
            return Err(unavailable(
                "Agent is unavailable for pre-runtime reservation",
            ));
        }
        let policy = registration
            .profile
            .workspace_reservation_input_policy()
            .ok_or_else(|| unavailable("Agent has no verified reservation input policy"))?;
        let images = payload
            .attachments
            .iter()
            .any(|entry| matches!(entry, WorkspaceDraftAttachment::Image { .. }));
        if images {
            if agent != "pi" || settings.model.is_none() {
                return Err(unavailable("Reserved images require an explicit Pi model"));
            }
            payload.first_prompt_images()?;
        }
        {
            let cache = self.directory.settings_cache.lock_or_recover();
            cache
                .entries
                .get(&(self.project.clone(), agent.to_owned()))
                .and_then(|entry| entry.catalog.as_ref())
                .ok_or_else(|| unavailable("Discover project settings before reserving"))?
                .validate(settings, images)?;
        }
        let mut files = Vec::new();
        for attachment in &payload.attachments {
            match attachment {
                WorkspaceDraftAttachment::Image { .. } => {}
                WorkspaceDraftAttachment::TextFile { name, text } => files.push(PromptFile {
                    name: name.clone(),
                    text: Arc::from(text.as_str()),
                }),
            }
        }
        let text = prompt_delivery_text(&payload.text, &files);
        if policy
            .max_text_bytes
            .is_some_and(|limit| text.len() > limit)
        {
            return Err(BackendError::new(
                ErrorCode::Oversized,
                "Frozen prompt exceeds the agent text ceiling after file framing",
            ));
        }
        Ok(())
    }
}
fn unavailable(detail: &str) -> BackendError {
    BackendError::new(ErrorCode::Unsupported, detail)
}

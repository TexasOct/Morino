//! Agent directory: which agents exist, which agent owns a durable session and
//! which project/session settings a lookup may use.
//!
//! [`AgentDirectory`] is a cloneable handle over the registered implementations. A
//! workspace-scoped directory reads durable state from the workspace registry; an
//! injected one-adapter host reads it from the in-memory maps. Native
//! identity adoption lives in `native`, candidate selection and durable binding in
//! `binding`, and the paged-history catalog and runtime host adapters in `catalog`
//! and `host`.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use octarium_agent_protocol::{
    AgentAvailability, AgentCatalog, AgentCatalogError, AgentKey, AgentLaunchRequest, AgentProfile,
    AgentRegistration, AgentRegistry, AgentStartError, ModelCatalog, NativeSessionIdentity,
    PreparedStart, RegistryError, StartPreparation,
};
use octarium_api::{BackendError, ErrorCode, WorkspaceKey};
use octarium_domain::{SessionId, workspace::ProjectId};
use octarium_store::workspaces::WorkspaceRegistryAdapter;
use octarium_sync::PoisonExt;

mod binding;
mod catalog;
mod host;
mod native;
mod provisioning;
#[cfg(test)]
mod tests;

use crate::settings::settings_snapshot;

#[derive(Clone)]
pub struct AgentDirectory {
    registry: Arc<AgentRegistry>,
    default_agent: AgentKey,
    scope: Option<(WorkspaceRegistryAdapter, WorkspaceKey)>,
    bindings: Arc<Mutex<HashMap<SessionId, AgentKey>>>,
    storage_override: Option<PathBuf>,
    native_bindings: Arc<Mutex<HashMap<SessionId, (AgentKey, NativeSessionIdentity)>>>,
    settings_cache: Arc<Mutex<provisioning::SettingsCache>>,
}

impl AgentDirectory {
    pub fn new(registry: AgentRegistry, default_agent: AgentKey) -> Result<Self, RegistryError> {
        registry.registration(&default_agent)?;
        for key in registry.keys() {
            registry.catalog(key)?;
        }
        Ok(Self {
            registry: Arc::new(registry),
            default_agent,
            scope: None,
            bindings: Default::default(),
            storage_override: None,
            native_bindings: Default::default(),
            settings_cache: Default::default(),
        })
    }
    pub fn scoped(&self, registry: WorkspaceRegistryAdapter, workspace: WorkspaceKey) -> Self {
        Self {
            registry: self.registry.clone(),
            default_agent: self.default_agent.clone(),
            scope: Some((registry, workspace)),
            bindings: Default::default(),
            storage_override: self.storage_override.clone(),
            native_bindings: Default::default(),
            settings_cache: self.settings_cache.clone(),
        }
    }
    pub fn with_storage_override(mut self, root: Option<PathBuf>) -> Self {
        self.storage_override = root;
        self
    }
    pub fn resolution_known(&self, key: &str) -> bool {
        self.registry
            .profile(&AgentKey::new(key))
            .is_ok_and(|profile| !matches!(profile.availability(), AgentAvailability::Unknown))
    }
    pub fn descriptors(&self) -> Vec<octarium_api::snapshots::AgentOption> {
        let mut options = self
            .registry
            .keys()
            .filter_map(|key| self.registry.profile(key).ok())
            .map(|profile| {
                let identity = profile.identity();
                let availability = profile.availability();
                let reason = match &availability {
                    AgentAvailability::Unavailable(unavailable) => Some(
                        unavailable
                            .hint
                            .clone()
                            .unwrap_or_else(|| format!("{:?}", unavailable.reason)),
                    ),
                    _ => None,
                };
                octarium_api::snapshots::AgentOption::new(
                    identity.key.as_str(),
                    identity.display_name,
                    !matches!(availability, AgentAvailability::Unavailable(_)),
                    reason,
                )
            })
            .collect::<Vec<_>>();
        options.sort_by(|a, b| a.key.cmp(&b.key));
        options
    }
    pub fn registration(&self, key: &str) -> Result<AgentRegistration, BackendError> {
        self.registry
            .registration(&AgentKey::new(key))
            .map_err(|_| BackendError::new(ErrorCode::Unsupported, "Agent is not registered"))
    }
    pub fn default_key(&self) -> AgentKey {
        self.default_agent.clone()
    }

    pub fn key(&self, id: &SessionId) -> Result<AgentKey, BackendError> {
        if let Some((registry, workspace)) = &self.scope {
            return registry
                .session_agent(&workspace.workspace, id, self.default_agent.as_str())?
                .map(AgentKey::new)
                .ok_or_else(|| {
                    BackendError::new(ErrorCode::NotFound, "session is not registered")
                });
        }
        // Identity and its agent are published atomically in the native map.
        // Prefer that pair over the provisional pre-start routing cache.
        if let Some((agent, _)) = self.native_bindings.lock_or_recover().get(id) {
            return Ok(agent.clone());
        }
        Ok(self
            .bindings
            .lock_or_recover()
            .get(id)
            .cloned()
            .unwrap_or_else(|| self.default_agent.clone()))
    }
    /// Prepare a slow start without the runtime host's writer lock. An adapter
    /// participates by answering with a prepared payload (ACP's handshake is the
    /// slow one); every other adapter keeps the synchronous `start` path.
    pub fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<PreparedStart, AgentStartError>> {
        let key = self.candidate_key(&request.session, None).ok()?;
        let registration = self.registry.registration(&key).ok()?;
        let mut host = registration.factory.host();
        host.set_permission_consumer(preparation.permission_consumer.clone());
        host.set_event_ready_wake(preparation.event_ready_wake.clone());
        host.set_logger(preparation.logger.clone());
        if let Some(identity) = preparation.identity.clone() {
            host.bind_session_identity(&request.session, identity);
        }
        match host.prepare_start(request, preparation) {
            Some(Ok(payload)) => Some(Ok(PreparedStart::new(
                key,
                request.session.clone(),
                payload,
            ))),
            Some(Err(error)) => Some(Err(error)),
            None => None,
        }
    }

    pub fn profile(&self, id: &SessionId) -> Option<Arc<dyn AgentProfile>> {
        self.key(id)
            .ok()
            .and_then(|key| self.registry.profile(&key).ok())
    }
    pub fn catalog(&self, id: &SessionId) -> Result<Arc<dyn AgentCatalog>, AgentCatalogError> {
        let key = self.key(id).map_err(|error| AgentCatalogError::Denied {
            detail: error.to_string(),
        })?;
        self.registry
            .catalog(&key)
            .map_err(|error| error.as_catalog_error())
    }
    pub fn session_root(
        &self,
        id: &SessionId,
        workspace: &Path,
    ) -> Result<PathBuf, AgentCatalogError> {
        match &self.storage_override {
            Some(root) => Ok(root.clone()),
            None => self.catalog(id)?.storage_root(workspace),
        }
    }
    pub fn project_catalog(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
    ) -> Result<ModelCatalog, String> {
        let key = registry
            .project_agent(project, self.default_agent.as_str())
            .map_err(|error| error.to_string())?;
        self.read_project_catalog(project, &key)
    }
    pub fn project_settings(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        agent: Option<&str>,
    ) -> Result<octarium_api::snapshots::ProjectAgentSettings, String> {
        let selected = registry
            .project_agent(project, self.default_agent.as_str())
            .map_err(|e| e.to_string())?;
        let key = agent.unwrap_or(&selected);
        let registration = self.registration(key).map_err(|e| e.to_string())?;
        let session_settings_required = registration.profile.settings_discovery()
            == octarium_agent_protocol::SettingsDiscovery::Session;
        let settings = match self.read_project_catalog(project, key) {
            Ok(catalog) => settings_snapshot(&catalog),
            Err(error) => octarium_api::snapshots::SettingsSnapshot {
                catalog_error: Some(error.to_string()),
                ..Default::default()
            },
        };
        Ok(octarium_api::snapshots::ProjectAgentSettings::new(
            self.descriptors(),
            key,
            octarium_api::snapshots::SettingsSnapshot {
                agent: Some(key.into()),
                project_agent: Some(selected.clone()),
                project: Some(project.clone()),
                agents: self.descriptors(),
                session_settings_required,
                ..settings
            },
        ))
    }
    pub fn choose_project(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        key: &str,
    ) -> Result<(), BackendError> {
        self.registration(key)?;
        registry.set_project_agent(project, key.to_owned(), self.default_agent.as_str())?;
        Ok(())
    }
}

#[cfg(test)]
impl AgentDirectory {
    /// Bindings admitted before a durable commit, as seen by ownership tests.
    fn routing_cache(&self) -> HashMap<SessionId, AgentKey> {
        self.bindings.lock_or_recover().clone()
    }

    /// Confirmed native identities, as seen by adoption and reuse tests.
    fn confirmed_native_bindings(&self) -> HashMap<SessionId, (AgentKey, NativeSessionIdentity)> {
        self.native_bindings.lock_or_recover().clone()
    }
}

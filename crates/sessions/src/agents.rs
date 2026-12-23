//! The agent-directory seam the session runtime composes.
//!
//! Session scheduling needs catalog, profile and binding answers for a session,
//! but the directory owns registrations and durable bindings that belong to the
//! backend. The runtime therefore stores a [`SessionAgentDirectory`] and the
//! backend supplies its implementation.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_agent_protocol::{
    AgentCatalog, AgentCatalogError, AgentKey, AgentLaunchRequest, AgentProfile, AgentRegistration,
    AgentStartError, ModelCatalog, NativeSessionIdentity, PreparedStart, StartPreparation,
};
use octarium_agents::AgentDirectory;
use octarium_api::{
    BackendError, ErrorCode,
    snapshots::{AgentOption, ProjectAgentSettings},
};
use octarium_domain::{SessionId, workspace::ProjectId};
use octarium_store::workspaces::WorkspaceRegistryAdapter;

/// Agent answers the session runtime and its host need for one session.
pub trait SessionAgentDirectory: Send + Sync {
    /// The profile bound to `id`, if the directory resolves one.
    fn profile(&self, id: &SessionId) -> Option<Arc<dyn AgentProfile>>;
    /// The storage root the bound agent uses for `id` inside `workspace`.
    fn session_root(&self, id: &SessionId, workspace: &Path) -> Result<PathBuf, AgentCatalogError>;
    /// The catalog of the agent bound to `id`.
    fn bound_catalog(&self, id: &SessionId) -> Result<Arc<dyn AgentCatalog>, AgentCatalogError>;
    /// Capture the confirmed history owner and identity together.
    fn history_catalog(
        &self,
        id: &SessionId,
    ) -> Result<(Arc<dyn AgentCatalog>, NativeSessionIdentity), AgentCatalogError>;
    /// The agent `id` would bind, resolving provenance before any durable write.
    fn candidate_key(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError>;
    /// The catalog of the candidate agent, before binding it.
    fn candidate_catalog(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<Arc<dyn AgentCatalog>, BackendError>;
    /// Static registration lookup for an already preselected fresh owner. No
    /// session/project lookup, binding or discovery is permitted here.
    fn preselected_registration(&self, _agent: &str) -> Result<AgentRegistration, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "preselected registration unavailable",
        ))
    }
    /// Permanently binds `id` to the candidate agent.
    /// Optional slow connection preparation. The default keeps the synchronous
    /// start path for adapters without a two-phase handshake.
    fn prepare_start(
        &self,
        _request: &AgentLaunchRequest,
        _preparation: StartPreparation,
    ) -> Option<Result<PreparedStart, AgentStartError>> {
        None
    }

    fn bind_selected(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError>;
    /// Creates a fresh immutable owner and updates its project default in one
    /// durable transaction. Implementations must never compose separate writes.
    fn bind_new_with_project_agent(
        &self,
        _id: &SessionId,
        _agent: &str,
    ) -> Result<AgentKey, BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "atomic project agent creation unavailable",
        ))
    }
    /// The agent bound to `id`.
    fn key(&self, id: &SessionId) -> Result<AgentKey, BackendError>;
    /// Every registered agent, as published to snapshots.
    fn descriptors(&self) -> Vec<AgentOption>;
    /// The directory's fallback agent.
    fn default_key(&self) -> AgentKey;
    /// The project-scoped model catalog of the fallback agent.
    fn project_catalog(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
    ) -> Result<ModelCatalog, String>;
    /// Project-scoped agent settings for `agent` or the selected project agent.
    fn project_settings(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        agent: Option<&str>,
    ) -> Result<ProjectAgentSettings, String>;
    /// Persists the project's agent selection.
    fn choose_project(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        key: &str,
    ) -> Result<(), BackendError>;
}

impl SessionAgentDirectory for AgentDirectory {
    fn profile(&self, id: &SessionId) -> Option<Arc<dyn AgentProfile>> {
        AgentDirectory::profile(self, id)
    }

    fn session_root(&self, id: &SessionId, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        AgentDirectory::session_root(self, id, workspace)
    }

    fn bound_catalog(&self, id: &SessionId) -> Result<Arc<dyn AgentCatalog>, AgentCatalogError> {
        AgentDirectory::bound_catalog(self, id)
    }

    fn history_catalog(
        &self,
        id: &SessionId,
    ) -> Result<(Arc<dyn AgentCatalog>, NativeSessionIdentity), AgentCatalogError> {
        AgentDirectory::history_catalog(self, id)
    }

    fn candidate_key(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError> {
        AgentDirectory::candidate_key(self, id, requested)
    }

    fn candidate_catalog(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<Arc<dyn AgentCatalog>, BackendError> {
        AgentDirectory::candidate_catalog(self, id, requested)
    }

    fn preselected_registration(&self, agent: &str) -> Result<AgentRegistration, BackendError> {
        self.registration(agent)
    }

    fn bind_selected(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError> {
        AgentDirectory::bind_selected(self, id, requested)
    }
    fn prepare_start(
        &self,
        request: &AgentLaunchRequest,
        preparation: StartPreparation,
    ) -> Option<Result<PreparedStart, AgentStartError>> {
        AgentDirectory::prepare_start(self, request, preparation)
    }

    fn bind_new_with_project_agent(
        &self,
        id: &SessionId,
        agent: &str,
    ) -> Result<AgentKey, BackendError> {
        AgentDirectory::bind_new_with_project_agent(self, id, agent)
    }

    fn key(&self, id: &SessionId) -> Result<AgentKey, BackendError> {
        AgentDirectory::key(self, id)
    }

    fn descriptors(&self) -> Vec<AgentOption> {
        AgentDirectory::descriptors(self)
    }

    fn default_key(&self) -> AgentKey {
        AgentDirectory::default_key(self)
    }

    fn project_catalog(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
    ) -> Result<ModelCatalog, String> {
        AgentDirectory::project_catalog(self, registry, project)
    }

    fn project_settings(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        agent: Option<&str>,
    ) -> Result<ProjectAgentSettings, String> {
        AgentDirectory::project_settings(self, registry, project, agent)
    }

    fn choose_project(
        &self,
        registry: &WorkspaceRegistryAdapter,
        project: &ProjectId,
        key: &str,
    ) -> Result<(), BackendError> {
        AgentDirectory::choose_project(self, registry, project, key)
    }
}

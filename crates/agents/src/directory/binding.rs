//! Candidate selection and durable session ownership.
//!
//! A candidate is resolved and validated against the registry before ownership
//! changes. The durable commit lives in the workspace registry; an unscoped
//! directory only caches the routing decision in memory after that commit.
use std::sync::Arc;

use morino_agent_protocol::{AgentCatalog, AgentKey};
use morino_api::{BackendError, ErrorCode};
use morino_domain::SessionId;
use morino_sync::PoisonExt;

use super::AgentDirectory;

impl AgentDirectory {
    pub fn bind(&self, id: &SessionId) -> Result<AgentKey, BackendError> {
        self.bind_selected(id, None)
    }
    /// Resolve provenance and registration before any durable ownership change.
    pub fn candidate_key(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError> {
        let cached = self.bindings.lock_or_recover().get(id).cloned();
        let durable = if let Some((registry, workspace)) = &self.scope {
            registry
                .session_agent(&workspace.workspace, id, self.default_agent.as_str())?
                .map(AgentKey::new)
        } else {
            None
        };
        let native = self
            .scope
            .is_none()
            .then(|| {
                self.native_bindings
                    .lock_or_recover()
                    .get(id)
                    .map(|(agent, _)| agent.clone())
            })
            .flatten();
        let owner = durable.or(native).or(cached);
        if requested
            .is_some_and(|requested| owner.as_ref().is_some_and(|key| key.as_str() != requested))
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "session agent cannot be changed",
            ));
        }
        let key = match requested.map(AgentKey::new) {
            Some(req) => {
                if owner.is_none() && !self.is_enabled(req.as_str()) {
                    return Err(BackendError::new(
                        ErrorCode::Unsupported,
                        "Agent is disabled",
                    ));
                }
                req
            }
            None => match owner {
                Some(key) => key,
                None => {
                    let default = self.default_key();
                    if let Some((registry, workspace)) = &self.scope {
                        let (_, project) =
                            registry.registered(&workspace.workspace).ok_or_else(|| {
                                BackendError::new(
                                    ErrorCode::NotFound,
                                    "workspace is not registered",
                                )
                            })?;
                        let stored =
                            registry.project_agent(&project.id, default.as_str())?;
                        if self.is_enabled(stored.as_str()) {
                            AgentKey::new(stored)
                        } else {
                            default
                        }
                    } else {
                        default
                    }
                }
            },
        };
        self.registration(key.as_str())?;
        Ok(key)
    }
    pub fn candidate_catalog(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<Arc<dyn AgentCatalog>, BackendError> {
        self.registration(self.candidate_key(id, requested)?.as_str())?
            .catalog
            .ok_or_else(|| BackendError::new(ErrorCode::Unsupported, "Agent has no catalog"))
    }
    pub fn bind_selected(
        &self,
        id: &SessionId,
        requested: Option<&str>,
    ) -> Result<AgentKey, BackendError> {
        let selected = self.candidate_key(id, requested)?;
        let key = if let Some((registry, workspace)) = &self.scope {
            AgentKey::new(registry.bind_session_agent(
                &workspace.workspace,
                id.clone(),
                Some(selected.as_str()),
                self.default_key().as_str(),
            )?)
        } else {
            selected
        };
        self.registration(key.as_str())?;
        self.bindings
            .lock_or_recover()
            .insert(id.clone(), key.clone());
        Ok(key)
    }
    /// Atomically creates a new immutable owner and selects its project default.
    /// Unlike `bind_selected`, this requires a durable scoped registry.
    pub fn bind_new_with_project_agent(
        &self,
        id: &SessionId,
        agent: &str,
    ) -> Result<AgentKey, BackendError> {
        let selected = self.candidate_key(id, Some(agent))?;
        let (registry, workspace) = self.scope.as_ref().ok_or_else(|| {
            BackendError::new(
                ErrorCode::Unsupported,
                "atomic project agent creation unavailable",
            )
        })?;
        let (agent, _) = registry.bind_new_session_with_project_agent(
            &workspace.workspace,
            id.clone(),
            selected.as_str(),
            self.default_key().as_str(),
        )?;
        // The scoped reader resolves committed ownership from the registry;
        // there is no second fallible publication after the durable commit.
        Ok(AgentKey::new(agent))
    }
}

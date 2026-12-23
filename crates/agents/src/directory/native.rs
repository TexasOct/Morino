//! Confirmed native identity of durable sessions.
//!
//! A native identity is adopted only after the backing host started and reported
//! it. Scoped directories keep the confirmation in the workspace registry binding;
//! an injected legacy host keeps it in memory so a later reader can reject a stale
//! source.
use octarium_agent_protocol::{AgentCatalogError, AgentKey, NativeSessionIdentity};
use octarium_api::{BackendError, ErrorCode};
use octarium_domain::SessionId;
use octarium_store::persistence::SessionBinding;
use octarium_sync::PoisonExt;

use super::AgentDirectory;

impl AgentDirectory {
    pub fn native_identity(&self, id: &SessionId) -> Option<NativeSessionIdentity> {
        if let Some((registry, scope)) = &self.scope {
            return registry
                .session_binding(id)
                .filter(|binding| {
                    binding.workspace_id == scope.workspace
                        && registry.registered(&scope.workspace).is_some()
                })
                .map(|binding| binding.native);
        }
        self.native_bindings
            .lock()
            .ok()?
            .get(id)
            .map(|(_, native)| native.clone())
    }
    pub(super) fn native_id(&self, id: &SessionId) -> Result<SessionId, AgentCatalogError> {
        self.native_identity(id)
            .map(|native| native.session_id)
            .or_else(|| {
                // Explicit compatibility for injected single-adapter legacy hosts.
                (self.scope.is_none() && self.registry.len() == 1).then(|| id.clone())
            })
            .ok_or_else(|| AgentCatalogError::Conflict {
                detail: "Saved session has no confirmed native binding".into(),
            })
    }

    pub(super) fn confirm_native(
        &self,
        id: &SessionId,
        key: &AgentKey,
        native: NativeSessionIdentity,
        revision: Option<u64>,
    ) -> Result<(), BackendError> {
        self.confirm_native_inner(id, key, native, revision, false)
    }

    pub(super) fn confirm_fresh_native(
        &self,
        id: &SessionId,
        key: &AgentKey,
        native: NativeSessionIdentity,
        revision: u64,
    ) -> Result<(), BackendError> {
        self.confirm_native_inner(id, key, native, Some(revision), true)
    }

    fn confirm_native_inner(
        &self,
        id: &SessionId,
        key: &AgentKey,
        native: NativeSessionIdentity,
        revision: Option<u64>,
        fresh: bool,
    ) -> Result<(), BackendError> {
        self.registry
            .catalog(key)
            .map_err(|e| BackendError::new(ErrorCode::Rejected, format!("{e:?}")))?
            .validate_identity(&native)
            .map_err(|e| BackendError::new(ErrorCode::Rejected, e.to_string()))?;
        if let Some((registry, scope)) = &self.scope {
            let binding = SessionBinding::new(
                id.clone(),
                scope.workspace.clone(),
                key.clone(),
                native.clone(),
            );
            let revision = revision.expect("scoped launch authority");
            if fresh {
                registry.confirm_fresh_session_launch(binding, revision)?;
            } else {
                registry.confirm_session_launch(binding, revision)?;
            }
        }
        let mut bindings = self.native_bindings.lock_or_recover();
        if self.scope.is_none()
            && (bindings
                .get(id)
                .is_some_and(|(agent, old)| agent != key || old != &native)
                || bindings.iter().any(|(local, (agent, old))| {
                    local != id && agent == key && old.session_id == native.session_id
                }))
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "Native session identity changed",
            ));
        }
        bindings.insert(id.clone(), (key.clone(), native));
        Ok(())
    }
}

#[cfg(test)]
impl AgentDirectory {
    /// Test-only adoption entry point; production confirms only a started host.
    pub(super) fn confirm_native_for_test(
        &self,
        id: &SessionId,
        key: &AgentKey,
        native: NativeSessionIdentity,
        revision: Option<u64>,
    ) -> Result<(), BackendError> {
        self.confirm_native(id, key, native, revision)
    }
}

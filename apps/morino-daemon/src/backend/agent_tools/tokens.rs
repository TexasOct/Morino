//! Per-session bearer token registry and orchestration nesting depth limits.
use std::{collections::HashMap, sync::Mutex};

use morino_api::WorkspaceKey;
use morino_domain::SessionId;
use morino_sync::PoisonExt;

use crate::ipc::auth::constant_time_eq;

/// Maximum nested orchestration depth allowed for agent-spawned sessions.
pub(crate) const MAX_ORCHESTRATION_DEPTH: u8 = 3;
const TOKEN_BYTES: usize = 32;
const TOKEN_HEX_LEN: usize = TOKEN_BYTES * 2;

/// Authenticated caller identity bound to one bearer token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionToolGrant {
    pub workspace: WorkspaceKey,
    pub session: SessionId,
    pub depth: u8,
}

#[derive(Default)]
struct RegistryState {
    by_token: HashMap<String, SessionToolGrant>,
    by_session: HashMap<(WorkspaceKey, SessionId), String>,
    spawned_depths: HashMap<(WorkspaceKey, SessionId), u8>,
}

/// Process-local registry mapping unguessable bearer tokens to session grants.
#[derive(Default)]
pub(crate) struct TokenRegistry {
    state: Mutex<RegistryState>,
}

impl TokenRegistry {
    pub(crate) fn issue_or_get(&self, workspace: &WorkspaceKey, session: &SessionId) -> String {
        let mut guard = self.state.lock_or_recover();
        let key = (workspace.clone(), session.clone());
        if let Some(existing) = guard.by_session.get(&key) {
            return existing.clone();
        }
        let token = generate_token();
        let depth = guard.spawned_depths.get(&key).copied().unwrap_or(0);
        guard.by_token.insert(
            token.clone(),
            SessionToolGrant {
                workspace: workspace.clone(),
                session: session.clone(),
                depth,
            },
        );
        guard.by_session.insert(key, token.clone());
        token
    }

    pub(crate) fn register_spawned_session(
        &self,
        workspace: &WorkspaceKey,
        session: &SessionId,
        depth: u8,
    ) {
        let mut guard = self.state.lock_or_recover();
        let key = (workspace.clone(), session.clone());
        guard.spawned_depths.insert(key.clone(), depth);
        if let Some(token) = guard.by_session.get(&key).cloned()
            && let Some(grant) = guard.by_token.get_mut(&token)
        {
            grant.depth = depth;
        }
    }

    pub(crate) fn verify(&self, presented: &str) -> Option<SessionToolGrant> {
        if presented.len() != TOKEN_HEX_LEN {
            return None;
        }
        let presented_bytes = presented.as_bytes();
        let guard = self.state.lock_or_recover();
        let mut matched: Option<SessionToolGrant> = None;
        for (token, grant) in &guard.by_token {
            if constant_time_eq(token.as_bytes(), presented_bytes) {
                matched = Some(grant.clone());
            }
        }
        matched
    }

    #[cfg(test)]
    pub(crate) fn revoke_session(&self, workspace: &WorkspaceKey, session: &SessionId) {
        let mut guard = self.state.lock_or_recover();
        let key = (workspace.clone(), session.clone());
        if let Some(token) = guard.by_session.remove(&key) {
            guard.by_token.remove(&token);
        }
        guard.spawned_depths.remove(&key);
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("OS CSPRNG unavailable for MCP token generation");
    let mut out = String::with_capacity(TOKEN_HEX_LEN);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

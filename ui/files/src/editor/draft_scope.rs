//! Choose the namespace for retained file drafts from the observed session order.
use octarium_api::{DraftScope, SessionKey, WorkspaceKey};

pub fn resolve(
    workspace: &WorkspaceKey,
    sessions: &[SessionKey],
    layout_cleared: bool,
) -> DraftScope {
    let session = if layout_cleared {
        sessions.last()
    } else {
        sessions.first().or_else(|| sessions.last())
    };
    match session {
        Some(key) => DraftScope::for_session(
            workspace.backend.clone(),
            workspace.workspace.clone(),
            key.session.clone(),
        ),
        None => DraftScope::new(workspace.backend.clone(), workspace.workspace.clone()),
    }
}

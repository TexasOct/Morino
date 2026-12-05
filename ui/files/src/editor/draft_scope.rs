//! Choose the namespace for retained file drafts from the observed session order.
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_store::persistence::DraftScope;

pub fn resolve(
    workspace: &WorkspaceKey,
    sessions: &[SessionKey],
    first_in_empty_dock: Option<&SessionKey>,
    saved_open: impl IntoIterator<Item = SessionKey>,
) -> DraftScope {
    let session = first_in_empty_dock
        .map(|key| key.session.clone())
        .or_else(|| {
            saved_open
                .into_iter()
                .find(|key| sessions.contains(key))
                .map(|key| key.session)
        })
        .or_else(|| sessions.last().map(|key| key.session.clone()));
    match session {
        Some(session) => DraftScope::for_session(
            workspace.backend.clone(),
            workspace.workspace.clone(),
            session,
        ),
        None => DraftScope::new(workspace.backend.clone(), workspace.workspace.clone()),
    }
}

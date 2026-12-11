//! Session restoration and reading hints from the retained Dock.
use octarium_api::{ErrorCode, ServiceId, SessionKey, WorkspaceKey, identity::ResourceKey};
use octarium_domain::{RuntimeState, SessionId, workspace::WorkspaceTabKey};
use octarium_ui_store::{LayoutRecord, PaneTree, TabContent};
use octarium_ui_window::plugin::{SavedTab, TabItem};

use crate::{controller::mailbox::SessionMailbox, reading::row::SessionRow};

#[cfg(test)]
mod tests;

/// A missing source may retire a saved tab after the dormant session's draft
/// state is known and empty. The host also checks for unflushed local edits.
fn can_discard_missing_saved_tab(row: &SessionRow) -> bool {
    row.incarnation.is_some()
        && row.generation.is_none()
        && row.state == RuntimeState::Dormant
        && row.composer.durable_revision.is_some()
        && row.composer.all_drafts_empty
        && row.composer.text.is_empty()
        && row.composer.attachments.is_empty()
        && row.composer.images.is_empty()
        && !row.composer.pending
        && row.history_error.as_ref().is_some_and(|error| {
            error.code == ErrorCode::SourceMissing
                && matches!(error.resource.as_deref(), Some(ResourceKey::Session(key)) if key == &row.key)
        })
}

pub struct SavedTabRestore<'a> {
    workspace: &'a WorkspaceKey,
    request: u64,
    service: &'a ServiceId,
    sessions: &'a [SessionRow],
}

impl<'a> SavedTabRestore<'a> {
    /// Retire only a missing source in the current workspace with no native draft work.
    pub fn should_retire(
        workspace: &WorkspaceKey,
        service: Option<&ServiceId>,
        row: &SessionRow,
        retention_pending: impl FnOnce() -> bool,
    ) -> bool {
        &row.key.workspace == workspace
            && service.is_some()
            && can_discard_missing_saved_tab(row)
            && !retention_pending()
    }

    /// Restore may request a reading only against the currently observed service for the layout.
    pub fn register(
        workspace: &'a WorkspaceKey,
        request: u64,
        observed: Option<(&'a ServiceId, &WorkspaceKey)>,
        sessions: &'a [SessionRow],
    ) -> Option<Self> {
        let (service, selected) = observed?;
        (selected == workspace && service.backend == workspace.backend && service.epoch != 0)
            .then_some(Self {
                workspace,
                request,
                service,
                sessions,
            })
    }

    pub fn selected<'b>(
        &self,
        key: &'b SessionKey,
        explicitly_closed: impl FnOnce() -> bool,
    ) -> Option<RestoreAction<'a, 'b>> {
        (&key.workspace == self.workspace
            && !self.sessions.iter().any(|row| &row.key == key)
            && !explicitly_closed())
        .then_some(RestoreAction {
            request: self.request,
            service: self.service,
            key,
        })
    }
}

pub struct RestoreAction<'a, 'b> {
    pub request: u64,
    pub service: &'a ServiceId,
    pub key: &'b SessionKey,
}

impl RestoreAction<'_, '_> {
    pub fn submit(self, mailbox: &SessionMailbox) -> Result<(), String> {
        mailbox.restore(self.request, self.service.clone(), self.key.clone())
    }
}

/// Restore one saved Sessions tab, or `None` when it belongs to another kind.
///
/// The workspace comes from the saved session identity itself: a layout may be
/// restored into a window that is still opening that workspace.
pub fn restore_saved_tab(saved: &SavedTab) -> Option<SessionKey> {
    if saved.kind != crate::window::identity::KIND_ID || saved.schema > super::SAVED_SCHEMA {
        return None;
    }
    let session = saved.payload.get("session")?;
    serde_json::from_value(session.clone()).ok()
}

pub fn readers(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    selected_only: bool,
) -> Vec<SessionKey> {
    let mut readers = Vec::new();
    if !record.cleared {
        collect(workspace, &record.layout.panes, selected_only, &mut readers);
        readers.retain(|key| !record.layout.closed_sessions.contains(&key.session));
    }
    readers
}

fn collect(
    workspace: &WorkspaceKey,
    tree: &PaneTree,
    selected_only: bool,
    out: &mut Vec<SessionKey>,
) {
    match tree {
        PaneTree::Split { first, second, .. } => {
            collect(workspace, first, selected_only, out);
            collect(workspace, second, selected_only, out);
        }
        PaneTree::Pane { tabs, selected, .. } => {
            for tab in tabs {
                if selected_only && selected.is_none_or(|id| id != tab.id) {
                    continue;
                }
                let TabContent::Workspace {
                    target: WorkspaceTabKey::Session { session_id },
                } = &tab.content
                else {
                    continue;
                };
                let key = SessionKey {
                    workspace: workspace.clone(),
                    session: session_id.clone(),
                };
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
    }
}

/// Match the window's initial Session choice when the restored Dock is empty.
pub fn first_in_empty_dock<'a>(
    workspace: &WorkspaceKey,
    record: &LayoutRecord,
    mut sessions: impl Iterator<Item = &'a SessionKey>,
) -> Option<&'a SessionKey> {
    let layout = &record.layout;
    if record.cleared || !matches!(&layout.panes, PaneTree::Pane { tabs, .. } if tabs.is_empty()) {
        return None;
    }
    sessions
        .find(|key| &key.workspace == workspace && !layout.closed_sessions.contains(&key.session))
}

/// Session tabs the reader explicitly closed in `workspace`, sorted and deduplicated.
pub fn closed_session_tab_ids(
    closed: &[(WorkspaceKey, TabItem)],
    workspace: &WorkspaceKey,
) -> Vec<SessionId> {
    let mut ids: Vec<_> = closed
        .iter()
        .filter(|(key, _)| key == workspace)
        .filter_map(|(_, item)| {
            crate::window::identity::key(item).map(|session| session.session.clone())
        })
        .collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids.dedup();
    ids
}

/// Replace the explicit-close memory for `workspace` from a saved layout.
pub fn restore_closed_session_tabs(
    closed: &mut Vec<(WorkspaceKey, TabItem)>,
    workspace: &WorkspaceKey,
    ids: &[SessionId],
) {
    closed.retain(|(key, _)| key != workspace);
    closed.extend(ids.iter().map(|session| {
        (
            workspace.clone(),
            crate::window::identity::item(&SessionKey {
                workspace: workspace.clone(),
                session: session.clone(),
            }),
        )
    }));
}

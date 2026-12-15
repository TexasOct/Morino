//! Session restoration and reading hints from the retained Dock.
use octarium_api::{ErrorCode, ServiceId, SessionKey, WorkspaceKey, identity::ResourceKey};
use octarium_domain::{RuntimeState, SessionId, workspace::WorkspaceTabKey};
use octarium_ui_core::store::{LayoutRecord, PaneTree, TabContent};
use octarium_ui_surface::plugin::ResourceKey as PanelResource;

use crate::{controller::mailbox::SessionMailbox, reading::row::SessionRow};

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
    closed: &[(WorkspaceKey, PanelResource)],
    workspace: &WorkspaceKey,
) -> Vec<SessionId> {
    let mut ids: Vec<_> = closed
        .iter()
        .filter(|(key, _)| key == workspace)
        .filter_map(|(_, item)| {
            crate::window::identity::session(item)
                .filter(|key| &key.workspace == workspace)
                .map(|key| key.session)
        })
        .collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    ids.dedup();
    ids
}

/// Replace the explicit-close memory for `workspace` from a saved layout.
pub fn restore_closed_session_tabs(
    closed: &mut Vec<(WorkspaceKey, PanelResource)>,
    workspace: &WorkspaceKey,
    ids: &[SessionId],
) {
    closed.retain(|(key, _)| key != workspace);
    closed.extend(ids.iter().map(|session| {
        (
            workspace.clone(),
            crate::window::identity::resource(&SessionKey {
                workspace: workspace.clone(),
                session: session.clone(),
            }),
        )
    }));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use octarium_api::{BackendError, BackendId};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn retiring_a_missing_tab_requires_observed_scope_and_no_native_draft_work() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("saved-tab").unwrap(),
            workspace: WorkspaceId::parse("current").unwrap(),
        };
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("missing"),
        };
        let mut row = SessionRow::from_snapshot(
            &crate::controller::test_snapshot(&key),
            Arc::new(Vec::new()),
            0,
        );
        row.incarnation = Some(1);
        row.generation = None;
        row.state = RuntimeState::Dormant;
        row.composer.durable_revision = Some(0);
        row.composer.all_drafts_empty = true;
        let mut error = BackendError::new(ErrorCode::SourceMissing, "missing");
        error.resource = Some(Box::new(ResourceKey::Session(key)));
        row.history_error = Some(error);

        assert!(SavedTabRestore::should_retire(
            &workspace,
            Some(&service),
            &row,
            || false
        ));
        assert!(!SavedTabRestore::should_retire(
            &workspace,
            Some(&service),
            &row,
            || true
        ));
        assert!(!SavedTabRestore::should_retire(
            &workspace,
            None,
            &row,
            || unreachable!()
        ));
        let foreign = WorkspaceKey {
            workspace: WorkspaceId::parse("foreign").unwrap(),
            ..workspace
        };
        assert!(!SavedTabRestore::should_retire(
            &foreign,
            Some(&service),
            &row,
            || unreachable!()
        ));
    }

    fn session(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("saved-tab").unwrap(),
                workspace: WorkspaceId::parse("current").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    #[test]
    fn a_saved_session_restores_as_a_session_tab() {
        let key = session("one");
        let saved = crate::window::identity::resource(&key);
        assert_eq!(crate::window::identity::session(&saved), Some(key));
    }

    #[test]
    fn only_session_payloads_belong_to_this_kind() {
        let saved = crate::window::identity::resource(&session("one"));
        let foreign = PanelResource::new("git", saved.key);
        assert!(crate::window::identity::session(&foreign).is_none());
        let malformed = PanelResource::new(crate::panel_kind::SESSION_KIND, "{}");
        assert!(crate::window::identity::session(&malformed).is_none());
    }
}

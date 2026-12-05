//! The saved Dock is a hint for which Session readers should be prepared.
use octarium_api::{SessionKey, WorkspaceKey};
use octarium_client_store::{LayoutRecord, PaneTree, TabContent};
use octarium_domain::workspace::WorkspaceTabKey;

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

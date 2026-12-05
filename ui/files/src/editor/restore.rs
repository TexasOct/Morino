//! Editor admission for a selected, persisted file tab.
use octarium_domain::workspace::{WorkspaceFileId, WorkspacePanelPayload};

use super::{Editor, FileNavigation};

pub fn saved_tab(file: &WorkspaceFileId) -> WorkspacePanelPayload {
    WorkspacePanelPayload::File(file.clone())
}

pub fn selected_navigation(
    editor: Editor,
    file: &WorkspaceFileId,
    placed_incarnations: impl IntoIterator<Item = u64>,
    navigation_pending: bool,
) -> Option<FileNavigation> {
    if navigation_pending {
        return None;
    }
    let view = editor.view();
    if placed_incarnations
        .into_iter()
        .any(|incarnation| view.contains_document(file, incarnation))
    {
        return None;
    }
    Some(FileNavigation::new(editor, view.scope?))
}

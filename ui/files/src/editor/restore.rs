//! Editor admission for a selected, persisted file tab.
use octarium_domain::workspace::{WorkspaceFileId, WorkspacePanelPayload};

use super::{EditorView, FilesScope};

pub fn saved_tab(file: &WorkspaceFileId) -> WorkspacePanelPayload {
    WorkspacePanelPayload::File(file.clone())
}

pub fn selected_scope(
    view: &EditorView,
    file: &WorkspaceFileId,
    placed_incarnations: impl IntoIterator<Item = u64>,
) -> Option<FilesScope> {
    let already_mounted = placed_incarnations.into_iter().any(|incarnation| {
        view.documents
            .iter()
            .any(|document| &document.file == file && document.incarnation == incarnation)
    });
    if already_mounted {
        None
    } else {
        view.scope.clone()
    }
}

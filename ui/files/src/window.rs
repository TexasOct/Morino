//! Window close behavior adapters for Files resources.

use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_surface::window::close::{CloseHandle, CloseKind, ClosePromptItem};
use octarium_ui_window::{pane::PaneItem, placement::ResourceIdentity};

use crate::{
    editor::{Editor, confirms_close, register_close},
    runtime::{FilesHandle, FilesWorkspaceOwner},
    view::{
        editor::FileTabLabel,
        files::{CloseSnapshot, FileTab, close_summary},
    },
};

pub fn confirms_file_close(editor: &Editor, identity: &ResourceIdentity) -> bool {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return false;
    };
    confirms_close(editor, file, *incarnation)
}

pub fn admit_file_close<O: FilesWorkspaceOwner>(
    files: &FilesHandle<O>,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let ResourceIdentity::File { file, incarnation } = identity else {
        return Err("File close identity mismatch".into());
    };
    let editor = files.editor(workspace).ok_or("File owner is unavailable")?;
    register_close(editor, file.to_owned(), *incarnation).map(Some)
}

pub fn file_close_requirement(
    item: &PaneItem,
    label: Option<FileTabLabel>,
    connected: bool,
) -> CloseKind {
    let Some(file) = item.as_file() else {
        return CloseKind::Direct;
    };
    FileTab {
        file,
        label,
        connected,
        copy: None,
    }
    .close_kind()
}

pub fn file_close_summary(
    pane: Option<&[PaneItem]>,
    active_file: Option<&WorkspaceFileId>,
    label: Option<FileTabLabel>,
    retained_editors: &[Editor],
) -> Option<ClosePromptItem> {
    let documents = match pane {
        Some(items) => {
            let dirty = label.is_some_and(|label| label.dirty);
            items
                .iter()
                .map(|item| dirty && item.as_file().is_some_and(|file| active_file == Some(file)))
                .collect()
        }
        None => retained_editors
            .iter()
            .flat_map(|editor| {
                let view = editor.view();
                view.documents
                    .iter()
                    .map(|document| document.dirty)
                    .collect::<Vec<_>>()
            })
            .collect(),
    };
    close_summary(&CloseSnapshot { documents })
}

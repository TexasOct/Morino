//! Tab lifecycle, persistence codecs, restore sequencing, and close policy for Files.

use std::collections::HashSet;

use nsh_core::prelude::{Signal, batch};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::{WorkspaceFileId, WorkspacePanelPayload};
use octarium_ui_window::{
    pane::PaneItem,
    placement::{Placements, ResourceIdentity},
    window::close::{CloseDecision, CloseKind, ClosePromptItem},
};

use super::{FilesWindowApi, FilesWindowState};
use crate::{
    editor::{Editor, EditorAction, restore},
    view::editor::file_tab_label,
};

impl FilesWindowState {
    /// Whether an active file creation form or drag activation blocks navigation.
    pub fn blocks_navigation(&self) -> bool {
        self.composing.get() || self.activating.get()
    }
}

/// Encode a retained file tab into its saved panel payload.
pub fn save_file_tab(item: &PaneItem) -> Option<WorkspacePanelPayload> {
    item.as_file().map(restore::saved_tab)
}

/// Decode a saved file payload and record it in the workspace's unopened-file set.
pub fn restore_file_tab(
    workspace: &WorkspaceKey,
    payload: WorkspacePanelPayload,
    unopened: &mut HashSet<(WorkspaceKey, WorkspaceFileId)>,
) -> Option<PaneItem> {
    let WorkspacePanelPayload::File(file) = payload else {
        return None;
    };
    unopened.insert((workspace.clone(), file.clone()));
    Some(PaneItem::file(file))
}

/// Admit a restored selected file tab into the window's active editor navigation.
pub fn restore_file_host(
    window: &FilesWindowState,
    api: &FilesWindowApi,
    item: &PaneItem,
    workspace: &WorkspaceKey,
    placements: &Placements,
) {
    let Some(file) = item.as_file() else {
        return;
    };
    let Some(editor) = api.file_editor(workspace) else {
        return;
    };
    let navigation_pending = window.navigation.borrow().is_some();
    let placed = placements.resources.iter().filter_map(|(resource, leaf)| {
        if &resource.workspace != workspace || *leaf != api.leaf_id() {
            return None;
        }
        match &resource.identity {
            ResourceIdentity::File {
                file: known,
                incarnation,
            } if known == file => Some(*incarnation),
            _ => None,
        }
    });
    if let Some(navigation) = restore::selected_navigation(editor, file, placed, navigation_pending)
    {
        window.restore_selected_file(api, navigation, file.clone());
    }
}

/// Logically close a restored file tab that has never been opened in a native editor.
pub fn close_unopened_file(
    window: &FilesWindowState,
    api: &FilesWindowApi,
    item: &PaneItem,
    placements: Signal<Placements>,
    closed_tabs: Signal<Vec<(WorkspaceKey, PaneItem)>>,
    collapse_empty_panes: impl FnOnce(),
) -> bool {
    let Some(file) = item.as_file() else {
        return false;
    };
    if api.navigation_blocked() || api.leaf_close_locked(api.leaf_id()) {
        return false;
    }
    let Some(workspace) = api.selected_workspace() else {
        return false;
    };
    if api.file_editor(&workspace).is_some_and(|editor| {
        editor
            .view()
            .documents
            .iter()
            .any(|document| &document.file == file)
    }) {
        return false;
    }
    let id = api.leaf_id();
    let logical_only = placements.with_untracked(|placements| {
        placements
            .unopened_files
            .contains(&(workspace.clone(), file.clone()))
            && placements
                .destinations
                .get(&(workspace.clone(), id))
                .is_some_and(|tabs| tabs.items.contains(item))
            && !placements
                .resources
                .keys()
                .chain(placements.canonical.values())
                .any(|resource| {
                    resource.workspace == workspace
                        && matches!(
                            &resource.identity,
                            ResourceIdentity::File { file: known, .. } if known == file
                        )
                })
    });
    if !logical_only {
        return false;
    }
    window.cancel_preparation(api);
    batch(|| {
        placements.update(|placements| {
            placements
                .unopened_files
                .remove(&(workspace.clone(), file.clone()));
            if let Some(tabs) = placements.destinations.get_mut(&(workspace.clone(), id)) {
                tabs.items.retain(|known| known != item);
                if tabs.selected.as_ref() == Some(item) {
                    tabs.selected = tabs.items.last().cloned();
                }
            }
        });
        closed_tabs.update(|closed| closed.push((workspace, item.clone())));
        collapse_empty_panes();
    });
    true
}

/// Translate a user editor close action into a generic close-job decision.
pub fn editor_close_decision(action: EditorAction) -> Option<CloseDecision> {
    match action {
        EditorAction::SaveAndClose => Some(CloseDecision::Save),
        EditorAction::DiscardAndClose => Some(CloseDecision::Discard),
        EditorAction::CancelClose => Some(CloseDecision::KeepOpen),
        _ => None,
    }
}

fn active_file_label(api: &FilesWindowApi) -> Option<crate::view::editor::FileTabLabel> {
    let workspace = api.selected_workspace()?;
    let editor = api.file_editor(&workspace)?;
    file_tab_label(&editor.view())
}

pub fn confirms_workspace_file_close(api: &FilesWindowApi, identity: &ResourceIdentity) -> bool {
    api.selected_workspace()
        .and_then(|workspace| api.file_editor(&workspace))
        .is_some_and(|editor| super::confirms_file_close(&editor, identity))
}

pub fn workspace_file_close_requirement(
    api: &FilesWindowApi,
    item: &PaneItem,
    connected: bool,
) -> CloseKind {
    super::file_close_requirement(item, active_file_label(api), connected)
}

pub fn workspace_file_close_summary(
    api: &FilesWindowApi,
    pane: Option<&[PaneItem]>,
    active_file: Option<&WorkspaceFileId>,
    retained_editors: &[Editor],
) -> Option<ClosePromptItem> {
    super::file_close_summary(pane, active_file, active_file_label(api), retained_editors)
}

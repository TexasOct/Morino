//! Tab lifecycle, persistence codecs, restore sequencing, and close policy for Files.

use nsh_core::prelude::{Signal, batch};
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_window::{
    placement::Placements,
    plugin::{ResourceId, TabItem},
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

/// Admit a restored selected file tab into the window's active editor navigation.
pub fn restore_file_host(
    window: &FilesWindowState,
    api: &FilesWindowApi,
    item: &TabItem,
    workspace: &WorkspaceKey,
    placements: &Placements,
) {
    let Some(file) = item
        .payload::<crate::plugin::kernel::FileTabData>()
        .map(|data| &data.file)
    else {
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
        crate::plugin::kernel::FileResource::from_id(&resource.resource)
            .filter(|known| &known.workspace == workspace && &known.file == file)
            .map(|known| known.incarnation)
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
    item: &TabItem,
    unopened: bool,
    placements: Signal<Placements>,
    closed_tabs: Signal<Vec<(WorkspaceKey, TabItem)>>,
    collapse_empty_panes: impl FnOnce(),
) -> bool {
    let Some(file) = item
        .payload::<crate::plugin::kernel::FileTabData>()
        .map(|data| &data.file)
    else {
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
        unopened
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
                        && crate::plugin::kernel::FileResource::from_id(&resource.resource)
                            .is_some_and(|known| &known.file == file)
                })
    });
    if !logical_only {
        return false;
    }
    window.cancel_preparation(api);
    batch(|| {
        placements.update(|placements| {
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

/// Close one restored tab that the editor never opened.
///
/// The plugin host supplies the window facts; nothing here names the client
/// window. Returns whether the close was handled locally.
pub fn close_unopened(
    window: &FilesWindowState,
    host: &dyn crate::plugin::kernel::FilesHost,
    item: &TabItem,
    unopened: bool,
) -> bool {
    let Some(file) = item
        .payload::<crate::plugin::kernel::FileTabData>()
        .map(|data| &data.file)
    else {
        return false;
    };
    if host.navigation_blocked() || host.leaf_close_locked(host.leaf()) {
        return false;
    }
    let Some(workspace) = host.selected_workspace() else {
        return false;
    };
    if host.active_editor(&workspace).is_some() {
        return false;
    }
    let Some(placements) = host.placements() else {
        return false;
    };
    let Some(closed_tabs) = host.closed_tabs() else {
        return false;
    };
    let id = host.leaf();
    let logical_only = placements.with_untracked(|placements| {
        unopened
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
                        && crate::plugin::kernel::FileResource::from_id(&resource.resource)
                            .is_some_and(|known| &known.file == file)
                })
    });
    if !logical_only {
        return false;
    }
    batch(|| {
        placements.update(|placements| {
            if let Some(tabs) = placements.destinations.get_mut(&(workspace.clone(), id)) {
                tabs.items.retain(|known| known != item);
                if tabs.selected.as_ref() == Some(item) {
                    tabs.selected = tabs.items.last().cloned();
                }
            }
        });
        closed_tabs.update(|closed| closed.push((workspace, item.clone())));
        host.collapse_empty_panes();
    });
    let _ = window;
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

pub fn confirms_workspace_file_close(api: &FilesWindowApi, resource: &ResourceId) -> bool {
    api.selected_workspace()
        .and_then(|workspace| api.file_editor(&workspace))
        .is_some_and(|editor| super::confirms_file_close(&editor, resource))
}

pub fn workspace_file_close_requirement(
    api: &FilesWindowApi,
    item: &TabItem,
    connected: bool,
) -> CloseKind {
    super::file_close_requirement(item, active_file_label(api), connected)
}

pub fn workspace_file_close_summary(
    api: &FilesWindowApi,
    pane: Option<&[TabItem]>,
    active_file: Option<&WorkspaceFileId>,
    retained_editors: &[Editor],
) -> Option<ClosePromptItem> {
    super::file_close_summary(pane, active_file, active_file_label(api), retained_editors)
}

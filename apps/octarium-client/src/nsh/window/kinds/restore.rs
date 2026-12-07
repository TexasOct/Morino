//! Restore sequencing per built-in kind: the primary state a selected tab
//! restores and the native host it admits after a cold start.
use octarium_api::WorkspaceKey;

use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

pub(super) fn session_selection(state: &ViewState, item: &PaneItem) -> bool {
    let Some(key) = item.as_session() else {
        return false;
    };
    let known = state
        .model
        .with_untracked(|model| model.sessions.iter().any(|row| &row.key == key));
    state.selected.set(known.then(|| key.clone()));
    state.primary_surface.set(true);
    true
}

pub(super) fn session_host(state: &ViewState, item: &PaneItem, _: &WorkspaceKey) {
    let Some(key) = item.as_session() else {
        return;
    };
    let known = state
        .model
        .with_untracked(|model| model.sessions.iter().any(|row| &row.key == key));
    if !known || state.selected_host().is_some() {
        return;
    }
    let active = state.topology.with_untracked(|tree| tree.active());
    state.admit_session(key.clone());
    state.topology.update(|tree| tree.focus(active));
}

pub(super) fn file_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let Some(file) = item.as_file() else {
        return;
    };
    let Some(editor) = state.file_editor(workspace) else {
        return;
    };
    let navigation_pending = state.files_window().navigation.borrow().is_some();
    let navigation = state.placements.with_untracked(|placements| {
        let placed = placements.resources.iter().filter_map(|(resource, leaf)| {
            if &resource.workspace != workspace || *leaf != state.leaf_id() {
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
        octarium_ui_files::editor::restore::selected_navigation(
            editor,
            file,
            placed,
            navigation_pending,
        )
    });
    if let Some(navigation) = navigation {
        state.restore_selected_file(navigation, file.clone());
    }
}

pub(super) fn terminal_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let Some(request) = item.as_terminal() else {
        return;
    };
    let placed = state.placements.with_untracked(|placements| {
        placements.resources.iter().any(|(resource, leaf)| {
            &resource.workspace == workspace
                && *leaf == state.leaf_id()
                && matches!(resource.identity, ResourceIdentity::Terminal { binding_request } if binding_request == request)
        })
    });
    if !placed {
        let active = state.topology.with_untracked(|tree| tree.active());
        state.restore_pane_item(PaneItem::terminal(request));
        state.topology.update(|tree| tree.focus(active));
    }
}

//! Restore sequencing per built-in kind: the primary state a selected tab
//! restores and the native host it admits after a cold start.
use octarium_api::WorkspaceKey;

use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

pub(super) fn file_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    state.placements.with_untracked(|placements| {
        octarium_ui_files::window::restore_file_host(
            state.files_window(),
            state,
            item,
            workspace,
            placements,
        );
    });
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

//! Restore sequencing per built-in kind: the primary state a selected tab
//! restores and the native host it admits after a cold start.
use octarium_api::WorkspaceKey;

use crate::nsh::window::{ViewState, pane::item::PaneItem};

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
    state.placements.with_untracked(|placements| {
        octarium_ui_terminal::window::restore_terminal_host(
            item,
            workspace,
            state.leaf_id(),
            placements,
            |item| {
                let active = state.topology.with_untracked(|tree| tree.active());
                state.restore_pane_item(item);
                state.topology.update(|tree| tree.focus(active));
            },
        );
    });
}

//! Pre-close behavior per built-in kind. A restored file that was never
//! opened owns no native body, so it closes logically instead of through the
//! resource queue; other kinds have no pre-close step.
use nsh_core::prelude::batch;

use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, placement::ResourceIdentity},
};

pub(super) fn unopened_file(state: &ViewState, item: &PaneItem) -> bool {
    let Some(file) = item.as_file() else {
        return false;
    };
    if state.navigation_blocked() || state.leaf_close_locked() {
        return false;
    }
    let Some(workspace) = state.model.with_untracked(|m| m.selected.clone()) else {
        return false;
    };
    if state.file_editor(&workspace).is_some_and(|editor| {
        editor
            .view()
            .documents
            .iter()
            .any(|document| &document.file == file)
    }) {
        return false;
    }
    let id = state.leaf_id();
    let logical_only = state.placements.with_untracked(|placements| {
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
                        && matches!(&resource.identity, ResourceIdentity::File { file: known, .. } if known == file)
                })
    });
    if !logical_only {
        return false;
    }
    state.cancel_file_preparation();
    batch(|| {
        state.placements.update(|placements| {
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
        state
            .closed_tabs
            .update(|closed| closed.push((workspace, item.clone())));
        state.collapse_empty_panes(None);
    });
    true
}

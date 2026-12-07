//! Drag behavior for each built-in kind: the exact resource a drop carries and
//! any asynchronous preparation (a file must become the active document first).
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_files::editor::DragAuthority;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    window::tab::{PollResult, Preparation},
};

use crate::nsh::window::{
    ViewState,
    drag::{Activation, Capture},
    model::Model,
    pane::{item::PaneItem, placement::ResourceIdentity, projection::Pane},
};

pub(super) fn file_prepare(
    state: &ViewState,
    capture: &Capture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
) -> Preparation {
    octarium_ui_files::window::prepare_file_drag(
        state.files_window(),
        capture,
        target,
        edge,
        index,
        "file",
        |activation: Activation| {
            *state.drag_activation.borrow_mut() = Some(activation);
        },
    )
}

pub(super) fn file_poll(_: &ViewState, pending: &dyn Any, capture: &Capture) -> PollResult {
    octarium_ui_files::window::poll_file_drag(pending, capture)
}

/// The editor that authorizes a file drop in `workspace`.
pub(crate) fn file_authority(
    state: &ViewState,
    workspace: &octarium_api::WorkspaceKey,
) -> Option<DragAuthority> {
    octarium_ui_files::window::file_drag_authority(state, workspace)
}

pub(crate) fn file_authority_is_current(state: &ViewState, capture: &Capture) -> bool {
    state.model.with(|model| {
        octarium_ui_files::window::file_drag_authority_is_current(
            state,
            capture,
            model.files.scope.as_ref(),
        )
    })
}

pub(super) fn activate_terminal(state: &ViewState, item: &PaneItem) {
    // The source removal can dispose the drag listener's owner when the batch flushes.
    Pane::new(state).select(item.clone());
}

pub(crate) fn publish_selection(
    origin: &ViewState,
    destination: &ViewState,
    item: &PaneItem,
    moved_selection: bool,
    source_fallback: Option<&PaneItem>,
    source_items: &[PaneItem],
) {
    let moved_session = item.as_session();
    let fallback = source_fallback.and_then(PaneItem::as_session);
    if let Some(selection) = octarium_ui_sessions::tab::source_selection_after_drag(
        origin.selected.get_untracked().as_ref(),
        moved_session,
        moved_selection,
        fallback,
        source_items.iter().filter_map(PaneItem::as_session),
    ) {
        origin.selected.set(selection);
    }
    if moved_selection {
        origin.primary_surface.set(fallback.is_some());
    }
    origin.selection_revision.update(|revision| *revision += 1);
    if let Some(key) = moved_session {
        destination.selected.set(Some(key.clone()));
    }
    destination.primary_surface.set(moved_session.is_some());
    destination
        .selection_revision
        .update(|revision| *revision += 1);
}

/// The exact resource a file drop carries: only a document this window still
/// observes can be captured.
pub(super) fn file_identity(
    state: &ViewState,
    model: &Model,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceIdentity> {
    octarium_ui_files::window::file_drag_identity(
        state,
        item,
        workspace,
        model.files.scope.as_ref(),
    )
}

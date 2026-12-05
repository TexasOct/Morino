//! Drag behavior for each built-in kind: the exact resource a drop carries and
//! any asynchronous preparation (a file must become the active document first).
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_files::editor::{ActivationTicket, DragAuthority};
use octarium_ui_surface::dock::tiling::{Edge, LeafId};

use crate::nsh::window::{
    ViewState,
    drag::{Activation, Capture},
    model::Model,
    pane::{
        item::PaneItem,
        placement::{ResourceIdentity, ResourcePlacementId},
        projection::Pane,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Preparation {
    Ready,
    Waiting,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PollResult {
    Waiting,
    Ready,
    Cancelled,
    Failed(String),
}

pub(super) fn file_prepare(
    state: &ViewState,
    capture: &Capture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
) -> Preparation {
    let Some(file) = capture.item.as_ref().and_then(PaneItem::as_file) else {
        return Preparation::Ready;
    };
    let Some(ResourceIdentity::File { incarnation, .. }) =
        capture.resource().map(|resource| &resource.identity)
    else {
        return Preparation::Refused;
    };
    let Some(authority) = capture.file_authority() else {
        return Preparation::Refused;
    };
    let ticket = match authority.prepare(file, *incarnation) {
        Ok(Some(ticket)) => ticket,
        Ok(None) => return Preparation::Ready,
        Err(_) => return Preparation::Refused,
    };
    state.file_activating.set(true);
    *state.drag_activation.borrow_mut() = Some(Activation {
        capture: capture.clone(),
        target,
        edge,
        index,
        kind: "file",
        pending: Box::new(ticket),
    });
    Preparation::Waiting
}

pub(super) fn file_poll(_: &ViewState, pending: &dyn Any, capture: &Capture) -> PollResult {
    let Some(ticket) = pending.downcast_ref::<ActivationTicket>() else {
        return PollResult::Failed("File activation state mismatch".into());
    };
    let Some(result) = ticket.result() else {
        return PollResult::Waiting;
    };
    if let Err(error) = result {
        return PollResult::Failed(error);
    }
    let Some(file) = capture.item.as_ref().and_then(PaneItem::as_file) else {
        return PollResult::Cancelled;
    };
    if capture
        .file_authority()
        .is_some_and(|authority| authority.is_active(file))
    {
        PollResult::Ready
    } else {
        // A newer activation superseded this drop; do not commit it.
        PollResult::Cancelled
    }
}

/// The editor that authorizes a file drop in `workspace`.
pub(crate) fn file_authority(
    state: &ViewState,
    workspace: &octarium_api::WorkspaceKey,
) -> Option<DragAuthority> {
    DragAuthority::capture(state.file_editor(workspace)?)
}

pub(crate) fn file_authority_is_current(state: &ViewState, capture: &Capture) -> bool {
    capture.file_authority().is_none_or(|authority| {
        let editor = state.file_editor(capture.workspace());
        state
            .model
            .with(|model| authority.remains_current(editor.as_ref(), model.files.scope.as_ref()))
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

/// The canonical resource for `item` in the window's current registry.
pub(crate) fn capture(state: &ViewState, item: &PaneItem) -> Option<ResourcePlacementId> {
    state.model.with(|m| {
        let workspace = m.selected.clone()?;
        let identity = match super::behavior(item.kind()).and_then(|entry| entry.drag_identity) {
            Some(capture) => capture(state, m, item, &workspace),
            None => super::pane::identity(state, m, item),
        }?;
        Some(ResourcePlacementId {
            workspace,
            identity,
        })
    })
}

pub(super) fn session_identity(
    state: &ViewState,
    model: &Model,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceIdentity> {
    let key = item.as_session()?;
    if &key.workspace != workspace {
        return None;
    }
    super::pane::identity(state, model, item)
}

pub(super) fn file_identity(
    state: &ViewState,
    model: &Model,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceIdentity> {
    let file = item.as_file()?;
    let view = state.file_editor(workspace)?.view();
    let incarnation = DragAuthority::observed_document(
        &view,
        workspace,
        model.request,
        model.files.scope.as_ref(),
        file,
    )?;
    Some(ResourceIdentity::File {
        file: file.clone(),
        incarnation,
    })
}

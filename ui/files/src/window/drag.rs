//! Drag identity, authority capture, and asynchronous editor activation for Files tabs.

use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    drag::{DragActivation, DragCapture},
    plugin::{ResourceId, TabItem},
    window::tab::{PollResult, Preparation},
};

use super::FilesWindowApi;
use crate::{
    browser::{FilesScope, FilesView},
    editor::{ActivationTicket, DragAuthority},
    plugin::kernel::{FileResource, FileTabData},
    runtime::{FilesHandle, FilesWorkspaceOwner},
};

/// Capture the live document that authorises a file drag in `workspace`.
///
/// The handle owns the editor registry and the view owns the observed scope, so
/// the caller supplies only the Files values it already holds.
pub fn file_drag_authority<O: FilesWorkspaceOwner>(
    handle: Option<&FilesHandle<O>>,
    workspace: &WorkspaceKey,
) -> Option<DragAuthority> {
    DragAuthority::capture(handle?.editor(workspace)?)
}

impl FilesView {
    /// Whether a captured authority still matches the live editor and scope.
    ///
    /// The view holds the scope the authority was captured against, so the
    /// comparison closes here instead of the caller pairing the two facts.
    pub fn drag_authority_is_current<O: FilesWorkspaceOwner>(
        &self,
        handle: Option<&FilesHandle<O>>,
        capture: &DragCapture,
    ) -> bool {
        let editor = handle.and_then(|handle| handle.editor(capture.workspace()));
        capture
            .authority_as::<DragAuthority>()
            .is_none_or(|authority| authority.remains_current(editor.as_ref(), self.scope.as_ref()))
    }
}

/// Resolve the live observed document identity for a file tab being dragged.
pub fn file_drag_identity(
    api: &FilesWindowApi,
    item: &TabItem,
    workspace: &WorkspaceKey,
    observed_scope: Option<&FilesScope>,
) -> Option<ResourceId> {
    let file = item.payload::<FileTabData>().map(|data| &data.file)?;
    let view = api.file_editor(workspace)?.view();
    let incarnation = DragAuthority::observed_document(
        &view,
        workspace,
        api.current_request(),
        observed_scope,
        file,
    )?;
    Some(FileResource::new(workspace.clone(), file.clone(), incarnation).id())
}

/// Prepare a file drag drop by activating the dropped file in its editor when needed.
pub fn prepare_file_drag(
    activating: nsh_core::prelude::Signal<bool>,
    capture: &DragCapture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
    kind: &octarium_ui_plugin_wire::KindId,
    record: impl FnOnce(DragActivation),
) -> Preparation {
    let Some(file) = capture
        .item
        .as_ref()
        .and_then(|item| item.payload::<FileTabData>())
        .map(|data| &data.file)
    else {
        return Preparation::Ready;
    };
    let Some(incarnation) = capture
        .resource()
        .and_then(|resource| FileResource::from_id(&resource.resource))
        .map(|resource| resource.incarnation)
    else {
        return Preparation::Refused;
    };
    let Some(authority) = capture.authority_as::<DragAuthority>() else {
        return Preparation::Refused;
    };
    let ticket = match authority.prepare(file, incarnation) {
        Ok(Some(ticket)) => ticket,
        Ok(None) => return Preparation::Ready,
        Err(_) => return Preparation::Refused,
    };
    activating.set(true);
    record(DragActivation {
        capture: capture.clone(),
        target,
        edge,
        index,
        kind: kind.clone(),
        pending: Box::new(ticket),
    });
    // The pending ticket travels through the recorded activation, not this value.
    Preparation::Waiting(Box::new(()))
}

/// Poll a pending file activation ticket before committing the tab drop.
pub fn poll_file_drag(pending: &dyn Any, capture: &DragCapture) -> PollResult {
    let Some(ticket) = pending.downcast_ref::<ActivationTicket>() else {
        return PollResult::Failed("File activation state mismatch".into());
    };
    let Some(result) = ticket.result() else {
        return PollResult::Waiting;
    };
    if let Err(error) = result {
        return PollResult::Failed(error);
    }
    let Some(file) = capture
        .item
        .as_ref()
        .and_then(|item| item.payload::<FileTabData>())
        .map(|data| &data.file)
    else {
        return PollResult::Cancelled;
    };
    if capture
        .authority_as::<DragAuthority>()
        .is_some_and(|authority| authority.is_active(file))
    {
        PollResult::Ready
    } else {
        // A newer activation superseded this drop; do not commit it.
        PollResult::Cancelled
    }
}

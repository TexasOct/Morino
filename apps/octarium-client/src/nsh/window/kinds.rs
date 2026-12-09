//! The client's one registry of built-in Dock tab kinds.
//!
//! The app's kind adapters build the registry and the window holds it directly.
//! Callers reach every kind through this facade; it names no feature and no
//! concrete kind.

use std::any::Any;

use nsh_core::prelude::Memo;
use octarium_ui_theme::style::StatusLight;

use octarium_api::WorkspaceKey;
use octarium_ui_plugin_wire::KindId;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        tab::{PollResult, Preparation, SettlePhase, Tab, TabKind},
    },
};

use super::{
    ViewState,
    drag::{Activation, Capture},
    tabs::{self, unsupported_close},
};

/// Answers from the kind registered for `kind`, when there is one.
fn with_kind<R>(
    state: &ViewState,
    kind: &KindId,
    answer: impl FnOnce(&dyn TabKind) -> R,
) -> Option<R> {
    state.tab_registry.get(kind).map(answer)
}

pub(crate) fn tab<'a>(
    state: &ViewState,
    item: &'a PaneItem,
    status: Option<Memo<StatusLight>>,
    copy: Option<crate::nsh::window::tabs::TabCopy>,
) -> Option<Box<dyn Tab + 'a>> {
    with_kind(state, &item.kind(), |kind| {
        kind.tab(state, &state.ops, item, status, copy)
    })?
}

pub(crate) fn requires_backend(state: &ViewState, kind: &KindId) -> bool {
    with_kind(state, kind, |kind| kind.requires_backend()).unwrap_or(true)
}

pub(crate) fn native_body(state: &ViewState, kind: &KindId) -> Option<&'static str> {
    with_kind(state, kind, |kind| kind.native_body())?
}

pub(crate) fn merge_key(state: &ViewState, kind: &KindId, identity: &dyn Any) -> Option<String> {
    with_kind(state, kind, |kind| kind.merge_key(identity))?
}

/// Whether two placements share one close owner. The kind registered for the
/// identity answers; an unregistered kind keeps the exact record identity.
pub(crate) fn same_close_owner(
    state: &ViewState,
    a: &ResourcePlacementId,
    b: &ResourcePlacementId,
) -> bool {
    with_kind(state, &a.identity.kind(), |kind| {
        kind.same_close_owner(a, b)
    })
    .unwrap_or_else(|| a.same_identity(b))
}

/// Whether `kind` supplies its own selection hook. Kinds that do not keep the
/// window's generic navigation.
pub(crate) fn owns_selection(state: &ViewState, kind: &KindId) -> bool {
    with_kind(state, kind, |kind| kind.owns_selection()).unwrap_or(false)
}

pub(crate) fn select(state: &ViewState, item: &PaneItem) {
    let _ = with_kind(state, &item.kind(), |kind| {
        kind.select(state, &state.ops, item)
    });
}

pub(crate) fn primary(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
    state
        .tab_registry
        .iter()
        .find_map(|kind| kind.primary(state, workspace))
}

/// Whether `kind` owns the primary surface, including while its primary tab is
/// absent.
pub(crate) fn is_primary(state: &ViewState, kind: &KindId) -> bool {
    with_kind(state, kind, |kind| kind.owns_primary()).unwrap_or(false)
}

pub(crate) fn restore_selection(state: &ViewState, item: &PaneItem) -> bool {
    with_kind(state, &item.kind(), |kind| {
        kind.restore_selection(state, item)
    })
    .unwrap_or(false)
}

pub(crate) fn restore_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let _ = with_kind(state, &item.kind(), |kind| {
        kind.restore_host(state, &state.ops, item, workspace)
    });
}

pub(crate) fn pre_close(state: &ViewState, item: &PaneItem) -> bool {
    with_kind(state, &item.kind(), |kind| {
        kind.pre_close(state, &state.ops, item)
    })
    .unwrap_or(false)
}

pub(crate) fn after_drop(state: &ViewState, item: &PaneItem) {
    let _ = with_kind(state, &item.kind(), |kind| {
        kind.after_drop(state, &state.ops, item)
    });
}

/// Runs the kind's cleanup after a tab with no backend job left its placement.
pub(crate) fn settle_local_close(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let _ = with_kind(state, &item.kind(), |kind| {
        kind.local_close(state, item, workspace)
    });
}

pub(crate) fn any_blocks_navigation(state: &ViewState) -> bool {
    state
        .tab_registry
        .iter()
        .any(|kind| kind.blocks_navigation(state, &state.ops))
}

/// The exact resource `item` moves, from its kind or from the window's own
/// placement identity.
/// Ask the registered kind which authority its tab carries, if any.
pub(crate) fn drag_authority(
    state: &ViewState,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<std::sync::Arc<dyn std::any::Any>> {
    with_kind(state, &item.kind(), |kind| {
        kind.drag()?.authority(state, &state.ops, item, workspace)
    })?
}

/// Ask the registered kind whether a captured authority is still current.
pub(crate) fn drag_authority_is_current(state: &ViewState, capture: &Capture) -> bool {
    let Some(item) = capture.item.as_ref() else {
        return true;
    };
    with_kind(state, &item.kind(), |kind| {
        kind.drag()
            .is_none_or(|drag| drag.authority_is_current(state, &state.ops, capture))
    })
    .unwrap_or(true)
}

pub(crate) fn drag_capture(state: &ViewState, item: &PaneItem) -> Option<ResourcePlacementId> {
    let workspace = state.model.with(|model| model.selected.clone())?;
    let captured = if with_kind(state, &item.kind(), |kind| kind.drag().is_some()).unwrap_or(false)
    {
        // A kind that supplies drag behavior owns the answer, including "this
        // tab cannot be captured".
        with_kind(state, &item.kind(), |kind| {
            kind.drag()
                .and_then(|drag| drag.identity(state, &state.ops, item, &workspace))
        })
    } else {
        Some(state.model.with(|_| tabs::pane::identity(state, item)))
    };
    Some(ResourcePlacementId {
        workspace,
        identity: captured??,
    })
}

pub(crate) fn prepare(
    state: &ViewState,
    capture: &Capture,
    target: LeafId,
    edge: Option<Edge>,
    index: Option<usize>,
) -> Preparation {
    let Some(item) = capture.item.as_ref() else {
        return Preparation::Ready;
    };
    with_kind(state, &item.kind(), |kind| match kind.drag() {
        Some(drag) => drag.prepare(state, &state.ops, capture, target, edge, index),
        None => Preparation::Ready,
    })
    .unwrap_or(Preparation::Ready)
}

pub(crate) fn poll(state: &ViewState, activation: &Activation) -> PollResult {
    with_kind(state, &activation.kind, |kind| match kind.drag() {
        Some(drag) => drag.poll(
            state,
            &state.ops,
            activation.pending.as_ref(),
            &activation.capture,
        ),
        None => PollResult::Ready,
    })
    .unwrap_or(PollResult::Ready)
}

/// What closing `item` asks before the user is involved.
pub(crate) fn close_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    with_kind(state, &item.kind(), |kind| {
        kind.close()
            .map(|close| close.requirement(state, &state.ops, item))
    })
    .flatten()
    .unwrap_or(CloseKind::Direct)
}

/// One row per kind that has something to report, in registration order.
pub(crate) fn close_rows(state: &ViewState, pane: Option<&[PaneItem]>) -> Vec<ClosePromptItem> {
    state
        .tab_registry
        .iter()
        .filter_map(|kind| {
            kind.close()
                .and_then(|close| close.summary(state, &state.ops, pane))
        })
        .collect()
}

pub(super) fn window_close_rows(state: &ViewState) -> Vec<ClosePromptItem> {
    let mut rows = close_rows(state, None);
    rows.extend(
        octarium_ui_sessions::window::first_prompt::workspace::close_summary(
            state.first_send_pending(),
            || {
                state
                    .sessions_window
                    .workspace_creation
                    .with_untracked(Option::is_some)
            },
        ),
    );
    rows
}

/// Files are asked about before processes are stopped.
pub(crate) fn close_order(state: &ViewState, identity: &ResourceIdentity) -> CloseOrder {
    with_kind(state, &identity.kind(), |kind| {
        kind.close().map(|close| close.order())
    })
    .flatten()
    .unwrap_or(CloseOrder::Process)
}

pub(crate) fn admits_close(state: &ViewState, identity: &ResourceIdentity) -> bool {
    with_kind(state, &identity.kind(), |kind| kind.close().is_some()).unwrap_or(false)
}

/// The exact backend resource behind one item, from its registered kind.
pub(crate) fn resource(state: &ViewState, item: &PaneItem) -> Option<ResourceIdentity> {
    with_kind(state, &item.kind(), |kind| {
        kind.resource(state, &state.ops, item)
    })
    .flatten()
}

/// Whether the kind's tabs move as backend resources.
pub(crate) fn carries_resource(state: &ViewState, kind: &KindId) -> bool {
    with_kind(state, kind, |known| known.carries_resource()).unwrap_or(false)
}

/// Whether `item` is the tab for its kind's exact resource identity.
pub(crate) fn owns_resource(
    state: &ViewState,
    item: &PaneItem,
    identity: &ResourceIdentity,
) -> bool {
    with_kind(state, &item.kind(), |kind| {
        kind.owns_resource(item, identity)
    })
    .unwrap_or(false)
}

/// Every registered kind's add-menu contributions, in kind order.
pub(crate) fn add_menu(state: &ViewState) -> Vec<octarium_ui_window::dock::menu::DockMenuEntry> {
    let ops = &state.ops;
    state
        .tab_registry
        .iter()
        .flat_map(|kind| kind.add_menu(state, ops))
        .collect()
}

/// Act on one contribution, back through the kind that made it.
pub(crate) fn menu_action(state: &ViewState, kind: &KindId, id: &str) {
    let _ = with_kind(state, kind, |kind| kind.menu_action(state, &state.ops, id));
}

/// Whether `kind` closes only through a captured resource identity.
pub(crate) fn closes_with_captured_identity(state: &ViewState, kind: &KindId) -> bool {
    with_kind(state, kind, |known| known.closes_with_captured_identity()).unwrap_or(false)
}

/// What closing one tab of `kind` leaves in the activity ledger.
pub(crate) fn closed_activity(
    state: &ViewState,
    kind: &KindId,
) -> octarium_ui_window::window::tab::activity::ClosedActivity {
    with_kind(state, kind, |known| known.closed_activity())
        .unwrap_or(octarium_ui_window::window::tab::activity::ClosedActivity::Read)
}

/// Every registered kind's observed rows after a model refresh.
pub(crate) fn observed(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Vec<octarium_ui_window::window::reconcile::Observed> {
    state
        .tab_registry
        .iter()
        .flat_map(|kind| kind.observed(state, &state.ops, workspace))
        .collect()
}

/// The kind's own saved payload for an item, dispatched by registration.
pub(crate) fn save(
    state: &ViewState,
    workspace: &WorkspaceKey,
    item: &PaneItem,
    labels: &mut octarium_domain::workspace::SessionTabLabels,
) -> Option<octarium_ui_window::window::tab::SavedPayload> {
    with_kind(state, &item.kind(), |kind| {
        kind.save(state, &state.ops, workspace, item, labels)
    })
    .flatten()
}

/// The first registered kind that owns this saved payload restores it.
pub(crate) fn restore(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: octarium_domain::workspace::WorkspacePanelPayload,
    unopened: &mut octarium_ui_window::window::tab::UnopenedFiles,
) -> Result<PaneItem, String> {
    let kind = state
        .tab_registry
        .iter()
        .find(|kind| kind.accepts(&payload))
        .ok_or_else(|| octarium_ui_window::window::tab::UNSUPPORTED_TAB.to_owned())?;
    kind.restore(state, &state.ops, workspace, payload, unopened)
}

pub(crate) fn checkpoints(state: &ViewState, identity: &ResourceIdentity) -> bool {
    with_kind(state, &identity.kind(), |kind| {
        kind.close().is_some_and(|close| close.checkpoint())
    })
    .unwrap_or(false)
}

pub(crate) fn confirms(state: &ViewState, identity: &ResourceIdentity) -> bool {
    with_kind(state, &identity.kind(), |kind| {
        kind.close()
            .is_some_and(|close| close.confirms(state, &state.ops, identity))
    })
    .unwrap_or(false)
}

pub(crate) fn settle_close(state: &ViewState, resource: &ResourcePlacementId, phase: SettlePhase) {
    let _ = with_kind(state, &resource.identity.kind(), |kind| {
        if let Some(close) = kind.close() {
            close.settle(state, &state.ops, resource, phase);
        }
    });
}

pub(crate) fn admit(
    state: &ViewState,
    id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let admitted = with_kind(state, &identity.kind(), |kind| {
        kind.close()
            .map(|close| close.admit(state, &state.ops, id, workspace, identity))
    });
    match admitted {
        Some(Some(admitted)) => admitted,
        _ => Err(unsupported_close()),
    }
}

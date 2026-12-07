//! The client's one registry of built-in Dock tab kinds.
//!
//! The app's kind adapters build the registry and the window installs it once
//! at startup. Callers reach every kind through this facade; it names no
//! feature and no concrete kind.

use std::{any::Any, cell::RefCell, rc::Rc};

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::{
        close::{CloseHandle, CloseKind, CloseOrder, ClosePromptItem},
        kinds::TabRegistry,
        tab::{PollResult, Preparation, Tab, TabKind},
    },
};

use super::{
    ViewState,
    drag::{Activation, Capture},
    tabs::{self, unsupported_close},
};

thread_local! {
    static REGISTRY: RefCell<Option<Rc<TabRegistry>>> = const { RefCell::new(None) };
}

/// Install the built-in kinds once. Later calls are ignored.
pub(crate) fn install(build: impl FnOnce() -> TabRegistry) {
    REGISTRY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(Rc::new(build()));
        }
    });
}

/// The installed kinds. A caller that runs before the window installs its own
/// registry still gets the built-in kinds, as the window would.
fn registry() -> Rc<TabRegistry> {
    REGISTRY.with(|slot| {
        let mut slot = slot.borrow_mut();
        let registry = slot.get_or_insert_with(|| Rc::new(tabs::registry()));
        Rc::clone(registry)
    })
}

/// Answers from the kind registered for `kind`, when there is one.
fn with_kind<R>(kind: &str, answer: impl FnOnce(&dyn TabKind) -> R) -> Option<R> {
    registry().get(kind).map(answer)
}

pub(crate) fn tab<'a>(
    kind: &str,
    identity: &'a dyn Any,
    host: Option<Box<dyn Any>>,
) -> Option<Box<dyn Tab + 'a>> {
    with_kind(kind, |kind| kind.tab(identity, host))?
}

pub(crate) fn requires_backend(kind: &str) -> bool {
    with_kind(kind, |kind| kind.requires_backend()).unwrap_or(true)
}

pub(crate) fn native_body(kind: &str) -> Option<&'static str> {
    with_kind(kind, |kind| kind.native_body())?
}

pub(crate) fn merge_key(kind: &str, identity: &dyn Any) -> Option<String> {
    with_kind(kind, |kind| kind.merge_key(identity))?
}

/// Whether `kind` supplies its own selection hook. Kinds that do not keep the
/// window's generic navigation.
pub(crate) fn owns_selection(kind: &str) -> bool {
    with_kind(kind, |kind| kind.owns_selection()).unwrap_or(false)
}

pub(crate) fn select(state: &ViewState, item: &PaneItem) {
    let _ = with_kind(item.kind(), |kind| kind.select(state, item));
}

pub(crate) fn primary(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
    registry()
        .iter()
        .find_map(|kind| kind.primary(state, workspace))
}

/// Whether `kind` owns the primary surface, including while its primary tab is
/// absent.
pub(crate) fn is_primary(kind: &str) -> bool {
    with_kind(kind, |kind| kind.owns_primary()).unwrap_or(false)
}

pub(crate) fn restore_selection(state: &ViewState, item: &PaneItem) -> bool {
    with_kind(item.kind(), |kind| kind.restore_selection(state, item)).unwrap_or(false)
}

pub(crate) fn restore_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let _ = with_kind(item.kind(), |kind| {
        kind.restore_host(state, item, workspace)
    });
}

pub(crate) fn pre_close(state: &ViewState, item: &PaneItem) -> bool {
    with_kind(item.kind(), |kind| kind.pre_close(state, item)).unwrap_or(false)
}

pub(crate) fn after_drop(state: &ViewState, item: &PaneItem) {
    let _ = with_kind(item.kind(), |kind| kind.after_drop(state, item));
}

/// Runs the kind's cleanup after a tab with no backend job left its placement.
pub(crate) fn settle_local_close(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    let _ = with_kind(item.kind(), |kind| kind.local_close(state, item, workspace));
}

pub(crate) fn any_blocks_navigation(state: &ViewState) -> bool {
    registry()
        .iter()
        .any(|kind| kind.blocks_navigation(state))
}

/// The exact resource `item` moves, from its kind or from the window's own
/// placement identity.
pub(crate) fn drag_capture(state: &ViewState, item: &PaneItem) -> Option<ResourcePlacementId> {
    let workspace = state.model.with(|model| model.selected.clone())?;
    let captured = if with_kind(item.kind(), |kind| kind.drag().is_some()).unwrap_or(false) {
        // A kind that supplies drag behavior owns the answer, including "this
        // tab cannot be captured".
        with_kind(item.kind(), |kind| {
            kind.drag()
                .and_then(|drag| drag.identity(state, item, &workspace))
        })
    } else {
        Some(
            state
                .model
                .with(|model| tabs::pane::identity(state, model, item)),
        )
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
    with_kind(item.kind(), |kind| match kind.drag() {
        Some(drag) => drag.prepare(state, capture, target, edge, index),
        None => Preparation::Ready,
    })
    .unwrap_or(Preparation::Ready)
}

pub(crate) fn poll(state: &ViewState, activation: &Activation) -> PollResult {
    with_kind(activation.kind, |kind| match kind.drag() {
        Some(drag) => drag.poll(state, activation.pending.as_ref(), &activation.capture),
        None => PollResult::Ready,
    })
    .unwrap_or(PollResult::Ready)
}

/// What closing `item` asks before the user is involved.
pub(crate) fn close_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    with_kind(item.kind(), |kind| {
        kind.close().map(|close| close.requirement(state, item))
    })
    .flatten()
    .unwrap_or(CloseKind::Direct)
}

/// One row per kind that has something to report, in registration order.
pub(crate) fn close_rows(state: &ViewState, pane: Option<&[PaneItem]>) -> Vec<ClosePromptItem> {
    registry()
        .iter()
        .filter_map(|kind| kind.close().and_then(|close| close.summary(state, pane)))
        .collect()
}

pub(super) fn window_close_rows(state: &ViewState) -> Vec<ClosePromptItem> {
    let mut rows = close_rows(state, None);
    rows.extend(
        octarium_ui_sessions::first_prompt::workspace::close_summary(
            state.first_send_pending(),
            || {
                state
                    .sessions_window()
                    .workspace_creation
                    .with_untracked(Option::is_some)
            },
        ),
    );
    rows
}

/// Files are asked about before processes are stopped.
pub(crate) fn close_order(identity: &ResourceIdentity) -> CloseOrder {
    with_kind(identity.kind(), |kind| {
        kind.close().map(|close| close.order())
    })
    .flatten()
    .unwrap_or(CloseOrder::Process)
}

pub(crate) fn admits_close(identity: &ResourceIdentity) -> bool {
    with_kind(identity.kind(), |kind| kind.close().is_some()).unwrap_or(false)
}

pub(crate) fn checkpoints(identity: &ResourceIdentity) -> bool {
    with_kind(identity.kind(), |kind| {
        kind.close().is_some_and(|close| close.checkpoint())
    })
    .unwrap_or(false)
}

pub(crate) fn confirms(state: &ViewState, identity: &ResourceIdentity) -> bool {
    with_kind(identity.kind(), |kind| {
        kind.close()
            .is_some_and(|close| close.confirms(state, identity))
    })
    .unwrap_or(false)
}

pub(crate) fn settle_close_selection(state: &ViewState, resource: &ResourcePlacementId) {
    let _ = with_kind(resource.identity.kind(), |kind| {
        if let Some(close) = kind.close() {
            close.settle_selection(state, resource);
        }
    });
}

pub(crate) fn settle_close_host(state: &ViewState, resource: &ResourcePlacementId) {
    let _ = with_kind(resource.identity.kind(), |kind| {
        if let Some(close) = kind.close() {
            close.settle_host(state, resource);
        }
    });
}

pub(crate) fn admit(
    state: &ViewState,
    id: u64,
    workspace: &WorkspaceKey,
    identity: &ResourceIdentity,
) -> Result<Option<CloseHandle>, String> {
    let admitted = with_kind(identity.kind(), |kind| {
        kind.close()
            .map(|close| close.admit(state, id, workspace, identity))
    });
    match admitted {
        Some(Some(admitted)) => admitted,
        _ => Err(unsupported_close()),
    }
}

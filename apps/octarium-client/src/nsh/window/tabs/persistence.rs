//! Saved tab payloads, dispatched through the registered tab kinds.
//!
//! `encode` and `decode` ask the kind registry. The closed-tab codec below
//! belongs here too: it reads and writes the window's own closed-tab memory,
//! while Sessions owns the rule for which saved ids are still meaningful.
use octarium_api::WorkspaceKey;
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};

use crate::nsh::window::{ViewState, pane::item::PaneItem};

/// Files a restored layout must leave unopened rather than preload.
pub(crate) type UnopenedFiles = octarium_ui_window::window::tab::UnopenedFiles;

/// The kind's own saved payload, dispatched through the registration.
pub(crate) fn encode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    item: &PaneItem,
    labels: &mut SessionTabLabels,
) -> Option<octarium_ui_window::window::tab::SavedPayload> {
    super::super::kinds::save(state, workspace, item, labels)
}

/// The first registered kind that owns this payload restores it.
pub(crate) fn decode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: WorkspacePanelPayload,
    unopened: &mut UnopenedFiles,
) -> Result<PaneItem, String> {
    super::super::kinds::restore(state, workspace, payload, unopened)
}

/// Retain the latest label map across row-less publications, even before the
/// debounced checkpoint reaches disk.
pub(crate) fn remember_labels(
    state: &ViewState,
    workspace: &WorkspaceKey,
    labels: &SessionTabLabels,
) {
    state
        .sessions_window()
        .remember_tab_labels(workspace, labels);
}

/// Session tabs the reader explicitly closed, sorted and deduplicated.
pub(crate) fn closed_session_tab_ids(
    state: &ViewState,
    workspace: &WorkspaceKey,
) -> Vec<SessionId> {
    state.closed_tabs.with_untracked(|closed| {
        octarium_ui_sessions::window::tab::saved::closed_session_tab_ids(closed, workspace)
    })
}

/// Restore the explicit-close memory of a saved layout.
pub(crate) fn restore_closed_tabs(state: &ViewState, workspace: &WorkspaceKey, ids: &[SessionId]) {
    state.closed_tabs.update(|closed| {
        octarium_ui_sessions::window::tab::saved::restore_closed_session_tabs(
            closed, workspace, ids,
        );
    });
}

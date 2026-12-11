//! Saved tab payloads, dispatched through the installed window plugins.
//!
//! `encode` and `decode` ask the kernel host. The closed-tab codec below
//! belongs here too: it reads and writes the window's own closed-tab memory,
//! while Sessions owns the rule for which saved ids are still meaningful.
use crate::nsh::window::feature_states;
use octarium_api::WorkspaceKey;
use octarium_domain::SessionId;
use octarium_domain::workspace::{SessionTabLabels, WorkspacePanelPayload};

use crate::nsh::window::ViewState;
use octarium_ui_window::plugin::TabItem;

/// The one refusal a saved layout can report for an unknown tab payload.
pub(crate) const UNSUPPORTED_TAB: &str =
    "Saved desktop contains unsupported tabs; original layout retained";

/// One saved tab payload while the client layout keeps the domain format.
///
/// `Raw` keeps the plugin's own envelope so it can be restored without this
/// host decoding its schema.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SavedPayload {
    Known(WorkspacePanelPayload),
    Raw {
        kind: String,
        schema: u32,
        payload: serde_json::Value,
    },
}

/// The kind's own saved payload, dispatched through the plugin host.
pub(crate) fn encode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    item: &TabItem,
    labels: &mut SessionTabLabels,
) -> Option<SavedPayload> {
    super::super::kinds::save(state, workspace, item, labels)
}

/// The plugin that owns this payload restores it.
pub(crate) fn decode(
    state: &ViewState,
    workspace: &WorkspaceKey,
    payload: WorkspacePanelPayload,
) -> Result<TabItem, String> {
    super::super::kinds::restore(state, workspace, payload)
}

/// A feature's own saved envelope restores through its plugin.
pub(crate) fn decode_saved(
    state: &ViewState,
    workspace: &WorkspaceKey,
    saved: octarium_ui_window::plugin::SavedTab,
) -> Result<TabItem, String> {
    super::super::kinds::restore_saved(state, workspace, saved)
}

/// Retain the latest label map across row-less publications, even before the
/// debounced checkpoint reaches disk.
pub(crate) fn remember_labels(
    _state: &ViewState,
    workspace: &WorkspaceKey,
    labels: &SessionTabLabels,
) {
    feature_states()
        .sessions()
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

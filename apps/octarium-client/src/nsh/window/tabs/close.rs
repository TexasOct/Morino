//! Close behavior registered for built-in Dock kinds.
pub(crate) mod registered;

use crate::nsh::window::{ViewState, pane::item::PaneItem};

/// A restored file without a native editor can close logically.
pub(super) fn unopened_file(state: &ViewState, item: &PaneItem) -> bool {
    octarium_ui_files::window::close_unopened_file(
        state.files_window(),
        state,
        item,
        state.placements,
        state.closed_tabs,
        || state.collapse_empty_panes(None),
    )
}

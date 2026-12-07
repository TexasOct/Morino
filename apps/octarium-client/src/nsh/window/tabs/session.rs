//! Window adapter for the Sessions tab behavior.

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_ui_sessions::plugin::{
    SessionRowFacts, SessionTabHost, session_drag_identity, session_primary, session_restore_host,
    session_restore_selection, session_select,
};
use octarium_ui_window::{pane::PaneItem, placement::ResourceIdentity};

use super::super::{ViewState, model::Model};

impl SessionTabHost for ViewState {
    fn session_known(&self, key: &SessionKey) -> bool {
        self.model
            .with_untracked(|model| model.sessions.iter().any(|row| &row.key == key))
    }

    fn session_row(&self, key: &SessionKey) -> Option<SessionRowFacts> {
        self.model.with_untracked(|model| {
            model
                .sessions
                .iter()
                .find(|row| &row.key == key)
                .map(|row| SessionRowFacts {
                    incarnation: row.incarnation,
                    generation: row.generation,
                    revision: row.revision,
                })
        })
    }

    fn authority_request(&self) -> u64 {
        self.model.with_untracked(|model| model.request)
    }

    fn authority_service(&self) -> Option<ServiceId> {
        self.model.with_untracked(|model| model.service.clone())
    }

    fn primary_session(&self) -> Option<SessionKey> {
        // Tracked: `Pane::selected` memo depends on this read.
        self.selected.get()
    }

    fn select_session_tab(&self, key: &SessionKey) {
        if !self.select_unobserved_session_tab(key) {
            self.select_session(key.clone());
        }
    }

    fn set_primary_session(&self, key: Option<&SessionKey>) {
        self.selected.set(key.cloned());
        self.primary_surface.set(true);
    }

    fn selected_host_present(&self) -> bool {
        self.selected_host().is_some()
    }

    fn admit_preserving_active(&self, key: &SessionKey) {
        let active = self.topology.with_untracked(|tree| tree.active());
        self.admit_session(key.clone());
        self.topology.update(|tree| tree.focus(active));
    }
}

pub(super) fn select(state: &ViewState, item: &PaneItem) {
    session_select(state, item);
}

pub(super) fn primary(state: &ViewState, workspace: Option<&WorkspaceKey>) -> Option<PaneItem> {
    session_primary(state, workspace)
}

pub(super) fn restore_selection(state: &ViewState, item: &PaneItem) -> bool {
    session_restore_selection(state, item)
}

pub(super) fn restore_host(state: &ViewState, item: &PaneItem, workspace: &WorkspaceKey) {
    session_restore_host(state, item, workspace);
}

pub(super) fn drag_identity(
    state: &ViewState,
    _model: &Model,
    item: &PaneItem,
    workspace: &WorkspaceKey,
) -> Option<ResourceIdentity> {
    session_drag_identity(state, item, workspace)
}

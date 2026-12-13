//! Shell command draining and top-level navigation/panel actions.

use nsh_core::prelude::*;
use octarium_i18n::message::UiText;
use octarium_ui_surface::plugin::{HostCommand, PlacementHint, ResourceKey, SurfaceSlot};
use octarium_ui_theme::design::FeedbackLevel;

use super::ShellState;
use crate::nsh::app_host::ClientLink;

pub(super) fn install_command_drain(shell: &ShellState, wake: Signal<u64>) {
    let current = shell.clone();
    effect(move || {
        wake.get();

        if current.frame.borrow().state().queued_commands() > 0 {
            current.mutate(|frame| {
                for result in frame.state_mut().drain_commands() {
                    if let Err(error) = result {
                        current.notice.set(Some((
                            UiText::verbatim(error.to_string()),
                            FeedbackLevel::Error,
                        )));
                    }
                }
            });
        }
    });
}

pub(super) fn handle_workspace_switch(link: &ClientLink, path: &str) {
    let Some(connection) = &link.connection else {
        return;
    };
    let target = std::path::Path::new(path);
    let existing = link.model.with_untracked(|m| {
        let backend = m
            .selected
            .as_ref()
            .map(|key| key.backend.clone())
            .or_else(|| m.workspaces.first().map(|row| row.key.backend.clone()))?;
        let mut rows = m
            .workspaces
            .iter()
            .filter(|row| row.key.backend == backend && row.project_id.as_path() == target);
        let row = rows.next()?;
        rows.next().is_none().then(|| row.key.clone())
    });
    match existing {
        Some(key) => {
            let _ = connection.select_with_hints(key, Vec::new());
        }
        None => {
            if let Some((request, service)) = link.model.with_untracked(|m| {
                let service = m.registry_service.as_ref()?;
                m.matches_registry(m.request, service)
                    .then(|| (m.request, service.clone()))
            }) {
                let _ = connection.add_project(target.to_path_buf(), request, service);
            }
        }
    }
}

impl ShellState {
    pub fn select_workspace(&self, key: octarium_api::WorkspaceKey) {
        if self.blocked() {
            return;
        }
        let selected = self
            .link
            .model
            .with_untracked(|m| m.selected.as_ref() == Some(&key));
        if selected {
            if self.read(|s| s.main_page().is_some()) {
                self.close_page();
            }
            self.overlay.set(false);
        } else if let Some(connection) = &self.link.connection
            && connection.select_with_hints(key, Vec::new()).is_ok()
        {
            self.close_page();
            self.overlay.set(false);
        }
    }

    pub fn toggle_drawer(&self) {
        if self.blocked() {
            return;
        }
        let command = self.read(|state| {
            if state.drawer_stage().visible {
                Some(HostCommand::CloseDrawer)
            } else {
                state
                    .registry()
                    .drawers()
                    .first()
                    .map(|drawer| HostCommand::ShowDrawer(drawer.id))
            }
        });
        if let Some(command) = command {
            self.read(|s| s.command_sink())(command);
        }
    }

    pub fn close_page(&self) {
        if self.blocked() {
            return;
        }
        self.overlay.set(false);
        if let Some(key) = self.read(|s| s.main_page().cloned()) {
            self.read(|s| s.command_sink())(HostCommand::ClosePanel(key.resource));
        }
    }

    fn open_page(&self, kind: &'static str) {
        if self.blocked() {
            return;
        }
        self.overlay.set(false);
        if let Some(key) = self.read(|s| s.main_page().cloned()) {
            if key.resource.kind == kind {
                return;
            }
            self.close_page();
        }
        self.read(|s| s.command_sink())(HostCommand::OpenPanel {
            slot: SurfaceSlot::MainPage,
            resource: ResourceKey::new(kind, "main"),
            placement: PlacementHint::ReuseOrActive,
        });
    }

    pub fn settings(&self) {
        self.open_page(octarium_ui_settings::surface::SETTINGS_KIND);
    }

    pub fn draft(&self) {
        self.open_page(octarium_ui_sessions::surface::LOCAL_DRAFT_KIND);
    }

    pub fn open_draft_for(
        &self,
        selection: octarium_api::workspace::drafts::WorkspaceDraftProjectSelection,
    ) -> bool {
        if self.blocked() {
            return false;
        }
        let local = self
            .frame
            .borrow()
            .state()
            .services()
            .services
            .service::<octarium_ui_sessions::surface::LocalDraft>();
        if local.is_some_and(|draft| draft.select_project(selection)) {
            self.draft();
            true
        } else {
            false
        }
    }
}

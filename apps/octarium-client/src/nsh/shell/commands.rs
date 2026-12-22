//! Shell command draining and top-level navigation/panel actions.

use nsh_core::prelude::*;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_surface::plugin::{HostCommand, PlacementHint, ResourceKey, SurfaceSlot};

use super::ShellState;
use crate::nsh::app_host::ClientLink;

pub(super) fn install_command_drain(shell: &ShellState, wake: Signal<u64>) {
    let current = shell.clone();
    effect(move || {
        wake.get();

        if current.frame.borrow().state().queued_commands() > 0 {
            let mut dismiss_fullscreen_sidebar = false;
            current.mutate(|frame| {
                let before_stage = frame.state().active_stage();
                let before_leaf = frame.state().active_leaf();
                let before_selected = frame
                    .state()
                    .pane(before_leaf)
                    .and_then(|pane| pane.selected.clone());
                let before_drawer = frame.state().drawer_stage().visible;
                let before_drawer_active = frame.state().drawer().active;
                let before_page = frame.state().main_page().cloned();
                let (_, has_user_command) = frame.state_mut().drain_commands_with_navigation();
                let after_stage = frame.state().active_stage();
                let after_leaf = frame.state().active_leaf();
                let after_selected = frame
                    .state()
                    .pane(after_leaf)
                    .and_then(|pane| pane.selected.clone());
                let after_drawer_stage = frame.state().drawer_stage();
                let after_drawer = after_drawer_stage.visible;
                let after_drawer_active = frame.state().drawer().active;
                let after_page = frame.state().main_page().cloned();
                let workspace_navigated = has_user_command
                    && (before_stage != after_stage
                        || before_leaf != after_leaf
                        || before_selected != after_selected
                        || before_page != after_page);
                if before_drawer
                    && after_drawer
                    && after_drawer_stage.mode.is_overlay()
                    && before_drawer_active == after_drawer_active
                    && workspace_navigated
                {
                    if reduce_motion() {
                        frame.state_mut().close_drawer();
                    } else {
                        frame.state_mut().begin_close_drawer();
                    }
                }
                if current.sidebar_mode.get_untracked() == super::SidebarPresentation::FullScreen
                    && current.overlay.get_untracked()
                    && (workspace_navigated || (!before_drawer && after_drawer))
                {
                    dismiss_fullscreen_sidebar = true;
                }
            });
            if dismiss_fullscreen_sidebar {
                current.overlay.set(false);
            }
        }
    });
}

pub(super) fn handle_workspace_switch(link: &ClientLink, path: &str) {
    let Some(connection) = &link.connection else {
        return;
    };
    let target = std::path::Path::new(path);
    let existing = link
        .model
        .with_untracked(|m| m.unique_workspace_for_project_path(target));
    match existing {
        Some(key) => {
            let _ = connection.select_with_hints(key, Vec::new());
        }
        None => {
            if let Some((request, service)) =
                link.model.with_untracked(|m| m.current_registry_scope())
            {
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
        if self
            .pending_resource_focus
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.workspace != key)
        {
            self.pending_resource_focus.borrow_mut().take();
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

    pub fn toggle_sidebar(&self) {
        if self.blocked() {
            return;
        }
        if self.sidebar_overlay.get_untracked() {
            let opening = !self.overlay.get_untracked();
            if opening
                && self.read(|s| {
                    let stage = s.drawer_stage();
                    stage.visible && stage.mode.is_overlay()
                })
            {
                self.read(|s| s.command_sink())(HostCommand::CloseDrawer);
            }
            self.overlay.set(opening);
        } else {
            octarium_ui_kit::style::animate_disclosure();
            self.navigation.update(|open| *open = !*open);
        }
    }

    pub fn toggle_drawer(&self) {
        if self.blocked() {
            return;
        }
        let (command, close_sidebar_overlay) = self.read(|state| {
            let stage = state.drawer_stage();
            if stage.visible {
                (Some(HostCommand::CloseDrawer), false)
            } else {
                let cmd = state
                    .drawer()
                    .last_active
                    .filter(|id| state.registry().drawer(id).is_some())
                    .or_else(|| state.registry().drawers().first().map(|drawer| drawer.id))
                    .map(HostCommand::ShowDrawer);
                (cmd, stage.mode.is_overlay())
            }
        });
        if close_sidebar_overlay {
            self.overlay.set(false);
        }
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

    /// Create a default-named workspace under `project` on its owning backend,
    /// select it once provisioned, and queue an initial session creation when
    /// it reaches observation.
    pub(in crate::nsh) fn create_default_workspace(
        &self,
        backend: Option<octarium_api::BackendId>,
        project: octarium_domain::workspace::ProjectId,
        title: String,
        pending: Option<Signal<bool>>,
    ) {
        if self.blocked() || pending.is_some_and(|p| p.get_untracked()) {
            return;
        }
        let model = self.link.model;
        let Some((request, service)) =
            model.with_untracked(|m| m.project_create_scope(backend.as_ref(), &project))
        else {
            return;
        };
        let Some(connection) = self.link.connection.clone() else {
            return;
        };
        let Some(worker) = connection.feature::<crate::runtime::WorkspaceHandle>() else {
            return;
        };
        let receipt =
            worker.create_workspace(request, service.clone(), project.clone(), title, None);
        if let Some(pending) = pending {
            pending.set(true);
        }
        let shell = self.clone();
        let notifications = self.notifications;
        let overlay = self.overlay;
        self.owner.run(|| {
            spawn(async move {
                let result: Result<(), String> = async {
                    let receipt = receipt?;
                    loop {
                        if model
                            .try_get()
                            .and_then(|m| m.project_create_scope(backend.as_ref(), &project))
                            != Some((request, service.clone()))
                        {
                            return Ok(());
                        }
                        let resolved = match receipt.try_lock() {
                            Ok(mut slot) => slot.take(),
                            Err(std::sync::TryLockError::WouldBlock) => None,
                            Err(_) => return Err("Workspace creation stopped".into()),
                        };
                        if let Some(result) = resolved {
                            let (key, parent) = result?;
                            if parent != project || key.backend != service.backend {
                                return Err("Workspace creation returned another project".into());
                            }
                            let select_request = connection.select_provisioned(
                                key.clone(),
                                request,
                                service,
                                parent,
                            )?;
                            if let Some(initial) =
                                shell.service::<octarium_ui_sessions::surface::WorkspaceInitialSession>()
                            {
                                initial.queue(key, select_request);
                            }
                            shell.close_page();
                            let _ = overlay.try_set(false);
                            return Ok(());
                        }
                        nsh_core::element::timer(std::time::Duration::from_millis(30)).await;
                    }
                }
                .await;
                if let Some(pending) = pending {
                    let _ = pending.try_set(false);
                }
                if let Err(reason) = result {
                    let phase = shell.link.model.with_untracked(|m| {
                        match octarium_ui_workspace::hosts::selected_link_phase(m) {
                            octarium_ui_workspace::hosts::HostConnectionPhase::Connected => {
                                octarium_ui_surface::plugin::LinkPhase::Connected
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Syncing => {
                                octarium_ui_surface::plugin::LinkPhase::Syncing
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Connecting => {
                                octarium_ui_surface::plugin::LinkPhase::Connecting
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Reconnecting => {
                                octarium_ui_surface::plugin::LinkPhase::Reconnecting
                            }
                            octarium_ui_workspace::hosts::HostConnectionPhase::Disconnected
                            | octarium_ui_workspace::hosts::HostConnectionPhase::Unsupported => {
                                octarium_ui_surface::plugin::LinkPhase::Disconnected
                            }
                        }
                    });
                    match octarium_ui_surface::plugin::evaluate_error_text(
                        octarium_ui_surface::plugin::RequestKind::Mutation,
                        &reason,
                        phase,
                    ) {
                        octarium_ui_surface::plugin::FailureDisposition::Silent => {}
                        octarium_ui_surface::plugin::FailureDisposition::WakeSilently => {
                            if let Some(connection) = &shell.link.connection {
                                connection.probe_offline_daemons();
                            }
                        }
                        octarium_ui_surface::plugin::FailureDisposition::WakeAndNotify(text) => {
                            if let Some(connection) = &shell.link.connection {
                                connection.probe_offline_daemons();
                            }
                            notifications.try_publish_at(text, FeedbackLevel::Error);
                        }
                        octarium_ui_surface::plugin::FailureDisposition::Notify(text) => {
                            notifications.try_publish_at(text, FeedbackLevel::Error);
                        }
                    }
                }
            });
        });
    }
}

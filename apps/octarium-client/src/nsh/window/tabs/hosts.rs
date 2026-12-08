//! The window half of each built-in tab kind.
//!
//! A feature crate owns its kind and the typed host trait that kind needs.
//! This one file answers those traits from the window's state, so no per-kind
//! client module or constructor survives.
use std::any::Any;

use nsh_core::prelude::Memo;
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels, WorkspaceFileId};
use octarium_ui_browser::kind::BrowserKindHost;
use octarium_ui_browser::window::BrowserWindowState;
use octarium_ui_files::kind::FileKindHost;
use octarium_ui_git::view::git::tab::GitKindHost;
use octarium_ui_sessions::reading::row::SessionRow;
use octarium_ui_sessions::window::kind::SessionKindHost;
use octarium_ui_sessions::window::tab::SessionTabFacts;
use octarium_ui_sessions::window::tab::{SessionRowFacts, SessionTabHost};
use octarium_ui_terminal::kind::TerminalKindHost;
use octarium_ui_theme::style::StatusLight;
use octarium_ui_window::dock::tabs::DockCopy;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    pane::PaneItem,
    placement::{ResourceIdentity, ResourcePlacementId},
    window::{
        close::{CloseHandle, CloseKind, ClosePromptItem},
        tab::{PollResult, Preparation, SettlePhase},
    },
};

use super::unsupported_close;
use crate::nsh::window::{
    ViewState,
    drag::{Activation, Capture},
    model::Model,
    pane::projection::Pane,
};

impl BrowserKindHost for ViewState {
    fn menu_browser_blocked(&self) -> bool {
        self.model.with_untracked(|model| model.selected.is_none())
    }

    fn open_browser(&self) {
        Pane::new(self).open_browser();
    }

    fn presentation(&self, copy: Option<DockCopy>) -> Option<Box<dyn Any>> {
        Some(Box::new(copy?))
    }

    fn browser_window(&self) -> &BrowserWindowState {
        ViewState::browser_window(self)
    }
}

impl GitKindHost for ViewState {
    fn git_scope(&self) -> Option<octarium_ui_git::reader::GitScope> {
        self.model.with(|model| model.git.scope.clone())
    }
}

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

impl SessionKindHost for ViewState {
    fn menu_create_blocked(&self) -> bool {
        self.creating_blocked().get_untracked()
    }

    fn create_session(&self) {
        ViewState::create_session(self);
    }

    fn presentation(
        &self,
        item: &PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>> {
        let key = item.as_session()?;
        let saved = self.sessions_window().saved_session_tab_labels.get();
        let cached = saved
            .as_ref()
            .filter(|(workspace, _)| workspace == &key.workspace)
            .and_then(|(_, labels)| labels.get(&key.session.0));
        let (facts, state) = self.model.with(|model| {
            (
                model.session_tab_facts(key, cached),
                model
                    .sessions
                    .iter()
                    .find(|row| &row.key == key)
                    .map(|row| row.state.clone()),
            )
        });
        Some(Box::new(octarium_ui_sessions::window::tab::TabHost {
            facts,
            state,
            status,
            copy,
        }))
    }

    fn blocks_navigation(&self) -> bool {
        self.sessions_window().blocks_navigation()
    }

    fn saved_session_labels(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::rc::Rc<SessionTabLabels>> {
        self.sessions_window().saved_tab_labels(workspace)
    }

    fn session_tab_facts(
        &self,
        key: &SessionKey,
        cached: Option<&SessionTabLabel>,
    ) -> SessionTabFacts {
        self.model
            .with_untracked(|model| model.session_tab_facts(key, cached))
    }

    fn session_rows(&self) -> Vec<SessionRow> {
        self.model.with_untracked(|model| model.sessions.clone())
    }

    fn dock_session_closed(&self, workspace: &WorkspaceKey, key: &SessionKey) -> bool {
        ViewState::dock_session_closed(self, workspace, key)
    }

    fn session_host_retention_pending(&self, key: &SessionKey) -> bool {
        self.session_hosts()
            .iter()
            .any(|host| &host.id.key == key && host.composer.retention_pending())
    }

    fn close_session_host(&self, key: &SessionKey, incarnation: Option<u64>) {
        ViewState::close_session_host(self, key, incarnation);
    }

    fn session_close_requirement(&self, item: &PaneItem) -> CloseKind {
        session_requirement(self, item)
    }

    fn session_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        self.model.with_untracked(|model| {
            octarium_ui_sessions::window::session_close_summary(pane, &model.sessions)
        })
    }

    fn admit_session_close(
        &self,
        _id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
        let sessions = connection
            .feature::<crate::nsh::window::SessionsHandle>()
            .ok_or("Session owner is unavailable")?;
        octarium_ui_sessions::window::admit_session_close(sessions, workspace, identity)
    }

    fn confirms_session_close(&self, identity: &ResourceIdentity) -> bool {
        self.model.with_untracked(|model: &Model| {
            octarium_ui_sessions::window::confirms_session_close(
                identity,
                model.request,
                model.service.as_ref(),
                &model.sessions,
            )
        })
    }

    fn settle_session_close(&self, resource: &ResourcePlacementId, phase: SettlePhase) {
        match phase {
            SettlePhase::Selection => {
                let Some(session) =
                    octarium_ui_sessions::window::closed_session(&resource.identity)
                else {
                    return;
                };
                let clear = self.model.with_untracked(|model| {
                    session.clears_selection(
                        model.selected.as_ref(),
                        model.request,
                        model.service.as_ref(),
                        &model.sessions,
                        self.selected.get_untracked().as_ref(),
                    )
                });
                if clear {
                    self.selected.set(None);
                    self.primary_surface.set(true);
                }
            }
            SettlePhase::Host => {
                let retire = self.placements.with_untracked(|placements| {
                    octarium_ui_sessions::window::should_retire_session_host(resource, placements)
                        .map(|closed| (closed.key.clone(), closed.incarnation))
                });
                if let Some((key, incarnation)) = retire {
                    self.close_session_host(&key, incarnation);
                }
            }
        }
    }
}

impl FileKindHost for ViewState {
    fn presentation(
        &self,
        item: &PaneItem,
        _status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>> {
        let file = item.as_file()?;
        let workspace = self.model.with(|model| model.selected.clone())?;
        let active = self
            .model
            .with(|model| model.active_file.as_ref() == Some(file));
        let label = if active {
            self.file_editor(&workspace).and_then(|editor| {
                let view = editor.view();
                octarium_ui_files::view::editor::file_tab_label(&view)
            })
        } else {
            None
        };
        let connected = self.model.with(|model| model.connected);
        Some(Box::new(octarium_ui_files::view::files::TabHost {
            label,
            connected,
            copy,
        }))
    }

    fn select_file_tab(&self, file: WorkspaceFileId) {
        self.select_file(file);
    }

    fn restore_file_host(&self, item: &PaneItem, workspace: &WorkspaceKey) {
        self.placements.with_untracked(|placements| {
            octarium_ui_files::window::restore_file_host(
                self.files_window(),
                self,
                item,
                workspace,
                placements,
            );
        });
    }

    fn close_unopened_file(&self, item: &PaneItem) -> bool {
        octarium_ui_files::window::close_unopened_file(
            self.files_window(),
            self,
            item,
            self.placements,
            self.closed_tabs,
            || self.collapse_empty_panes(None),
        )
    }

    fn blocks_navigation(&self) -> bool {
        self.files_window().blocks_navigation()
    }

    fn prepare_file_drop(
        &self,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation {
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return Preparation::Refused;
        };
        octarium_ui_files::window::prepare_file_drag(
            self.files_window(),
            capture,
            target,
            edge,
            index,
            "file",
            |activation: Activation| {
                *self.drag_activation.borrow_mut() = Some(activation);
            },
        )
    }

    fn file_drag_authority(&self, workspace: &WorkspaceKey) -> Option<std::sync::Arc<dyn Any>> {
        let handle = self
            .connection
            .as_ref()?
            .feature::<super::super::FilesHandle>()?;
        let authority = octarium_ui_files::window::file_drag_authority(Some(handle), workspace)?;
        Some(std::sync::Arc::new(authority))
    }

    fn file_drag_authority_is_current(&self, capture: &dyn Any) -> bool {
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return false;
        };
        let handle = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<super::super::FilesHandle>());
        self.model
            .with(|model| model.files.drag_authority_is_current(handle, capture))
    }

    fn poll_file_drop(&self, pending: &dyn Any, capture: &dyn Any) -> PollResult {
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return PollResult::Failed("File activation state mismatch".into());
        };
        octarium_ui_files::window::poll_file_drag(pending, capture)
    }

    fn file_drop_identity(
        &self,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        self.model.with(|model| {
            octarium_ui_files::window::file_drag_identity(
                self,
                item,
                workspace,
                model.files.scope.as_ref(),
            )
        })
    }

    fn file_resource(&self, item: &PaneItem) -> Option<ResourceIdentity> {
        let file = item.as_file()?;
        let workspace = self.model.with_untracked(|model| model.selected.clone())?;
        let editor = self.file_editor(&workspace)?;
        let view = editor.view();
        let document = view
            .documents
            .iter()
            .find(|document| &document.file == file)?;
        Some(ResourceIdentity::File {
            file: file.clone(),
            incarnation: document.incarnation,
        })
    }

    fn file_close_requirement(&self, item: &PaneItem) -> CloseKind {
        octarium_ui_files::window::workspace_file_close_requirement(
            self,
            item,
            self.connection.is_some(),
        )
    }

    fn file_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        let active_file = self.model.with_untracked(|model| model.active_file.clone());
        let retained_editors = if pane.is_none() {
            window_documents(self)
        } else {
            Vec::new()
        };
        octarium_ui_files::window::workspace_file_close_summary(
            self,
            pane,
            active_file.as_ref(),
            &retained_editors,
        )
    }

    fn admit_file_close(
        &self,
        _id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
        let files = connection
            .feature::<crate::nsh::window::FilesHandle>()
            .ok_or("File owner is unavailable")?;
        octarium_ui_files::window::admit_file_close(files, workspace, identity)
    }

    fn confirms_file_close(&self, identity: &ResourceIdentity) -> bool {
        octarium_ui_files::window::confirms_workspace_file_close(self, identity)
    }
}

impl TerminalKindHost for ViewState {
    fn menu_terminal_blocked(&self) -> bool {
        self.model.with_untracked(|model| model.selected.is_none())
    }

    fn open_terminal(&self) {
        Pane::new(self).open_terminal();
    }

    fn open_agent(&self, kind: octarium_domain::workspace::TerminalAgentKind) {
        Pane::new(self).open_agent(kind);
    }

    fn presentation(
        &self,
        item: &PaneItem,
        status: Option<Memo<StatusLight>>,
        copy: Option<DockCopy>,
    ) -> Option<Box<dyn Any>> {
        let request = item.as_terminal()?;
        let projection = self
            .terminal_window()
            .mounts
            .projections()
            .with(|bindings| bindings.get(&request).cloned());
        Some(Box::new(octarium_ui_terminal::view::TabHost {
            projection,
            agent_kind: None,
            status,
            copy,
        }))
    }

    fn select_terminal_tab(&self, item: &PaneItem) {
        let Some(request) = item.as_terminal() else {
            return;
        };
        let pane = Pane::new(self);
        if let Some(next) = pane.plan_navigation(item.clone()) {
            pane.publish_navigation(next);
            pane.launch_idle_terminal(request);
            self.request_terminal_focus(request);
        }
    }

    fn restore_terminal_host(&self, item: &PaneItem, workspace: &WorkspaceKey) {
        self.placements.with_untracked(|placements| {
            octarium_ui_terminal::window::restore_terminal_host(
                item,
                workspace,
                self.leaf_id(),
                placements,
                |item| {
                    let active = self.topology.with_untracked(|tree| tree.active());
                    self.restore_pane_item(item);
                    self.topology.update(|tree| tree.focus(active));
                },
            );
        });
    }

    fn after_terminal_drop(&self, item: &PaneItem) {
        // The source removal can dispose the drag listener's owner when the
        // batch flushes.
        Pane::new(self).select(item.clone());
    }

    fn blocks_navigation(&self) -> bool {
        self.terminal_window().blocks_navigation()
    }

    fn save_terminal_tab(
        &self,
        item: &PaneItem,
    ) -> Option<octarium_domain::workspace::WorkspacePanelPayload> {
        let terminal = self
            .connection
            .as_ref()?
            .feature::<crate::nsh::window::TerminalHandle>();
        octarium_ui_terminal::window::save_terminal_tab(terminal, item)
    }

    fn restore_terminal_tab(
        &self,
        workspace: &WorkspaceKey,
        payload: octarium_domain::workspace::WorkspacePanelPayload,
    ) -> Result<PaneItem, String> {
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        self.model.with_untracked(|model| {
            let (request, _, service) = model
                .workspace_observation()
                .filter(|(_, selected, _)| *selected == workspace)
                .ok_or("Terminal workspace observation unavailable")?;
            octarium_ui_terminal::window::restore_terminal_tab(
                terminal, request, workspace, service, payload,
            )?
            .ok_or_else(|| octarium_ui_window::window::tab::UNSUPPORTED_TAB.to_owned())
        })
    }

    fn terminal_close_requirement(&self, item: &PaneItem) -> CloseKind {
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        self.terminal_window().close_requirement(item, terminal)
    }

    fn terminal_close_summary(&self, pane: Option<&[PaneItem]>) -> Option<ClosePromptItem> {
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        self.terminal_window().close_summary(pane, terminal)
    }

    fn admit_terminal_close(
        &self,
        id: u64,
        _workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
    ) -> Result<Option<CloseHandle>, String> {
        let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
        let terminal = connection
            .feature::<crate::nsh::window::TerminalHandle>()
            .ok_or("Terminal owner is unavailable")?;
        octarium_ui_terminal::window::admit_terminal_close(terminal, id, identity)
    }

    fn confirms_terminal_close(&self, identity: &ResourceIdentity) -> bool {
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        self.terminal_window().confirms_close(terminal, identity)
    }
}

/// One session tab's close kind, before the user is asked.
fn session_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let Some(key) = item.as_session() else {
        return CloseKind::Direct;
    };
    let saved = state.sessions_window().saved_tab_labels(&key.workspace);
    let cached = saved
        .as_ref()
        .and_then(|labels| labels.get(&key.session.0))
        .cloned();
    state.model.with_untracked(|model| {
        let title = model.session_tab_label(key, cached.as_ref()).0;
        let runtime = model
            .sessions
            .iter()
            .find(|row| &row.key == key)
            .map(|row| &row.state);
        octarium_ui_sessions::window::tab::SessionTab::close_kind_for(runtime, &title)
    })
}

fn window_documents(state: &ViewState) -> Vec<octarium_ui_files::editor::Editor> {
    let editors = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<crate::nsh::window::FilesHandle>())
        .and_then(|files| files.retained_editors());
    #[cfg(test)]
    return editors.unwrap_or_else(|| state.fixture_editors.borrow().values().cloned().collect());
    #[cfg(not(test))]
    editors.unwrap_or_default()
}

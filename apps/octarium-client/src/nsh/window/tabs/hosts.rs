//! The window half of each built-in tab kind.
//!
//! A feature crate owns its kind and the typed host trait that kind needs.
//! This one file answers those traits from the window's state, so no per-kind
//! client module or constructor survives.
use crate::nsh::window::feature_states;
use crate::nsh::window::tab_ext::TabExt;
use std::any::Any;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_sessions::reading::row::SessionRow;
use octarium_ui_sessions::window::tab::SessionTabFacts;
use octarium_ui_sessions::window::tab::{SessionRowFacts, SessionTabHost};
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    placement::{ResourceId, ResourcePlacementId},
    plugin::TabItem,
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

impl SessionTabHost for ViewState {
    fn session_known(&self, key: &SessionKey) -> bool {
        feature_states()
            .sessions
            .is_some_and(|state| octarium_ui_sessions::store::contains(state.store, key))
    }

    fn session_row(&self, key: &SessionKey) -> Option<SessionRowFacts> {
        feature_states().sessions.and_then(|state| {
            state.store.with_untracked(|store| {
                store
                    .rows
                    .iter()
                    .find(|row| &row.key == key)
                    .map(|row| SessionRowFacts {
                        incarnation: row.incarnation,
                        generation: row.generation,
                        revision: row.revision,
                    })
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

    fn saved_session_labels(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::rc::Rc<SessionTabLabels>> {
        feature_states().sessions().saved_tab_labels(workspace)
    }

    fn session_tab_facts(
        &self,
        key: &SessionKey,
        cached: Option<&SessionTabLabel>,
    ) -> SessionTabFacts {
        feature_states()
            .sessions
            .map(|state| octarium_ui_sessions::store::tab_facts(state.store, key, cached))
            .expect("the Sessions window owns a store")
    }

    fn session_rows(&self) -> Vec<SessionRow> {
        feature_states()
            .sessions
            .map(|state| octarium_ui_sessions::store::rows(state.store))
            .unwrap_or_default()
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

    fn blocks_navigation(&self) -> bool {
        feature_states().sessions().blocks_navigation()
    }

    fn close_requirement(&self, item: &TabItem) -> CloseKind {
        session_requirement(self, item)
    }

    fn close_summary(&self, pane: Option<&[TabItem]>) -> Option<ClosePromptItem> {
        let rows = feature_states()
            .sessions
            .map(|state| octarium_ui_sessions::store::rows(state.store))
            .unwrap_or_default();
        octarium_ui_sessions::window::session_close_summary(pane, &rows)
    }

    fn close_admit(
        &self,
        _id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceId,
    ) -> Result<Option<CloseHandle>, String> {
        let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
        let sessions = connection
            .feature::<crate::nsh::window::SessionsHandle>()
            .ok_or("Session owner is unavailable")?;
        octarium_ui_sessions::window::admit_session_close(sessions, workspace, identity)
    }

    fn close_confirms(&self, identity: &ResourceId) -> bool {
        let rows = feature_states()
            .sessions
            .map(|state| octarium_ui_sessions::store::rows(state.store))
            .unwrap_or_default();
        self.model.with_untracked(|model: &Model| {
            octarium_ui_sessions::window::confirms_session_close(
                identity,
                model.request,
                model.service.as_ref(),
                &rows,
            )
        })
    }

    fn close_settle(&self, resource: &ResourcePlacementId, phase: SettlePhase) {
        ViewState::close_settle(
            self,
            &octarium_ui_sessions::window::tab::KIND_ID,
            resource,
            phase,
        );
    }

    fn create_session(&self) {
        ViewState::create_session(self);
    }
}

impl ViewState {
    pub(crate) fn drag_prepare(
        &self,
        kind: &KindId,
        capture: &dyn Any,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Preparation {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return Preparation::Refused;
        }
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return Preparation::Refused;
        };
        octarium_ui_files::window::prepare_file_drag(
            self.files_activating,
            capture,
            target,
            edge,
            index,
            &octarium_ui_files::view::files::KIND_ID,
            |activation: Activation| {
                *self.drag_activation.borrow_mut() = Some(activation);
            },
        )
    }

    pub(crate) fn drag_poll(
        &self,
        kind: &KindId,
        pending: &dyn Any,
        capture: &dyn Any,
    ) -> PollResult {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return PollResult::Failed("File activation state mismatch".into());
        }
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return PollResult::Failed("File activation state mismatch".into());
        };
        octarium_ui_files::window::poll_file_drag(pending, capture)
    }

    pub(crate) fn drag_authority(
        &self,
        kind: &KindId,
        _item: &TabItem,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<dyn Any>> {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return None;
        }
        let handle = self
            .connection
            .as_ref()?
            .feature::<super::super::FilesHandle>()?;
        let authority = octarium_ui_files::window::file_drag_authority(Some(handle), workspace)?;
        Some(std::sync::Arc::new(authority))
    }
}

impl ViewState {
    pub(crate) fn resource(&self, kind: &KindId, item: &TabItem) -> Option<ResourceId> {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return None;
        }
        let file = item.as_file()?;
        let workspace = self.model.with_untracked(|model| model.selected.clone())?;
        let editor = self.file_editor(&workspace)?;
        let view = editor.view();
        let document = view
            .documents
            .iter()
            .find(|document| &document.file == file)?;
        Some(
            octarium_ui_files::plugin::kernel::FileResource::new(
                workspace,
                file.clone(),
                document.incarnation,
            )
            .id(),
        )
    }
}

impl ViewState {
    pub(crate) fn select(&self, kind: &KindId, item: &TabItem) {
        if kind == &octarium_ui_files::view::files::KIND_ID {
            if let Some(file) = item.as_file() {
                self.select_file(file.clone());
            }
            return;
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return;
        }
        let Some(request) = octarium_ui_terminal::kernel::TerminalTabs::request(item) else {
            return;
        };
        let pane = Pane::new(self);
        if let Some(next) = pane.plan_navigation(item.clone()) {
            pane.publish_navigation(next);
            pane.launch_idle_terminal(request);
            self.request_terminal_focus(request);
        }
    }

    pub(crate) fn restore_host(&self, kind: &KindId, item: &TabItem, workspace: &WorkspaceKey) {
        if kind == &octarium_ui_files::view::files::KIND_ID {
            self.placements.with_untracked(|placements| {
                octarium_ui_files::window::restore_file_host(
                    &feature_states().files(),
                    &self.files_window_api(),
                    item,
                    workspace,
                    placements,
                );
            });
            return;
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return;
        }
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

    pub(crate) fn after_drop(&self, kind: &KindId, item: &TabItem) {
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return;
        }
        // The source removal can dispose the drag listener's owner when the
        // batch flushes.
        Pane::new(self).select(item.clone());
    }

    pub(crate) fn blocks_navigation(&self, kind: &KindId) -> bool {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            return feature_states().sessions().blocks_navigation();
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            return feature_states().files().host().navigation_blocked();
        }
        kind == &octarium_ui_terminal::view::KIND_ID && feature_states().terminal().composing()
    }
}

impl ViewState {}

impl ViewState {
    pub(crate) fn close_settle(
        &self,
        kind: &KindId,
        resource: &ResourcePlacementId,
        phase: SettlePhase,
    ) {
        if kind != &octarium_ui_sessions::window::tab::KIND_ID {
            return;
        }
        match phase {
            SettlePhase::Selection => {
                let Some(session) =
                    octarium_ui_sessions::window::closed_session(&resource.resource)
                else {
                    return;
                };
                let rows = feature_states()
                    .sessions
                    .map(|state| octarium_ui_sessions::store::rows(state.store))
                    .unwrap_or_default();
                let clear = self.model.with_untracked(|model| {
                    session.clears_selection(
                        model.selected.as_ref(),
                        model.request,
                        model.service.as_ref(),
                        &rows,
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
    pub(crate) fn close_requirement(&self, kind: &KindId, item: &TabItem) -> CloseKind {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            return session_requirement(self, item);
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            return octarium_ui_files::window::workspace_file_close_requirement(
                &self.files_window_api(),
                item,
                self.connection.is_some(),
            );
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return CloseKind::Direct;
        }
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        let projections = feature_states()
            .terminal()
            .mounts()
            .projections()
            .with(|projections| projections.clone());
        octarium_ui_terminal::window::terminal_close_requirement(item, terminal, &projections)
    }

    pub(crate) fn close_admit(
        &self,
        kind: &KindId,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceId,
    ) -> Result<Option<CloseHandle>, String> {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
            let sessions = connection
                .feature::<crate::nsh::window::SessionsHandle>()
                .ok_or("Session owner is unavailable")?;
            return octarium_ui_sessions::window::admit_session_close(
                sessions, workspace, identity,
            );
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
            let files = connection
                .feature::<crate::nsh::window::FilesHandle>()
                .ok_or("File owner is unavailable")?;
            return octarium_ui_files::window::admit_file_close(files, workspace, identity);
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return Err(unsupported_close());
        }
        let connection = self.connection.as_ref().ok_or_else(unsupported_close)?;
        let terminal = connection
            .feature::<crate::nsh::window::TerminalHandle>()
            .ok_or("Terminal owner is unavailable")?;
        octarium_ui_terminal::window::admit_terminal_close(terminal, id, identity)
    }

    pub(crate) fn close_unopened(&self, kind: &KindId, item: &TabItem) -> bool {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return false;
        }
        let unopened = item
            .payload::<octarium_ui_files::plugin::kernel::FileTabData>()
            .is_some_and(|data| {
                feature_states()
                    .files()
                    .is_unopened(&data.workspace, &data.file)
            });
        octarium_ui_files::window::close_unopened_file(
            feature_states().files().window(),
            &self.files_window_api(),
            item,
            unopened,
            self.placements,
            self.closed_tabs,
            || self.collapse_empty_panes(None),
        )
    }

    pub(crate) fn close_confirms(&self, kind: &KindId, identity: &ResourceId) -> bool {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            let rows = feature_states()
                .sessions
                .map(|state| octarium_ui_sessions::store::rows(state.store))
                .unwrap_or_default();
            return self.model.with_untracked(|model: &Model| {
                octarium_ui_sessions::window::confirms_session_close(
                    identity,
                    model.request,
                    model.service.as_ref(),
                    &rows,
                )
            });
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            return octarium_ui_files::window::confirms_workspace_file_close(
                &self.files_window_api(),
                identity,
            );
        }
        kind == &octarium_ui_terminal::view::KIND_ID && {
            let terminal = self
                .connection
                .as_ref()
                .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
            let projections = feature_states()
                .terminal()
                .mounts()
                .projections()
                .with(|projections| projections.clone());
            octarium_ui_terminal::window::confirms_terminal_close(terminal, &projections, identity)
        }
    }
}

/// One session tab's close kind, before the user is asked.
fn session_requirement(_state: &ViewState, item: &TabItem) -> CloseKind {
    let Some(key) = octarium_ui_sessions::window::identity::key(item) else {
        return CloseKind::Direct;
    };
    let saved = feature_states().sessions().saved_tab_labels(&key.workspace);
    let cached = saved
        .as_ref()
        .and_then(|labels| labels.get(&key.session.0))
        .cloned();
    let title = feature_states()
        .sessions_store()
        .map(|store| octarium_ui_sessions::store::tab_label(store, key, cached.as_ref()))
        .map(|label| label.0)
        .unwrap_or_default();
    feature_states()
        .sessions_store()
        .map(|signal| signal.with_untracked(|store| store.row(key).map(|row| row.state.clone())))
        .flatten()
        .map_or_else(
            || octarium_ui_sessions::window::tab::SessionTab::close_kind_for(None, &title),
            |runtime| {
                octarium_ui_sessions::window::tab::SessionTab::close_kind_for(
                    Some(&runtime),
                    &title,
                )
            },
        )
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

//! The window half of each built-in tab kind.
//!
//! A feature crate owns its kind and the typed host trait that kind needs.
//! This one file answers those traits from the window's state, so no per-kind
//! client module or constructor survives.
use std::any::Any;

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{SessionTabLabel, SessionTabLabels};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_sessions::reading::row::SessionRow;
use octarium_ui_sessions::window::tab::SessionTabFacts;
use octarium_ui_sessions::window::tab::{SessionRowFacts, SessionTabHost};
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

impl SessionTabHost for ViewState {
    fn session_known(&self, key: &SessionKey) -> bool {
        octarium_ui_sessions::store::contains(&self.stores, key)
    }

    fn session_row(&self, key: &SessionKey) -> Option<SessionRowFacts> {
        octarium_ui_sessions::store::with_store_untracked(&self.stores, |store| {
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
        .flatten()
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
        self.sessions_window.saved_tab_labels(workspace)
    }

    fn session_tab_facts(
        &self,
        key: &SessionKey,
        cached: Option<&SessionTabLabel>,
    ) -> SessionTabFacts {
        octarium_ui_sessions::store::tab_facts(&self.stores, key, cached)
            .expect("the Sessions window owns a store")
    }

    fn session_rows(&self) -> Vec<SessionRow> {
        octarium_ui_sessions::store::rows(&self.stores)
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
            &self.files_window,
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

    pub(crate) fn drag_identity(
        &self,
        kind: &KindId,
        item: &PaneItem,
        workspace: &WorkspaceKey,
    ) -> Option<ResourceIdentity> {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return None;
        }
        octarium_ui_files::store::with_store(&self.stores, |store| {
            octarium_ui_files::window::file_drag_identity(
                &self.files_window_api(),
                item,
                workspace,
                store.view.scope.as_ref(),
            )
        })
        .flatten()
    }

    pub(crate) fn drag_authority(
        &self,
        kind: &KindId,
        _item: &PaneItem,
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

    pub(crate) fn drag_authority_is_current(&self, kind: &KindId, capture: &dyn Any) -> bool {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return true;
        }
        let Some(capture) = capture.downcast_ref::<Capture>() else {
            return false;
        };
        let handle = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<super::super::FilesHandle>());
        octarium_ui_files::store::with_store(&self.stores, |store| {
            store.view.drag_authority_is_current(handle, capture)
        })
        .unwrap_or(true)
    }
}

impl ViewState {
    pub(crate) fn resource(&self, kind: &KindId, item: &PaneItem) -> Option<ResourceIdentity> {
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
        Some(ResourceIdentity::File {
            file: file.clone(),
            incarnation: document.incarnation,
        })
    }
}

impl ViewState {
    pub(crate) fn select(&self, kind: &KindId, item: &PaneItem) {
        if kind == &octarium_ui_files::view::files::KIND_ID {
            if let Some(file) = item.as_file() {
                self.select_file(file.clone());
            }
            return;
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return;
        }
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

    pub(crate) fn restore_host(&self, kind: &KindId, item: &PaneItem, workspace: &WorkspaceKey) {
        if kind == &octarium_ui_files::view::files::KIND_ID {
            self.placements.with_untracked(|placements| {
                octarium_ui_files::window::restore_file_host(
                    &self.files_window,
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

    pub(crate) fn after_drop(&self, kind: &KindId, item: &PaneItem) {
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return;
        }
        // The source removal can dispose the drag listener's owner when the
        // batch flushes.
        Pane::new(self).select(item.clone());
    }

    pub(crate) fn blocks_navigation(&self, kind: &KindId) -> bool {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            return self.sessions_window.blocks_navigation();
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            return self.files_window.blocks_navigation();
        }
        kind == &octarium_ui_terminal::view::KIND_ID && self.terminal_window.blocks_navigation()
    }
}

impl ViewState {
    pub(crate) fn persistence_save(
        &self,
        kind: &KindId,
        item: &PaneItem,
    ) -> Option<octarium_ui_window::window::tab::SavedPayload> {
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return None;
        }
        let terminal = self
            .connection
            .as_ref()?
            .feature::<crate::nsh::window::TerminalHandle>();
        octarium_ui_terminal::window::save_terminal_tab(terminal, item)
            .map(octarium_ui_window::window::tab::SavedPayload::Known)
    }

    pub(crate) fn persistence_restore(
        &self,
        kind: &KindId,
        workspace: &WorkspaceKey,
        payload: octarium_domain::workspace::WorkspacePanelPayload,
    ) -> Result<PaneItem, String> {
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return Err(octarium_ui_window::window::tab::UNSUPPORTED_TAB.to_owned());
        }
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
}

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
                    octarium_ui_sessions::window::closed_session(&resource.identity)
                else {
                    return;
                };
                let rows = octarium_ui_sessions::store::rows(&self.stores);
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
    pub(crate) fn close_requirement(&self, kind: &KindId, item: &PaneItem) -> CloseKind {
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
        self.terminal_window.close_requirement(item, terminal)
    }

    pub(crate) fn close_summary(
        &self,
        kind: &KindId,
        pane: Option<&[PaneItem]>,
    ) -> Option<ClosePromptItem> {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            let rows = octarium_ui_sessions::store::rows(&self.stores);
            return octarium_ui_sessions::window::session_close_summary(pane, &rows);
        }
        if kind == &octarium_ui_files::view::files::KIND_ID {
            let active_file =
                octarium_ui_files::store::with_store_untracked(&self.stores, |store| {
                    store.active_file.clone()
                })
                .flatten();
            let retained_editors = if pane.is_none() {
                window_documents(self)
            } else {
                Vec::new()
            };
            return octarium_ui_files::window::workspace_file_close_summary(
                &self.files_window_api(),
                pane,
                active_file.as_ref(),
                &retained_editors,
            );
        }
        if kind != &octarium_ui_terminal::view::KIND_ID {
            return None;
        }
        let terminal = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<crate::nsh::window::TerminalHandle>());
        self.terminal_window.close_summary(pane, terminal)
    }

    pub(crate) fn close_admit(
        &self,
        kind: &KindId,
        id: u64,
        workspace: &WorkspaceKey,
        identity: &ResourceIdentity,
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

    pub(crate) fn close_unopened(&self, kind: &KindId, item: &PaneItem) -> bool {
        if kind != &octarium_ui_files::view::files::KIND_ID {
            return false;
        }
        octarium_ui_files::window::close_unopened_file(
            &self.files_window,
            &self.files_window_api(),
            item,
            self.placements,
            self.closed_tabs,
            || self.collapse_empty_panes(None),
        )
    }

    pub(crate) fn close_confirms(&self, kind: &KindId, identity: &ResourceIdentity) -> bool {
        if kind == &octarium_ui_sessions::window::tab::KIND_ID {
            let rows = octarium_ui_sessions::store::rows(&self.stores);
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
        kind == &octarium_ui_terminal::view::KIND_ID
            && self.terminal_window.confirms_close(
                self.connection.as_ref().and_then(|connection| {
                    connection.feature::<crate::nsh::window::TerminalHandle>()
                }),
                identity,
            )
    }
}

/// One session tab's close kind, before the user is asked.
fn session_requirement(state: &ViewState, item: &PaneItem) -> CloseKind {
    let Some(key) = item.as_session() else {
        return CloseKind::Direct;
    };
    let saved = state.sessions_window.saved_tab_labels(&key.workspace);
    let cached = saved
        .as_ref()
        .and_then(|labels| labels.get(&key.session.0))
        .cloned();
    let title = octarium_ui_sessions::store::tab_label(&state.stores, key, cached.as_ref())
        .map(|label| label.0)
        .unwrap_or_default();
    octarium_ui_sessions::store::with_store_untracked(&state.stores, |store| {
        store.row(key).map(|row| row.state.clone())
    })
    .flatten()
    .map_or_else(
        || octarium_ui_sessions::window::tab::SessionTab::close_kind_for(None, &title),
        |runtime| {
            octarium_ui_sessions::window::tab::SessionTab::close_kind_for(Some(&runtime), &title)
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

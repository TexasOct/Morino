//! The Files window facts and commands, built per view.
//!
//! Each question a Files view asks arrives as one callback, so nothing in
//! `ui/files` names this window.
use crate::nsh::window::feature_states;

use std::rc::Rc;

use super::*;

impl ViewState {
    /// What a Files view reads and asks of this window.
    pub(crate) fn files_window_api(&self) -> octarium_ui_files::window::FilesWindowApi {
        let navigation = self.clone();
        let leaf = self.clone();
        let revision = self.clone();
        let activate = self.clone();
        let active_leaf = self.clone();
        let contains = self.clone();
        let close_locked = self.clone();
        let leaf_revision = self.clone();
        let selected = self.clone();
        let service = self.clone();
        let observing = self.clone();
        let request = self.clone();
        let root = self.clone();
        let requests = self.clone();
        let editor = self.clone();
        let can_place = self.clone();
        let owner = self.clone();
        let placement = self.clone();
        let error = self.clone();
        let create_blocked = self.clone();
        let restore_focus = self.clone();
        let connected = self.clone();
        let observation = self.clone();
        let directory = self.clone();
        let scope_current = self.clone();
        let refresh = self.clone();
        let mutation = self.clone();
        let mutation_start = self.clone();
        let content = self.clone();
        octarium_ui_files::window::FilesWindowApi {
            active_content: Rc::new(move || content.active_content().files_window_api()),
            navigation_blocked: Rc::new(move || ViewState::navigation_blocked(&navigation)),
            cancel_other_focus: Rc::new(move || feature_states().terminal().focus.cancel()),
            leaf_id: Rc::new(move || ViewState::leaf_id(&leaf)),
            selection_revision: Rc::new(move || revision.selection_revision.get_untracked()),
            activate_leaf: Rc::new(move || activate.activate()),
            active_leaf: Rc::new(move || active_leaf.topology.with_untracked(Tiling::active)),
            topology_contains: Rc::new(move |id: LeafId| {
                contains.topology.with_untracked(|tree| tree.contains(id))
            }),
            leaf_close_locked: Rc::new(move |id: LeafId| {
                close_locked.for_leaf(id.0).leaf_close_locked()
            }),
            leaf_selection_revision: Rc::new(move |id: LeafId| {
                leaf_revision
                    .for_leaf(id.0)
                    .selection_revision
                    .get_untracked()
            }),
            selected_workspace: Rc::new(move || {
                selected.model.with_untracked(|m| m.selected.clone())
            }),
            model_service: Rc::new(move || service.model.with_untracked(|m| m.service.clone())),
            is_observing: Rc::new(move || {
                observing.model.with_untracked(|m| {
                    matches!(m.status, crate::nsh::window::model::Status::Observing)
                })
            }),
            current_request: Rc::new(move || request.model.with_untracked(|m| m.request)),
            workspace_root: Rc::new(move |workspace: &octarium_api::WorkspaceKey| {
                root.model.with_untracked(|m| {
                    m.workspaces
                        .iter()
                        .find(|row| &row.key == workspace)
                        .map(|row| row.root().to_path_buf())
                })
            }),
            image_requests: Rc::new(move |workspace: &octarium_api::WorkspaceKey| {
                let lane = requests.connection.as_ref()?.workspace_lane(workspace)?;
                Some(lane.requests().clone())
            }),
            file_editor: Rc::new(move |workspace: &octarium_api::WorkspaceKey| {
                ViewState::file_editor(&editor, workspace)
            }),
            can_place_file: Rc::new(
                move |id: LeafId, file: &octarium_domain::workspace::WorkspaceFileId| {
                    let Some(workspace) = can_place.selected_workspace.get_untracked() else {
                        return false;
                    };
                    can_place
                        .for_leaf(id.0)
                        .plan_pane_navigation(octarium_ui_files::plugin::kernel::item(
                            workspace,
                            file.clone(),
                        ))
                        .is_some()
                },
            ),
            existing_file_owner: Rc::new(
                move |workspace: &octarium_api::WorkspaceKey,
                      file: &octarium_domain::workspace::WorkspaceFileId| {
                    owner.placements.with_untracked(|p| {
                        p.resources.iter().find_map(|(resource, placed)| {
                            (&resource.workspace == workspace
                                && octarium_ui_files::plugin::kernel::FileResource::from_id(
                                    &resource.resource,
                                )
                                .is_some_and(|known| &known.file == file))
                            .then_some(*placed)
                        })
                    })
                },
            ),
            publish_file_placement: Rc::new(
                move |target: LeafId,
                      file: &octarium_domain::workspace::WorkspaceFileId,
                      restoring: bool| {
                    let pane = placement.for_leaf(target.0);
                    let Some(workspace) = placement.selected_workspace.get_untracked() else {
                        return false;
                    };
                    let Some(plan) = pane.plan_pane_navigation(
                        octarium_ui_files::plugin::kernel::item(workspace, file.clone()),
                    ) else {
                        return false;
                    };
                    if restoring {
                        placement.placements.set(plan);
                        pane.primary_surface.set(false);
                    } else {
                        pane.publish_pane_navigation(plan);
                    }
                    true
                },
            ),
            report_file_error: Rc::new(move |message: String| {
                error.model.update(|m| m.error = Some(message));
            }),
            create_blocked: Rc::new(move || {
                ViewState::navigation_blocked(&create_blocked)
                    || create_blocked.close_confirmation_open()
                    || create_blocked.naming.with(|n| n.is_some())
            }),
            can_restore_focus: Rc::new(move || {
                !ViewState::navigation_blocked(&restore_focus)
                    && !restore_focus.close_confirmation_open()
            }),
            connection_available: Rc::new(move || connected.connection.is_some()),
            create_observation: Rc::new(move || {
                let files = feature_states().files();
                observation
                    .model
                    .with(|model| octarium_ui_files::create::window::Observation {
                        connected: model.connected,
                        composing: files.window().composing.get(),
                        request: model.request,
                        workspace: model.selected.clone(),
                        service: model.service.clone(),
                        files: Default::default(),
                    })
            }),
            prepare_file_directory: Rc::new(move |capture, parent: String| {
                use octarium_api::{BackendError, ErrorCode};
                let files = directory
                    .connection
                    .as_ref()
                    .and_then(|connection| connection.feature::<FilesHandle>())
                    .ok_or_else(|| {
                        BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
                    })?;
                files.prepare_file_directory(capture, parent)
            }),
            scope_is_current: Rc::new(move |scope: &octarium_ui_files::browser::FilesScope| {
                scope_current.model.with_untracked(|m| {
                    m.connected
                        && m.request == scope.request
                        && m.selected.as_ref() == Some(&scope.workspace)
                }) && feature_states()
                    .files()
                    .host()
                    .active_editor(&scope.workspace)
                    .is_some_and(|(_, current)| &current == scope)
            }),
            refresh_files: Rc::new(move |intent: octarium_ui_files::browser::FilesIntent| {
                if let Some(files) = refresh
                    .connection
                    .as_ref()
                    .and_then(|connection| connection.feature::<FilesHandle>())
                {
                    let _ = files.submit(intent);
                }
            }),
            mutation_observation: Rc::new(move || {
                mutation.model.with_untracked(|model| {
                    let scope = model
                        .selected
                        .as_ref()
                        .and_then(|workspace| {
                            feature_states().files().host().active_editor(workspace)
                        })
                        .map(|(_, scope)| scope);
                    octarium_ui_files::view::files::form::MutationObservation {
                        connected: model.connected,
                        request: model.request,
                        workspace: model.selected.clone(),
                        scope,
                    }
                })
            }),
            start_file_mutation: Rc::new(
                move |target: octarium_ui_files::mutate::MutationTarget,
                      operation: octarium_ui_files::mutate::TreeMutation| {
                    use octarium_domain::files::FileOperationError;
                    let connection = mutation_start
                        .connection
                        .as_ref()
                        .ok_or(FileOperationError::Denied)?;
                    let service = mutation_start
                        .model
                        .with_untracked(|model| model.service.clone())
                        .ok_or(FileOperationError::Denied)?;
                    let files = connection
                        .feature::<FilesHandle>()
                        .ok_or(FileOperationError::Denied)?;
                    let owner = connection
                        .workspace_lane(&target.scope.workspace)
                        .ok_or(FileOperationError::Denied)?;
                    files.start_mutation(owner, target, &service, operation)
                },
            ),
        }
    }
}

/// The Files plugin's window host: the same facts and commands the Files
/// views already ask of this window, in the plugin's narrow trait.
impl octarium_ui_files::plugin::kernel::FilesHost for ViewState {
    fn copy(&self) -> octarium_ui_files::plugin::kernel::Copy {
        self.shell_copy().unwrap_or_else(|| {
            let fallback = octarium_i18n::I18n::new(Default::default());
            signal_with(
                Rc::new(std::cell::RefCell::new(fallback)),
                SignalEquals::Never,
            )
            .read_only()
        })
    }

    fn leaf(&self) -> LeafId {
        ViewState::leaf_id(self)
    }

    fn selected_workspace(&self) -> Option<octarium_api::WorkspaceKey> {
        self.model.with_untracked(|model| model.selected.clone())
    }

    fn connected(&self) -> bool {
        self.model.with_untracked(|model| model.connected)
    }

    fn request(&self) -> u64 {
        self.model.with_untracked(|model| model.request)
    }

    fn placements(&self) -> Option<Signal<Placements>> {
        Some(self.placements)
    }

    fn closed_tabs(
        &self,
    ) -> Option<
        Signal<
            Vec<(
                octarium_api::WorkspaceKey,
                octarium_ui_window::plugin::TabItem,
            )>,
        >,
    > {
        Some(self.closed_tabs)
    }

    fn collapse_empty_panes(&self) {
        self.collapse_empty_panes(None);
    }

    fn primary_surface(&self, leaf: LeafId) -> bool {
        self.for_leaf(leaf.0).primary_surface.get_untracked()
    }

    fn active_editor(
        &self,
        workspace: &octarium_api::WorkspaceKey,
    ) -> Option<(
        octarium_ui_files::editor::Editor,
        octarium_ui_files::browser::FilesScope,
    )> {
        let editor = ViewState::file_editor(self, workspace)?;
        let scope = editor.view().scope.clone()?;
        Some((editor, scope))
    }

    fn activate(&self, leaf: LeafId) {
        self.for_leaf(leaf.0).activate();
    }

    fn navigation_blocked(&self) -> bool {
        // The Files window's own block: the global navigation check asks this
        // plugin back, so it must not be called from here.
        self.draft_composing.get()
            || feature_states()
                .files
                .as_ref()
                .is_some_and(|files| files.window().blocks_navigation())
    }

    fn leaf_close_locked(&self, leaf: LeafId) -> bool {
        self.for_leaf(leaf.0).leaf_close_locked()
    }

    fn can_place_file(
        &self,
        leaf: LeafId,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> bool {
        let Some(workspace) = self.selected_workspace.get_untracked() else {
            return false;
        };
        self.for_leaf(leaf.0)
            .plan_pane_navigation(octarium_ui_files::plugin::kernel::item(
                workspace,
                file.clone(),
            ))
            .is_some()
    }

    fn existing_file_owner(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Option<LeafId> {
        self.placements.with_untracked(|placements| {
            placements.resources.iter().find_map(|(resource, placed)| {
                (&resource.workspace == workspace
                    && octarium_ui_files::plugin::kernel::FileResource::from_id(&resource.resource)
                        .is_some_and(|known| &known.file == file))
                .then_some(*placed)
            })
        })
    }

    fn publish_file_placement(
        &self,
        target: LeafId,
        file: &octarium_domain::workspace::WorkspaceFileId,
        restoring: bool,
    ) -> bool {
        let pane = self.for_leaf(target.0);
        let Some(workspace) = self.selected_workspace.get_untracked() else {
            return false;
        };
        let Some(plan) = pane.plan_pane_navigation(octarium_ui_files::plugin::kernel::item(
            workspace,
            file.clone(),
        )) else {
            return false;
        };
        if restoring {
            self.placements.set(plan);
            pane.primary_surface.set(false);
        } else {
            pane.publish_pane_navigation(plan);
        }
        true
    }

    fn select(
        &self,
        _workspace: &octarium_api::WorkspaceKey,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) {
        self.select_file(file.clone());
    }

    fn close_requirement(
        &self,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> octarium_ui_window::window::close::CloseKind {
        let Some(workspace) = self.selected_workspace.get_untracked() else {
            return octarium_ui_window::window::close::CloseKind::Direct;
        };
        let item = octarium_ui_files::plugin::kernel::item(workspace, file.clone());
        octarium_ui_files::window::file_close_requirement(
            &item,
            None,
            self.model.with_untracked(|model| model.connected),
        )
    }

    fn confirm_close(
        &self,
        workspace: &octarium_api::WorkspaceKey,
        _file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> bool {
        // No native owner means nothing to re-check; the captured tab is the one.
        let Some(editor) = ViewState::file_editor(self, workspace) else {
            return true;
        };
        let view = editor.view();
        let Some(file) = view.active.clone() else {
            return true;
        };
        let Some(document) = view.documents.iter().find(|document| document.file == file) else {
            return true;
        };
        octarium_ui_files::window::confirms_file_close(
            &editor,
            &octarium_ui_files::plugin::kernel::FileResource::new(
                workspace.clone(),
                file,
                document.incarnation,
            )
            .id(),
        )
    }

    fn admit_close(
        &self,
        _id: u64,
        workspace: &octarium_api::WorkspaceKey,
        file: &octarium_domain::workspace::WorkspaceFileId,
    ) -> Result<Option<octarium_ui_window::window::close::CloseHandle>, String> {
        let Some(editor) = ViewState::file_editor(self, workspace) else {
            return Ok(None);
        };
        let view = editor.view();
        let Some(incarnation) = view
            .documents
            .iter()
            .find(|document| &document.file == file)
            .map(|document| document.incarnation)
        else {
            return Ok(None);
        };
        octarium_ui_files::window::admit_file_close(
            self.connection
                .as_ref()
                .and_then(|connection| {
                    connection
                        .feature::<octarium_ui_files::runtime::FilesHandle<crate::RemoteWorkspace>>(
                        )
                })
                .ok_or("Files runtime is unavailable")?,
            workspace,
            &octarium_ui_files::plugin::kernel::FileResource::new(
                workspace.clone(),
                file.clone(),
                incarnation,
            )
            .id(),
        )
    }
}

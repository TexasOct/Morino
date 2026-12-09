//! The Files window facts and commands, built per view.
//!
//! Each question a Files view asks arrives as one callback, so nothing in
//! `ui/files` names this window.

use std::rc::Rc;

use super::*;

impl ViewState {
    /// What a Files view reads and asks of this window.
    pub(crate) fn files_window_api(&self) -> octarium_ui_files::window::FilesWindowApi {
        let navigation = self.clone();
        let cancel = self.clone();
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
            cancel_other_focus: Rc::new(move || cancel.terminal_window.focus.cancel()),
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
                    can_place
                        .for_leaf(id.0)
                        .plan_pane_navigation(crate::nsh::window::pane::item::PaneItem::file(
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
                                && matches!(
                                    &resource.identity,
                                    crate::nsh::window::pane::placement::ResourceIdentity::File {
                                        file: existing,
                                        ..
                                    } if existing == file
                                ))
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
                    let Some(plan) = pane.plan_pane_navigation(
                        crate::nsh::window::pane::item::PaneItem::file(file.clone()),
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
                octarium_ui_files::store::with_store(&observation.stores, |store| {
                    observation
                        .model
                        .with(|model| octarium_ui_files::create::window::Observation {
                            connected: model.connected,
                            composing: store.composing,
                            request: model.request,
                            workspace: model.selected.clone(),
                            service: model.service.clone(),
                            files: store.view.clone(),
                        })
                })
                .expect("the Files window owns a store")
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
                }) && octarium_ui_files::store::scope_is_current(&scope_current.stores, scope)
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
                let scope = octarium_ui_files::store::scope(&mutation.stores);
                mutation.model.with_untracked(|model| {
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

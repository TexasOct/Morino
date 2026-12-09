//! What a Files view reads and asks of the window that hosts it.
//!
//! The window builds this per use: owned callbacks instead of a trait it
//! implements. Nothing here names the window type, so a view is a function of
//! the facts it is handed.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use octarium_api::{BackendError, ServiceId, WorkspaceKey};
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};
use octarium_ui_ipc::request::Requests;
use octarium_ui_window::dock::tiling::LeafId;

use crate::{
    browser::{FilesIntent, FilesScope},
    create::{coordinator::RootTicket, window::Observation},
    editor::Editor,
    mutate::{MutationTarget, TreeMutation},
    runtime::FileCreateCapture,
    view::files::form::MutationObservation,
};

/// The window's answers for one Files view.
#[derive(Clone)]
pub struct FilesWindowApi {
    pub active_content: Rc<dyn Fn() -> FilesWindowApi>,
    pub navigation_blocked: Rc<dyn Fn() -> bool>,
    pub cancel_other_focus: Rc<dyn Fn()>,
    pub leaf_id: Rc<dyn Fn() -> LeafId>,
    pub selection_revision: Rc<dyn Fn() -> u64>,
    pub activate_leaf: Rc<dyn Fn()>,
    pub active_leaf: Rc<dyn Fn() -> LeafId>,
    pub topology_contains: Rc<dyn Fn(LeafId) -> bool>,
    pub leaf_close_locked: Rc<dyn Fn(LeafId) -> bool>,
    pub leaf_selection_revision: Rc<dyn Fn(LeafId) -> u64>,
    pub selected_workspace: Rc<dyn Fn() -> Option<WorkspaceKey>>,
    pub model_service: Rc<dyn Fn() -> Option<ServiceId>>,
    pub is_observing: Rc<dyn Fn() -> bool>,
    pub current_request: Rc<dyn Fn() -> u64>,
    pub workspace_root: Rc<dyn Fn(&WorkspaceKey) -> Option<PathBuf>>,
    pub image_requests: Rc<dyn Fn(&WorkspaceKey) -> Option<Arc<Requests>>>,
    pub file_editor: Rc<dyn Fn(&WorkspaceKey) -> Option<Editor>>,
    pub can_place_file: Rc<dyn Fn(LeafId, &WorkspaceFileId) -> bool>,
    pub existing_file_owner: Rc<dyn Fn(&WorkspaceKey, &WorkspaceFileId) -> Option<LeafId>>,
    pub publish_file_placement: Rc<dyn Fn(LeafId, &WorkspaceFileId, bool) -> bool>,
    pub report_file_error: Rc<dyn Fn(String)>,
    pub create_blocked: Rc<dyn Fn() -> bool>,
    pub can_restore_focus: Rc<dyn Fn() -> bool>,
    pub connection_available: Rc<dyn Fn() -> bool>,
    pub create_observation: Rc<dyn Fn() -> Observation>,
    pub prepare_file_directory:
        Rc<dyn Fn(FileCreateCapture, String) -> Result<RootTicket, BackendError>>,
    pub scope_is_current: Rc<dyn Fn(&FilesScope) -> bool>,
    pub refresh_files: Rc<dyn Fn(FilesIntent)>,
    pub mutation_observation: Rc<dyn Fn() -> MutationObservation>,
    pub start_file_mutation: Rc<
        dyn Fn(
            MutationTarget,
            TreeMutation,
        ) -> Result<
            tokio::task::JoinHandle<Result<(), FileOperationError>>,
            FileOperationError,
        >,
    >,
}

impl FilesWindowApi {
    pub fn active_content(&self) -> Self {
        (self.active_content)()
    }

    pub fn navigation_blocked(&self) -> bool {
        (self.navigation_blocked)()
    }

    pub fn cancel_other_focus(&self) {
        (self.cancel_other_focus)()
    }

    pub fn leaf_id(&self) -> LeafId {
        (self.leaf_id)()
    }

    pub fn selection_revision(&self) -> u64 {
        (self.selection_revision)()
    }

    pub fn activate_leaf(&self) {
        (self.activate_leaf)()
    }

    pub fn active_leaf(&self) -> LeafId {
        (self.active_leaf)()
    }

    pub fn topology_contains(&self, leaf: LeafId) -> bool {
        (self.topology_contains)(leaf)
    }

    pub fn leaf_close_locked(&self, leaf: LeafId) -> bool {
        (self.leaf_close_locked)(leaf)
    }

    pub fn leaf_selection_revision(&self, leaf: LeafId) -> u64 {
        (self.leaf_selection_revision)(leaf)
    }

    pub fn selected_workspace(&self) -> Option<WorkspaceKey> {
        (self.selected_workspace)()
    }

    pub fn model_service(&self) -> Option<ServiceId> {
        (self.model_service)()
    }

    pub fn is_observing(&self) -> bool {
        (self.is_observing)()
    }

    pub fn current_request(&self) -> u64 {
        (self.current_request)()
    }

    pub fn workspace_root(&self, workspace: &WorkspaceKey) -> Option<PathBuf> {
        (self.workspace_root)(workspace)
    }

    pub fn image_requests(&self, workspace: &WorkspaceKey) -> Option<Arc<Requests>> {
        (self.image_requests)(workspace)
    }

    pub fn file_editor(&self, workspace: &WorkspaceKey) -> Option<Editor> {
        (self.file_editor)(workspace)
    }

    pub fn can_place_file(&self, leaf: LeafId, file: &WorkspaceFileId) -> bool {
        (self.can_place_file)(leaf, file)
    }

    pub fn existing_file_owner(
        &self,
        workspace: &WorkspaceKey,
        file: &WorkspaceFileId,
    ) -> Option<LeafId> {
        (self.existing_file_owner)(workspace, file)
    }

    pub fn publish_file_placement(
        &self,
        target: LeafId,
        file: &WorkspaceFileId,
        restoring: bool,
    ) -> bool {
        (self.publish_file_placement)(target, file, restoring)
    }

    pub fn report_file_error(&self, error: String) {
        (self.report_file_error)(error)
    }

    pub fn create_blocked(&self) -> bool {
        (self.create_blocked)()
    }

    pub fn can_restore_focus(&self) -> bool {
        (self.can_restore_focus)()
    }

    pub fn connection_available(&self) -> bool {
        (self.connection_available)()
    }

    pub fn create_observation(&self) -> Observation {
        (self.create_observation)()
    }

    pub fn prepare_file_directory(
        &self,
        capture: FileCreateCapture,
        parent: String,
    ) -> Result<RootTicket, BackendError> {
        (self.prepare_file_directory)(capture, parent)
    }

    pub fn scope_is_current(&self, scope: &FilesScope) -> bool {
        (self.scope_is_current)(scope)
    }

    pub fn refresh_files(&self, intent: FilesIntent) {
        (self.refresh_files)(intent)
    }

    pub fn mutation_observation(&self) -> MutationObservation {
        (self.mutation_observation)()
    }

    pub fn start_file_mutation(
        &self,
        target: MutationTarget,
        operation: TreeMutation,
    ) -> Result<tokio::task::JoinHandle<Result<(), FileOperationError>>, FileOperationError> {
        (self.start_file_mutation)(target, operation)
    }
}

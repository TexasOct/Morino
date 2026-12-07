//! Workspace window plugin bridging Files publications and editor lifecycle.

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_plugin::api::workspace_window::{PublishPhase, WorkspaceWindowPlugin};

use super::{FilesHandle, FilesPublication};
use crate::{browser::FilesView, runtime::FilesWorkspaceOwner, window::FilesWindowState};

pub trait FilesPluginHost<M: 'static> {
    type Owner: FilesWorkspaceOwner;

    fn files_state(&self) -> &FilesWindowState;
    fn files_connection_present(&self) -> bool;
    fn files_handle(&self) -> Option<&FilesHandle<Self::Owner>>;
    fn published_model(&self) -> Signal<M>;
    fn request(model: &M) -> u64;
    fn selected_workspace(model: &M) -> Option<&WorkspaceKey>;
    fn files_view(model: &M) -> &FilesView;
    fn active_file(model: &M) -> Option<&WorkspaceFileId>;
    fn files_composing(model: &M) -> bool;
    fn set_active_file(model: &mut M, active_file: Option<WorkspaceFileId>);
    fn set_files_composing(model: &mut M, composing: bool);
    fn apply_files_snapshot(model: &mut M, publication: FilesPublication);
    fn apply_files_frame(model: &mut M, publication: FilesPublication);
    fn apply_files_window_state(
        model: &mut M,
        active_file: Option<WorkspaceFileId>,
        composing: bool,
    );
    fn poll_file_name(&self);
    fn poll_file_navigation(&self);
}

pub struct FilesPlugin;

fn compute_active_file<H: FilesPluginHost<M>, M: 'static>(
    model: &M,
    files: Option<&FilesHandle<H::Owner>>,
) -> Option<WorkspaceFileId> {
    let workspace = H::selected_workspace(model)?;
    let scope = H::files_view(model).scope.as_ref()?;
    if &scope.workspace != workspace || scope.request != H::request(model) {
        return None;
    }
    files?.editor(workspace)?.active_file(scope)
}

impl<H: FilesPluginHost<M>, M: Clone + 'static> WorkspaceWindowPlugin<H, M> for FilesPlugin {
    fn on_snapshot(&self, host: &H, model: &mut M) {
        if !host.files_connection_present() {
            return;
        }
        let files = host.files_handle();
        let active = compute_active_file::<H, M>(model, files);
        H::set_active_file(model, active);
        if let Some(files) = files {
            let _ = files.try_take();
            let pub_files = files.snapshot();
            if pub_files.scope.request == 0 || pub_files.scope.request == H::request(model) {
                H::apply_files_snapshot(model, pub_files.value);
            }
        }
    }

    fn on_publish(&self, host: &H, model: &mut M, phase: PublishPhase) {
        if phase == PublishPhase::Before {
            // Only the file editor can change Files Tree's composition state.
            H::set_files_composing(model, host.files_state().composing.get_untracked());
        }
    }

    fn on_frame(&self, host: &H, accepted_snapshot: bool) {
        if !host.files_connection_present() {
            return;
        }
        let model = host.published_model();
        let files_handle = host.files_handle();
        if !accepted_snapshot
            && let Some(files) = files_handle
            && let Some(scoped) = files.try_take()
        {
            let current_request = model.with_untracked(H::request);
            if scoped.scope.request == 0 || scoped.scope.request == current_request {
                model.update(|m| H::apply_files_frame(m, scoped.value));
            }
        }
        host.poll_file_name();
        host.poll_file_navigation();
        let active = model.with_untracked(|m| compute_active_file::<H, M>(m, files_handle));
        let composing = host.files_state().composing.get_untracked();
        if model.with_untracked(|m| {
            H::active_file(m) != active.as_ref() || H::files_composing(m) != composing
        }) {
            model.update(|m| H::apply_files_window_state(m, active, composing));
        }
    }
}

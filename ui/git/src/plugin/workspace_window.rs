//! Workspace window plugin bridging Git publications into the host window model.

use nsh_core::prelude::*;
use octarium_ui_plugin::api::workspace_window::WorkspaceWindowPlugin;

use super::{GitHandle, GitPublication};

pub trait GitWindowHost<M: 'static> {
    fn git_connection_present(&self) -> bool;
    fn git_handle(&self) -> Option<&GitHandle>;
    fn published_model(&self) -> Signal<M>;
    fn request(model: &M) -> u64;
    fn apply_git_snapshot(model: &mut M, publication: GitPublication);
    fn apply_git_frame(model: &mut M, publication: GitPublication, accept_view: bool);
}

pub struct GitPlugin;

impl<H: GitWindowHost<M>, M: Clone + 'static> WorkspaceWindowPlugin<H, M> for GitPlugin {
    fn id(&self) -> &'static str {
        "git"
    }

    fn on_snapshot(&self, host: &H, model: &mut M) {
        if !host.git_connection_present() {
            return;
        }
        if let Some(git) = host.git_handle() {
            let _ = git.try_take();
            let pub_git = git.snapshot();
            H::apply_git_snapshot(model, pub_git);
        }
    }

    fn on_frame(&self, host: &H, accepted_snapshot: bool) {
        if !host.git_connection_present() {
            return;
        }
        if !accepted_snapshot
            && let Some(git) = host.git_handle()
            && let Some(scoped) = git.try_take()
        {
            let model = host.published_model();
            let current_request = model.with_untracked(H::request);
            let accept_view = scoped.scope.request == 0 || scoped.scope.request == current_request;
            model.update(|m| H::apply_git_frame(m, scoped.value, accept_view));
        }
    }
}

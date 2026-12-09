//! Workspace window plugin bridging Git publications into the window's store.

use octarium_ui_plugin::{
    api::workspace_window::{HostFacts, WorkspaceWindowPlugin},
    slot::{StoreSlotFactory, StoreSlots},
};

use super::GitHandle;
use crate::store::{self, GitSlotFactory};

/// The window facts and the store table the Git plugin needs.
///
/// Git keeps no field on the client's model: it writes its own store, which the
/// window created from [`GitWindowHost::git_stores`].
pub trait GitWindowHost {
    fn git_connection_present(&self) -> bool;
    fn git_handle(&self) -> Option<&GitHandle>;
    /// The window's opaque store table; Git finds its own slot inside it.
    fn git_stores(&self) -> &StoreSlots;
}

pub struct GitPlugin;

impl<H: GitWindowHost, M: Clone + 'static> WorkspaceWindowPlugin<H, M> for GitPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(GitSlotFactory)]
    }

    fn on_snapshot(&self, host: &H, _model: &mut M, _facts: &HostFacts<'_>) {
        if !host.git_connection_present() {
            return;
        }
        let Some(git) = host.git_handle() else {
            return;
        };
        let _ = git.try_take();
        let publication = git.snapshot();
        if let Some(slot) = store::slot(host.git_stores()) {
            slot.write(|store| store.apply_snapshot(publication));
        }
    }

    fn on_frame(&self, host: &H, facts: &HostFacts<'_>) {
        if !host.git_connection_present() {
            return;
        }
        if !facts.accepted_snapshot
            && let Some(git) = host.git_handle()
            && let Some(scoped) = git.try_take()
            && let Some(slot) = store::slot(host.git_stores())
        {
            let accept_view = scoped.scope.request == 0 || scoped.scope.request == facts.request;
            slot.write(|store| store.apply_frame(scoped.value, accept_view));
        }
    }
}

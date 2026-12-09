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
/// window's store table holds.
/// The handle table the frame driver passed, when it is ours.
fn handle_table(
    features: &dyn std::any::Any,
) -> Option<&octarium_ui_runtime::feature::FeatureHandles> {
    features.downcast_ref::<octarium_ui_runtime::feature::FeatureHandles>()
}

pub trait GitWindowHost {
    fn git_connection_present(&self) -> bool;
}

pub struct GitPlugin;

impl<H: GitWindowHost> WorkspaceWindowPlugin<H> for GitPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(GitSlotFactory)]
    }

    fn on_snapshot(
        &self,
        host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        _facts: &HostFacts<'_>,
    ) {
        if !host.git_connection_present() {
            return;
        }
        let Some(git) = handle_table(features).and_then(|table| table.get::<GitHandle>()) else {
            return;
        };
        let _ = git.try_take();
        let publication = git.snapshot();
        if let Some(slot) = store::slot(stores) {
            slot.write(|store| store.apply_snapshot(publication));
        }
    }

    fn on_frame(
        &self,
        host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        facts: &HostFacts<'_>,
    ) {
        if !host.git_connection_present() {
            return;
        }
        if !facts.accepted_snapshot
            && let Some(git) = handle_table(features).and_then(|table| table.get::<GitHandle>())
            && let Some(scoped) = git.try_take()
            && let Some(slot) = store::slot(stores)
        {
            let accept_view = scoped.scope.request == 0 || scoped.scope.request == facts.request;
            slot.write(|store| store.apply_frame(scoped.value, accept_view));
        }
    }
}

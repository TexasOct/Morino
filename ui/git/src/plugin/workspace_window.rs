//! Workspace window plugin bridging Git publications into the window's store.

use octarium_ui_plugin::{
    api::workspace_window::{FrameServices, HostFacts, WorkspaceWindowPlugin},
    slot::StoreSlotFactory,
};
use octarium_ui_runtime::feature::FeatureHandles;

use super::GitHandle;
use crate::store::{self, GitSlotFactory};

pub struct GitPlugin;

/// Git needs no window: a published view arrives through its runtime handle and
/// is written to its own store. The handle's presence is the connection check.
impl<H> WorkspaceWindowPlugin<H> for GitPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(GitSlotFactory)]
    }

    fn on_snapshot(&self, _cx: &H, services: &FrameServices<'_>, _facts: &HostFacts<'_>) {
        let Some(git) = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<GitHandle>())
        else {
            return;
        };
        let _ = git.try_take();
        let publication = git.snapshot();
        if let Some(slot) = store::slot(services.stores) {
            slot.write(|store| store.apply_snapshot(publication));
        }
    }

    fn on_frame(&self, _cx: &H, services: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
        if !facts.accepted_snapshot
            && let Some(git) = services
                .table::<FeatureHandles>()
                .and_then(|table| table.get::<GitHandle>())
            && let Some(scoped) = git.try_take()
            && let Some(slot) = store::slot(services.stores)
        {
            let accept_view = scoped.scope.request == 0 || scoped.scope.request == facts.request;
            slot.write(|store| store.apply_frame(scoped.value, accept_view));
        }
        false
    }
}

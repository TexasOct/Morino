//! The Sessions plugin's contribution to a workspace window.
//!
//! Sessions shares the leaf set, the selection revision and the publish phase
//! with the window, so its frame loop runs in the client's window driver rather
//! than behind a host trait. What is left here is the store the window renders
//! from, which the window creates under its own owner.

use octarium_ui_plugin::{
    api::workspace_window::{FrameServices, HostFacts, WorkspaceWindowPlugin},
    slot::StoreSlotFactory,
};
use octarium_ui_runtime::feature::FeatureHandles;

use super::SessionsHandle;
use crate::store::{self, SessionsSlotFactory};

pub struct SessionsPlugin;

/// Sessions needs no window hook. Its frame work is the window's own: the
/// publication loop reconciles leaf selection, composer hosts and the creation
/// acknowledgements, all of which live behind the window's business driver.
/// The plugin still owns the store slot the window renders from.
impl<H> WorkspaceWindowPlugin<H> for SessionsPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(SessionsSlotFactory)]
    }

    /// Write the accepted worker snapshot, which is authoritative: it may
    /// replace what the previous publication left, including its diagnostic.
    fn on_snapshot(&self, _cx: &H, services: &FrameServices<'_>, facts: &HostFacts<'_>) {
        let Some(sessions) = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<SessionsHandle>())
        else {
            return;
        };
        let publication = sessions.take_for_snapshot();
        let accepted = publication.scope.request == 0 || publication.scope.request == facts.request;
        if let (true, Some(slot)) = (accepted, store::slot(services.stores)) {
            slot.write(|store| store.apply(publication.value, true));
        }
    }

    /// Write this frame's scoped publication, and report whether it landed.
    ///
    /// Only the store is the plugin's; the window acts on the answer.
    fn on_frame(&self, _cx: &H, services: &FrameServices<'_>, facts: &HostFacts<'_>) -> bool {
        if facts.accepted_snapshot {
            return false;
        }
        let Some(sessions) = services
            .table::<FeatureHandles>()
            .and_then(|table| table.get::<SessionsHandle>())
        else {
            return false;
        };
        let Some(scoped) = sessions.try_take() else {
            return false;
        };
        if scoped.scope.request != 0 && scoped.scope.request != facts.request {
            return false;
        }
        let Some(slot) = store::slot(services.stores) else {
            return false;
        };
        slot.write(|store| store.apply(scoped.value, false));
        true
    }
}

//! Workspace window plugin bridging Sessions publications and composer lifecycle.

use octarium_ui_plugin::{
    api::workspace_window::{FramePhase, HostFacts, WorkspaceWindowPlugin},
    slot::{StoreSlotFactory, StoreSlots},
};

use super::SessionsHandle;
use crate::{
    controller::CreatedSession,
    store::{self, SessionsSlotFactory},
    window::SessionsWindowState,
};

/// The window facts and the store table the Sessions plugin needs.
///
/// Sessions keeps no field on the client's model: it writes its own store,
/// which the window's store table holds.
/// The handle table the frame driver passed, when it is ours.
fn handle_table(
    features: &dyn std::any::Any,
) -> Option<&octarium_ui_runtime::feature::FeatureHandles> {
    features.downcast_ref::<octarium_ui_runtime::feature::FeatureHandles>()
}

pub trait SessionsWindowHost: 'static {
    fn sessions_state(&self) -> &SessionsWindowState;
    fn sessions_connection_present(&self) -> bool;
    fn on_model_published(&self);
    fn reconcile_composers(&self);
    fn apply_session_selection(&self);
    fn dispatch_created_sessions(&self, created: Vec<CreatedSession>);
    fn poll_creation(&self);
    fn drain_composer_acknowledgements(&self);
}

pub struct SessionsPlugin;

impl<H: SessionsWindowHost> WorkspaceWindowPlugin<H> for SessionsPlugin {
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        vec![Box::new(SessionsSlotFactory)]
    }

    fn on_pre_frame(&self, host: &H, _stores: &StoreSlots, _features: &dyn std::any::Any) {
        host.reconcile_composers();
    }

    fn on_before_snapshot(&self, host: &H, _stores: &StoreSlots, _features: &dyn std::any::Any) {
        host.sessions_state().submit_composers();
    }

    fn on_snapshot(
        &self,
        _host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        facts: &HostFacts<'_>,
    ) {
        let Some(sessions) = handle_table(features).and_then(|table| table.get::<SessionsHandle>())
        else {
            return;
        };
        let publication = sessions.take_for_snapshot();
        let accepted = publication.scope.request == 0 || publication.scope.request == facts.request;
        if let (true, Some(slot)) = (accepted, store::slot(stores)) {
            // An accepted worker snapshot is authoritative: it may replace what
            // the previous publication left, including its diagnostic.
            slot.write(|store| store.apply(publication.value, true));
        }
    }

    fn on_publish(
        &self,
        host: &H,
        stores: &StoreSlots,
        _features: &dyn std::any::Any,
        phase: FramePhase,
    ) {
        if phase == FramePhase::PublishAfter {
            host.reconcile_composers();
            let watermarks = store::watermarks(stores);
            host.sessions_state().observe_composers(watermarks);
            host.apply_session_selection();
        }
    }

    fn on_frame(
        &self,
        host: &H,
        stores: &StoreSlots,
        features: &dyn std::any::Any,
        facts: &HostFacts<'_>,
    ) {
        if !host.sessions_connection_present() {
            return;
        }
        let sessions = handle_table(features).and_then(|table| table.get::<SessionsHandle>());
        if !facts.accepted_snapshot
            && let Some(scoped) = sessions.and_then(SessionsHandle::try_take)
            && (scoped.scope.request == 0 || scoped.scope.request == facts.request)
            && let Some(slot) = store::slot(stores)
        {
            slot.write(|store| store.apply(scoped.value, false));
            host.on_model_published();
        }
        // Outcomes and editor acknowledgements can arrive even if the frame's
        // workspace publication was rejected.
        let created = sessions
            .map(|sessions| sessions.mailbox().take_created())
            .unwrap_or_default();
        host.dispatch_created_sessions(created);
        host.poll_creation();
        host.drain_composer_acknowledgements();
        host.reconcile_composers();
    }

    fn on_cleanup(&self, host: &H, _stores: &StoreSlots, _features: &dyn std::any::Any) {
        host.sessions_state().cleanup_composers();
    }
}

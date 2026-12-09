//! Workspace window frame, snapshot, and cleanup callbacks.
//!
//! A plugin owns no window reactivity. It writes its feature store, which the
//! client created under its own owner, and returns window actions as values.

use crate::slot::StoreSlotFactory;

/// Phase for [`WorkspaceWindowPlugin::on_publish`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishPhase {
    Before,
    After,
}

pub trait WorkspaceWindowPlugin<C, S> {
    fn id(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    /// Feature stores this plugin renders from. The client creates each one
    /// under the window's owner before the first callback.
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        Vec::new()
    }

    fn on_pre_frame(&self, _cx: &C) {}

    fn on_before_snapshot(&self, _cx: &C) {}

    fn on_snapshot(&self, _cx: &C, _snapshot: &mut S) {}

    fn on_publish(&self, _cx: &C, _model: &mut S, _phase: PublishPhase) {}

    fn on_frame(&self, _cx: &C, _accepted_snapshot: bool) {}

    fn on_cleanup(&self, _cx: &C) {}
}

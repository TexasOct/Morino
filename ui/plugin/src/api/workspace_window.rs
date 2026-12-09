//! Workspace window frame, snapshot, and cleanup callbacks.
//!
//! A plugin owns no window reactivity. It writes its feature store, which the
//! client created under its own owner, and reads one frame's host facts
//! instead of reaching into the client's model.

use octarium_api::{ServiceId, WorkspaceKey};

use crate::slot::StoreSlotFactory;

/// Phase for [`WorkspaceWindowPlugin::on_publish`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishPhase {
    Before,
    After,
}

/// The observation identity and connection facts one frame is driven for.
///
/// The window owns these; a plugin reads them here rather than through the
/// window model, so closing ownership, drag scope and navigation blocking all
/// keep answering from the same source.
#[derive(Clone, Copy, Debug)]
pub struct HostFacts<'a> {
    pub request: u64,
    pub service: Option<&'a ServiceId>,
    pub selected: Option<&'a WorkspaceKey>,
    pub connected: bool,
    pub observing: bool,
    /// The worker snapshot for this frame was accepted and published.
    pub accepted_snapshot: bool,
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

    fn on_snapshot(&self, _cx: &C, _snapshot: &mut S, _facts: &HostFacts<'_>) {}

    fn on_publish(&self, _cx: &C, _model: &mut S, _phase: PublishPhase) {}

    fn on_frame(&self, _cx: &C, _facts: &HostFacts<'_>) {}

    fn on_cleanup(&self, _cx: &C) {}
}

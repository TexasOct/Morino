//! Workspace window frame, snapshot, and cleanup callbacks.
//!
//! A plugin owns no window reactivity. It writes its feature store, which the
//! client created under its own owner, and reads one frame's host facts
//! instead of reaching into the client's model.

pub use octarium_ui_plugin_wire::{FramePhase, HostFacts};

use crate::slot::{StoreSlotFactory, StoreSlots};

/// One built-in window plugin.
///
/// The only thing a plugin receives besides the window itself is the frame's
/// [`HostFacts`]; feature data lives in the plugin's own store, so there is no
/// model type parameter here to write through.
pub trait WorkspaceWindowPlugin<C> {
    fn id(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    /// Feature stores this plugin renders from. The client creates each one
    /// under the window's owner before the first callback.
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        Vec::new()
    }

    fn on_pre_frame(&self, _cx: &C, _stores: &StoreSlots, _features: &dyn std::any::Any) {}

    fn on_before_snapshot(&self, _cx: &C, _stores: &StoreSlots, _features: &dyn std::any::Any) {}

    fn on_snapshot(
        &self,
        _cx: &C,
        _stores: &StoreSlots,
        _features: &dyn std::any::Any,
        _facts: &HostFacts<'_>,
    ) {
    }

    /// Called around the accepted model's publication. Only
    /// [`FramePhase::PublishBefore`] and [`FramePhase::PublishAfter`] arrive here.
    fn on_publish(
        &self,
        _cx: &C,
        _stores: &StoreSlots,
        _features: &dyn std::any::Any,
        _phase: FramePhase,
    ) {
    }

    fn on_frame(
        &self,
        _cx: &C,
        _stores: &StoreSlots,
        _features: &dyn std::any::Any,
        _facts: &HostFacts<'_>,
    ) {
    }

    fn on_cleanup(&self, _cx: &C, _stores: &StoreSlots, _features: &dyn std::any::Any) {}
}

//! Workspace window frame, snapshot, and cleanup callbacks.
//!
//! A plugin owns no window reactivity. It writes its feature store, which the
//! client created under its own owner, and reads one frame's [`FrameServices`]
//! and [`HostFacts`] instead of reaching into the client's model.

use std::any::Any;

pub use octarium_ui_plugin_wire::{FramePhase, HostFacts};

use crate::slot::{StoreSlotFactory, StoreSlots};

/// Window facts a feature may read, as owned data.
///
/// A feature never holds the window's own tables: whatever it needs from the
/// window is written here once per frame by the window that owns it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowFacts {
    /// The file editor is composing, so the tree must not rebuild under it.
    pub files_composing: bool,
}

/// What a plugin may read while the window calls it for a frame.
///
/// Every table here belongs to the plugin or to the window it was registered
/// with; none of them is the window itself. A plugin asks for the one type it
/// owns and ignores the rest.
pub struct FrameServices<'a> {
    /// The window's store table. A plugin finds its own slot inside it.
    pub stores: &'a StoreSlots,
    /// The runtime handle table, downcast with [`FrameServices::table`].
    pub features: &'a dyn Any,
    /// What the window keeps that a feature may read this frame.
    pub facts: &'a WindowFacts,
}

impl FrameServices<'_> {
    /// The table `T` this frame carries, when the driver supplied it.
    ///
    /// The runtime handle table is named by a type in `octarium-ui-runtime`,
    /// which depends on this crate, so the tables are passed by value and
    /// downcast here rather than through a named field.
    pub fn table<T: Any>(&self) -> Option<&T> {
        self.features.downcast_ref::<T>()
    }
}

/// One built-in window plugin.
///
/// A plugin is told which stage it is in, its own tables and one frame's
/// [`HostFacts`]. Feature data lives in the plugin's own store, so there is no
/// model type parameter here to write through.
pub trait WorkspaceWindowPlugin {
    /// Feature stores this plugin renders from. The client creates each one
    /// under the window's owner before the first callback.
    fn store_factories(&self) -> Vec<Box<dyn StoreSlotFactory>> {
        Vec::new()
    }

    fn on_pre_frame(&self, _services: &FrameServices<'_>) {}

    fn on_before_snapshot(&self, _services: &FrameServices<'_>) {}

    fn on_snapshot(&self, _services: &FrameServices<'_>, _facts: &HostFacts<'_>) {}

    /// Called around the accepted model's publication. Only
    /// [`FramePhase::PublishBefore`] and [`FramePhase::PublishAfter`] arrive here.
    fn on_publish(&self, _services: &FrameServices<'_>, _phase: FramePhase) {}

    /// Write this frame's feature data.
    ///
    /// The answer says whether a scoped publication reached the plugin's store,
    /// so the window can run the work that follows a publication without
    /// knowing which feature produced it.
    fn on_frame(&self, _services: &FrameServices<'_>, _facts: &HostFacts<'_>) -> bool {
        false
    }

    fn on_cleanup(&self, _services: &FrameServices<'_>) {}
}

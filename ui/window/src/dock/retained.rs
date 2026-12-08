//! Window-scoped content mounted in the flat Dock layer.
use nsh_core::prelude::*;

/// The content side of a Dock tab kind. Its window adapter supplies placement
/// and focus; the kind owns the keyed rows and decides when to release them.
///
/// Hiding or moving a row only changes its projection. The kind can keep a
/// row alive after it loses placement (for example while IME is composing).
/// Dropping the row from the kind's keyed source runs its mount cleanup.
pub trait RetainedContent {
    type Reclaim<'a>;

    /// Decide whether a retirement candidate may be removed from its source.
    fn can_reclaim(candidate: Self::Reclaim<'_>) -> bool;

    /// Mount this kind's bodies as peers of the pane cards and Dock overlays.
    fn mount(self) -> AnyElement;
}

/// One retained layer the window can mount without naming its feature.
///
/// The blanket implementation below lifts every [`RetainedContent`] into the
/// object-safe shape the registry stores, so a feature crate only implements
/// `RetainedContent` once.
pub trait DockLayer {
    fn mount_layer(self: Box<Self>) -> AnyElement;
}

impl<T: RetainedContent + 'static> DockLayer for T {
    fn mount_layer(self: Box<Self>) -> AnyElement {
        (*self).mount()
    }
}

/// The window's retained layers, in registration order.
#[derive(Default)]
pub struct DockLayers {
    layers: Vec<Box<dyn DockLayer>>,
}

impl DockLayers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one feature's retained layer. Mounting follows call order.
    pub fn register<T: RetainedContent + 'static>(&mut self, layer: T) -> &mut Self {
        self.layers.push(Box::new(layer));
        self
    }

    /// Append every registered layer, in order, to the flat Dock.
    pub fn mount(self, dock: View) -> View {
        self.layers
            .into_iter()
            .fold(dock, |dock, layer| dock.child(layer.mount_layer()))
    }
}

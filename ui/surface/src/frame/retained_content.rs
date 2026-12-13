//! Window-scoped retained content mounted in the flat layer.
//!
//! A feature owns its native bodies; the surface only knows that a layer can
//! be mounted and whether a retirement candidate may be reclaimed.

use nsh_core::prelude::*;

/// The content side of one retained panel.
///
/// Hiding or moving a body only changes its projection. A feature can keep a
/// body alive after it loses placement (for example while IME is composing);
/// dropping it from the feature's keyed source runs its mount cleanup.
pub trait RetainedContent {
    type Reclaim<'a>;

    /// Decide whether a retirement candidate may be removed from its source.
    fn can_reclaim(candidate: Self::Reclaim<'_>) -> bool;

    /// Mount this body as a peer of the pane cards and overlays.
    fn mount(self) -> AnyElement;
}

/// Object-safe shape the layer list stores.
pub trait RetainedLayerBody {
    fn mount_layer(self: Box<Self>) -> AnyElement;
}

impl<T: RetainedContent + 'static> RetainedLayerBody for T {
    fn mount_layer(self: Box<Self>) -> AnyElement {
        (*self).mount()
    }
}

/// The frame's retained layers, in registration order.
#[derive(Default)]
pub struct RetainedLayers {
    layers: Vec<Box<dyn RetainedLayerBody>>,
}

impl RetainedLayers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one feature's retained layer. Mounting follows call order.
    pub fn register<T: RetainedContent + 'static>(&mut self, layer: T) -> &mut Self {
        self.layers.push(Box::new(layer));
        self
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Append every registered layer, in order, to `container`.
    pub fn mount(self, container: View) -> View {
        self.layers.into_iter().fold(container, |container, layer| {
            container.child(layer.mount_layer())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::prelude::*;

    use super::{RetainedContent, RetainedLayers};

    struct Layer {
        log: Rc<RefCell<Vec<&'static str>>>,
        name: &'static str,
    }

    impl RetainedContent for Layer {
        type Reclaim<'a> = bool;

        fn can_reclaim(candidate: bool) -> bool {
            candidate
        }

        fn mount(self) -> AnyElement {
            self.log.borrow_mut().push(self.name);
            view().into_element()
        }
    }

    #[test]
    fn layers_mount_in_registration_order_and_reclaim_is_theirs() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut layers = RetainedLayers::new();
        layers
            .register(Layer {
                log: log.clone(),
                name: "first",
            })
            .register(Layer {
                log: log.clone(),
                name: "second",
            });
        assert_eq!(layers.len(), 2);
        let _container = layers.mount(view());
        assert_eq!(*log.borrow(), ["first", "second"]);
        assert!(<Layer as RetainedContent>::can_reclaim(true));
        assert!(!<Layer as RetainedContent>::can_reclaim(false));
    }
}

//! Mounting native bodies by opaque id.
//!
//! A feature registers a body factory under a name it owns; the platform
//! mounts whatever is registered. The surface never learns what a body is, and
//! the client never implements a feature-specific port.

use std::{any::Any, cell::RefCell, collections::BTreeMap, rc::Rc};

use nsh_core::prelude::{AnyElement, Memo};

use crate::plugin::InstanceKey;

/// Facts a native body reads from the frame.
#[derive(Clone)]
pub struct NativeBodyCx {
    /// Stable identity of the mounted instance.
    pub key: InstanceKey,
    /// Exact rectangle in the frame, when visible.
    pub bounds: Memo<Option<[f32; 4]>>,
    /// Whether the tab is selected and its leaf is visible.
    pub visible: Memo<bool>,
    /// Native clip rect, equal to the visible bounds.
    pub clip: Memo<Option<[f32; 4]>>,
}

type Factory = Rc<dyn Fn(NativeBodyCx) -> AnyElement>;
type ClipGuard = Rc<dyn Fn() -> Box<dyn Any>>;

/// The frame's registry of native body factories and its clip guard.
#[derive(Clone, Default)]
pub struct NativeHost {
    bodies: Rc<RefCell<BTreeMap<&'static str, Factory>>>,
    clip_guard: Rc<RefCell<Option<ClipGuard>>>,
}

impl NativeHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one body factory. Returns whether it replaced an earlier one.
    pub fn register(
        &self,
        id: &'static str,
        factory: impl Fn(NativeBodyCx) -> AnyElement + 'static,
    ) -> bool {
        self.bodies
            .borrow_mut()
            .insert(id, Rc::new(factory))
            .is_some()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.bodies.borrow().contains_key(id)
    }

    /// Every registered id, in stable order.
    pub fn ids(&self) -> Vec<&'static str> {
        self.bodies.borrow().keys().copied().collect()
    }

    /// Build one body, or `None` when the id is not registered.
    pub fn mount(&self, id: &str, cx: NativeBodyCx) -> Option<AnyElement> {
        let factory = self.bodies.borrow().get(id).cloned()?;
        Some(factory(cx))
    }

    /// Withdraw one factory.
    pub fn remove(&self, id: &str) -> bool {
        self.bodies.borrow_mut().remove(id).is_some()
    }

    /// Install the platform's native clip guard. A native body holds the
    /// returned guard for as long as it paints.
    pub fn set_clip_guard(&self, guard: impl Fn() -> Box<dyn Any> + 'static) -> bool {
        self.clip_guard
            .borrow_mut()
            .replace(Rc::new(guard))
            .is_some()
    }

    /// Enter the native clip, when the platform installed one.
    pub fn clip_guard(&self) -> Option<Box<dyn Any>> {
        let guard = self.clip_guard.borrow().clone()?;
        Some(guard())
    }

    pub fn len(&self) -> usize {
        self.bodies.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.bodies.borrow().is_empty()
    }
}

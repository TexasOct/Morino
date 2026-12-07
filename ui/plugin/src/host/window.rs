//! Single-threaded window plugin typed handles.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
};

#[derive(Default)]
pub struct WindowFeatureHandles {
    handles: HashMap<TypeId, Box<dyn Any>>,
}

impl WindowFeatureHandles {
    pub fn insert<H: 'static>(&mut self, handle: H) {
        self.handles.insert(TypeId::of::<H>(), Box::new(handle));
    }

    pub fn get<H: 'static>(&self) -> Option<&H> {
        self.handles
            .get(&TypeId::of::<H>())
            .and_then(|boxed| boxed.downcast_ref::<H>())
    }

    pub fn get_mut<H: 'static>(&mut self) -> Option<&mut H> {
        self.handles
            .get_mut(&TypeId::of::<H>())
            .and_then(|boxed| boxed.downcast_mut::<H>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_store_and_mutate_typed_values() {
        let mut handles = WindowFeatureHandles::default();
        handles.insert(42_u32);
        assert_eq!(handles.get::<u32>(), Some(&42));
        *handles.get_mut::<u32>().unwrap() = 7;
        assert_eq!(handles.get::<u32>(), Some(&7));
    }
}

//! Shared Terminal bindings retained by the native and worker registrations.
use std::sync::{Arc, Mutex, atomic::AtomicU64};

use octarium_api::WorkspaceKey;

use super::{Admission, Binding, BindingOwner, Registry};

pub struct Retained<O>(Arc<State<O>>);

struct State<O> {
    slot: Mutex<Option<Binding<Arc<O>>>>,
    registry: Mutex<Registry<Arc<O>>>,
}

impl<O> Default for Retained<O> {
    fn default() -> Self {
        Self(Arc::new(State {
            slot: Mutex::default(),
            registry: Mutex::default(),
        }))
    }
}

impl<O> Clone for Retained<O> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<O: BindingOwner> Retained<O> {
    pub fn admission<'a>(&'a self, request: &'a AtomicU64) -> Admission<'a, O> {
        Admission::new(request, &self.0.slot, &self.0.registry)
    }

    pub fn park_current(&self) {
        if let Ok(mut slot) = self.0.slot.lock()
            && let Some(binding) = slot.take()
        {
            binding.controller.set_display_active(false);
        }
    }

    pub fn wake_current(&self) {
        if let Ok(slot) = self.0.slot.lock()
            && let Some(binding) = slot.as_ref()
        {
            binding.controller.wake_observation();
        }
    }

    pub fn clear_current(&self) -> Result<(), &'static str> {
        self.0
            .registry
            .lock()
            .map_err(|_| "Terminal registry unavailable")?
            .clear_current();
        Ok(())
    }

    pub fn withdraw_current(&self, workspace: &WorkspaceKey) {
        if let Ok(mut registry) = self.0.registry.lock() {
            registry.withdraw_current(workspace);
        }
    }

    #[cfg(feature = "test-support")]
    pub fn has_current_authority_for_test(&self, workspace: &WorkspaceKey) -> bool {
        let indexed = self.0.registry.lock().unwrap().current(workspace).is_some();
        indexed || self.0.slot.lock().unwrap().is_some()
    }
}

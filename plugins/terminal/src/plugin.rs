//! Terminal runtime and window plugin installation, handle, and lifecycle callbacks.
//!
//! [`build`] creates the worker half ([`TerminalFeature`]) and the UI handle
//! that shares its retained registry. The window half is
//! [`crate::kernel::plugin`], built on the window plugin kernel.

use std::sync::{Arc, atomic::AtomicBool};

use octarium_ui_core::runtime::worker::RuntimeEnv;

use crate::binding::{BindingOwner, Retained};

mod handle;
mod runtime;

#[cfg(test)]
mod tests;

pub use self::{handle::TerminalHandle, runtime::TerminalFeature};

/// Build the Terminal worker and the UI handle that share one retained registry.
pub fn build<O: BindingOwner + Send + Sync + 'static>(
    env: &RuntimeEnv,
) -> (TerminalHandle<O>, TerminalFeature<O>) {
    let retained = Retained::<O>::default();
    let handle = TerminalHandle {
        retained: retained.clone(),
        request: env.request.clone(),
    };
    let feature = TerminalFeature {
        retained,
        request: env.request.clone(),
        live_dirty: Arc::new(AtomicBool::new(false)),
    };
    (handle, feature)
}

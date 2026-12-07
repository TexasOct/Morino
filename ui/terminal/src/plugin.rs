//! Terminal runtime and window plugin installation, handle, and lifecycle callbacks.

use octarium_ui_plugin::api::runtime::{FeatureRuntime, RuntimeEnv};

use crate::binding::{BindingOwner, Retained};

mod handle;
mod runtime;

#[cfg(test)]
mod tests;

pub use self::handle::TerminalHandle;

pub fn install<O: BindingOwner + Send + Sync + 'static>(
    env: &RuntimeEnv,
) -> (TerminalHandle<O>, Box<dyn FeatureRuntime>) {
    let retained = Retained::<O>::default();
    let handle = TerminalHandle {
        retained: retained.clone(),
        request: env.request.clone(),
    };
    let feature = Box::new(runtime::TerminalFeature { retained });
    (handle, feature)
}

//! Terminal runtime and window plugin installation, handle, and lifecycle callbacks.

use octarium_ui_plugin::{
    api::runtime::{FeatureRuntime, RuntimeEnv},
    plugin::Plugin,
};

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

pub fn plugin<O: BindingOwner + Send + Sync + 'static>(
    env: Option<&RuntimeEnv>,
) -> Plugin<TerminalHandle<O>> {
    let (handle, feature) = env.map(install::<O>).unzip();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let kinds = vec![crate::view::KIND_ID];
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let kinds = Vec::new();
    let manifest = octarium_ui_plugin_wire::PluginManifest::builtin("octarium.terminal", kinds);
    Plugin {
        extra_handles: Vec::new(),
        feature,
        gate: None,
        window: None,
        manifest,
        handle,
    }
}

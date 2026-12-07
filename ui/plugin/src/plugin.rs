//! Single plugin registration entry point across runtime, gate, window, and kinds.

use std::any::Any;

use crate::{
    api::{
        runtime::{FeatureRuntime, RequestGate},
        workspace_window::WorkspaceWindowPlugin,
    },
    host::{
        runtime::{FeatureHandles, FeatureRegistry},
        workspace_window::WorkspaceWindowMount,
    },
};

/// Everything one built-in plugin contributes to the runtime worker and window host.
pub struct Plugin<C, S, H> {
    pub feature: Option<Box<dyn FeatureRuntime>>,
    pub gate: Option<Box<dyn RequestGate>>,
    pub window: Option<Box<dyn WorkspaceWindowPlugin<C, S>>>,
    pub kinds: &'static [&'static str],
    pub handle: Option<H>,
}

type HandleInsert = Box<dyn FnOnce(&mut FeatureHandles)>;

/// Type-erased registration record produced from [`Plugin`] via [`registration`].
pub struct Registration<C, S> {
    pub feature: Option<Box<dyn FeatureRuntime>>,
    pub gate: Option<Box<dyn RequestGate>>,
    pub window: Option<Box<dyn WorkspaceWindowPlugin<C, S>>>,
    pub kinds: &'static [&'static str],
    insert_handle: Option<HandleInsert>,
}

/// Converts a typed [`Plugin`] into a homogeneous [`Registration`] for host lists.
pub fn registration<C, S, H: Any + Send + Sync + 'static>(
    plugin: Plugin<C, S, H>,
) -> Registration<C, S> {
    Registration {
        feature: plugin.feature,
        gate: plugin.gate,
        window: plugin.window,
        kinds: plugin.kinds,
        insert_handle: plugin.handle.map(|handle| {
            Box::new(move |handles: &mut FeatureHandles| handles.insert(handle)) as _
        }),
    }
}

impl<C, S> Registration<C, S> {
    pub fn install_runtime(self, handles: &mut FeatureHandles, registry: &mut FeatureRegistry) {
        if let Some(insert) = self.insert_handle {
            insert(handles);
        }
        if let Some(gate) = self.gate {
            handles.register_gate(gate);
        }
        if let Some(feature) = self.feature {
            registry.register(feature);
        }
    }

    pub fn install_window(self, mount: &mut WorkspaceWindowMount<C, S>) {
        if let Some(window) = self.window {
            mount.register(window);
        }
    }
}

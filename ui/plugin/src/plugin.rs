//! Single plugin registration entry point across runtime, gate, window, and kinds.

use std::any::Any;

use octarium_ui_plugin_wire::PluginManifest;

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
pub struct Plugin<H> {
    pub feature: Option<Box<dyn FeatureRuntime>>,
    pub gate: Option<Box<dyn RequestGate>>,
    pub window: Option<Box<dyn WorkspaceWindowPlugin>>,
    pub manifest: PluginManifest,
    pub handle: Option<H>,
    /// Further handles the runtime registers beside `handle`, for readers that
    /// cannot name its type.
    pub extra_handles: Vec<Box<dyn FnOnce(&mut FeatureHandles)>>,
}

type HandleInsert = Box<dyn FnOnce(&mut FeatureHandles)>;

/// Type-erased registration record produced from [`Plugin`] via [`registration`].
pub struct Registration {
    pub feature: Option<Box<dyn FeatureRuntime>>,
    pub gate: Option<Box<dyn RequestGate>>,
    pub window: Option<Box<dyn WorkspaceWindowPlugin>>,
    pub manifest: PluginManifest,
    insert_handle: Option<HandleInsert>,
    extra_handles: Vec<Box<dyn FnOnce(&mut FeatureHandles)>>,
}

/// Converts a typed [`Plugin`] into a homogeneous [`Registration`] for host lists.
pub fn registration<H: Any + Send + Sync + 'static>(plugin: Plugin<H>) -> Registration {
    Registration {
        feature: plugin.feature,
        gate: plugin.gate,
        window: plugin.window,
        manifest: plugin.manifest,
        insert_handle: plugin.handle.map(|handle| {
            Box::new(move |handles: &mut FeatureHandles| handles.insert(handle)) as _
        }),
        extra_handles: plugin.extra_handles,
    }
}

impl Registration {
    pub fn install_runtime(self, handles: &mut FeatureHandles, registry: &mut FeatureRegistry) {
        self.check_schema();
        if let Some(insert) = self.insert_handle {
            insert(handles);
        }
        for insert in self.extra_handles {
            insert(handles);
        }
        if let Some(gate) = self.gate {
            handles.register_gate(gate);
        }
        if let Some(feature) = self.feature {
            registry.register(feature);
        }
    }

    pub fn install_window(self, mount: &mut WorkspaceWindowMount) {
        self.check_schema();
        let Self {
            window, manifest, ..
        } = self;
        mount.declare(manifest);
        if let Some(window) = window {
            mount.register(window);
        }
    }

    /// A peer speaking a revision the host cannot read is refused, not guessed at.
    fn check_schema(&self) {
        assert!(
            self.manifest.accepts_schema(),
            "plugin '{}' speaks schema {}, this host reads {}..={}",
            self.manifest.plugin,
            self.manifest.schema,
            octarium_ui_plugin_wire::MIN_PLUGIN_SCHEMA_VERSION,
            octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION,
        );
    }
}

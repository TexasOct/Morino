//! The plugin composition root.
//!
//! One [`Plugin`] descriptor per feature: a manifest, an optional worker
//! factory and an optional window factory. The client keeps one list of them
//! and calls [`PluginHost::mount`] when a window exists and
//! [`PluginHost::workers`] when a runtime exists. Feature dependencies are
//! captured by the factory closures, so nothing here is a global table.

use std::{collections::HashSet, rc::Rc};

use nsh_core::element::reactive::Owner;
use octarium_ui_plugin_wire::PluginManifest;
use octarium_ui_runtime::worker::{RuntimeEnv, WorkerPlugin};
use octarium_ui_window::{
    plugin::{PluginError, WindowCommands, WindowHost, WindowPlugin},
    window::EventBus,
};

/// One feature's contribution to the client.
pub struct Plugin {
    pub manifest: PluginManifest,
    pub worker: Option<WorkerFactory>,
    pub window: Option<WindowFactory>,
}

impl Plugin {
    pub fn new(manifest: PluginManifest) -> Self {
        Self {
            manifest,
            worker: None,
            window: None,
        }
    }

    pub fn worker(mut self, worker: WorkerFactory) -> Self {
        self.worker = Some(worker);
        self
    }

    pub fn window(mut self, window: WindowFactory) -> Self {
        self.window = Some(window);
        self
    }
}

/// Builds a feature's backend half. Runs on the runtime thread.
pub type WorkerFactory =
    Box<dyn Fn(&WorkerInstall<'_>) -> Result<Box<dyn WorkerPlugin>, PluginError> + Send + Sync>;

/// Builds a feature's window half. Runs on the UI thread under the window owner.
pub type WindowFactory = Box<dyn Fn(&WindowInstall<'_>) -> Result<WindowPlugin, PluginError>>;

/// What a window factory may use while it builds.
pub struct WindowInstall<'a> {
    /// The window's reactive owner: plugin state lives under it.
    pub owner: &'a Owner,
    /// The window's one event bus.
    pub bus: &'a Rc<EventBus>,
    /// The window actions a feature may request.
    pub commands: &'a Rc<dyn WindowCommands>,
}

/// What a worker factory may use while it builds.
pub struct WorkerInstall<'a> {
    pub env: &'a RuntimeEnv,
}

/// Every installed plugin descriptor, before a window or worker exists.
#[derive(Default)]
pub struct PluginHost {
    plugins: Vec<Plugin>,
    ids: HashSet<String>,
}

impl PluginHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install one plugin descriptor.
    ///
    /// The manifest is validated here and the plugin id must be unique; the
    /// window half is validated again by [`WindowHost`] when it mounts.
    pub fn install(&mut self, plugin: Plugin) -> Result<(), PluginError> {
        if !plugin.manifest.accepts_schema() {
            return Err(PluginError::Schema {
                plugin: plugin.manifest.plugin.clone(),
                schema: plugin.manifest.schema,
                min: octarium_ui_plugin_wire::MIN_PLUGIN_SCHEMA_VERSION,
                max: octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION,
            });
        }
        if !self.ids.insert(plugin.manifest.plugin.clone()) {
            return Err(PluginError::DuplicatePlugin(plugin.manifest.plugin));
        }
        self.plugins.push(plugin);
        Ok(())
    }

    /// Build the window half of every plugin, in installation order.
    pub fn mount(&self, install: &WindowInstall<'_>) -> Result<WindowHost, PluginError> {
        let mut host = WindowHost::new();
        for plugin in &self.plugins {
            if let Some(factory) = &plugin.window {
                host.install(plugin.manifest.clone(), factory(install)?)?;
            }
        }
        Ok(host)
    }

    /// Build the worker half of every plugin, in installation order.
    ///
    /// A plugin without a worker contributes nothing.
    pub fn workers(
        &self,
        install: &WorkerInstall<'_>,
    ) -> Result<Vec<Box<dyn WorkerPlugin>>, PluginError> {
        self.plugins
            .iter()
            .filter_map(|plugin| plugin.worker.as_ref().map(|factory| factory(install)))
            .collect()
    }

    pub fn manifests(&self) -> impl Iterator<Item = &PluginManifest> {
        self.plugins.iter().map(|plugin| &plugin.manifest)
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use nsh_core::element::reactive::Runtime;
    use nsh_core::prelude::IntoElement;
    use octarium_ui_plugin_wire::KindId;
    use octarium_ui_runtime::worker::{WorkerEvent, WorkerHost};
    use octarium_ui_window::{
        dock::tiling::LeafId,
        plugin::{Body, TabCx, TabItem, TabKind, TabParts},
    };

    use super::*;

    #[derive(Default)]
    struct NoCommands;

    impl WindowCommands for NoCommands {
        fn select(&self, _: &TabItem) {}
        fn place(&self, _: TabItem, _: Option<LeafId>) {}
        fn toggle_maximized(&self, _: LeafId) {}
        fn request_close(&self, _: &TabItem) {}
        fn restore_host(&self, _: &TabItem) {}
    }

    struct DemoTab;

    impl TabKind for DemoTab {
        fn id(&self) -> KindId {
            KindId::from_static("demo")
        }

        fn presentation(&self, _: &TabCx<'_>, _: &TabItem) -> Option<TabParts> {
            Some(TabParts::new(
                "demo",
                nsh_core::element::view().into_element(),
            ))
        }

        fn body(&self) -> Body {
            Body::None
        }
    }

    impl octarium_ui_window::plugin::TabClose for DemoTab {}
    impl octarium_ui_window::plugin::TabDrag for DemoTab {}
    impl octarium_ui_window::plugin::TabPersistence for DemoTab {}

    struct DemoWorker;

    impl WorkerPlugin for DemoWorker {
        fn event(&mut self, _: WorkerEvent<'_>, _: &mut dyn WorkerHost) {}
        fn poll(&mut self, _: &mut dyn WorkerHost) -> bool {
            false
        }
    }

    fn manifest(id: &str, kinds: impl IntoIterator<Item = &'static str>) -> PluginManifest {
        PluginManifest::builtin(id, kinds.into_iter().map(KindId::from_static))
    }

    fn env() -> RuntimeEnv {
        RuntimeEnv {
            request: Default::default(),
            stop: Default::default(),
            worker_notify: Default::default(),
            ui_wake: Default::default(),
            client_directory: std::path::PathBuf::from("."),
        }
    }

    fn in_owner<T>(run: impl FnOnce(&Owner) -> T) -> T {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        run(&Owner::current())
    }

    #[test]
    fn one_list_mounts_window_halves_and_builds_worker_halves() {
        let built = Rc::new(RefCell::new(Vec::new()));
        let mut host = PluginHost::new();
        host.install(
            Plugin::new(manifest("demo", ["demo"]))
                .window(Box::new(|_: &WindowInstall<'_>| {
                    Ok(WindowPlugin::new().tab(DemoTab))
                }))
                .worker(Box::new(|_: &WorkerInstall<'_>| {
                    Ok(Box::new(DemoWorker) as Box<dyn WorkerPlugin>)
                })),
        )
        .unwrap();
        host.install(Plugin::new(manifest("quiet", []))).unwrap();
        assert_eq!(host.len(), 2);

        let env = env();
        let workers = host
            .workers(&WorkerInstall { env: &env })
            .expect("workers build");
        assert_eq!(workers.len(), 1, "only the demo plugin has a worker");

        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        in_owner(|owner| {
            let mounted = host
                .mount(&WindowInstall {
                    owner,
                    bus: &bus,
                    commands: &commands,
                })
                .expect("window mounts");
            assert_eq!(mounted.tabs().count(), 1);
            assert_eq!(
                mounted.tab(&KindId::from_static("demo")).unwrap().id(),
                "demo"
            );
        });
        built.borrow_mut().push("done");
        assert_eq!(*built.borrow(), ["done"]);
    }

    #[test]
    fn a_duplicate_plugin_id_is_refused() {
        let mut host = PluginHost::default();
        host.install(Plugin::new(manifest("demo", []))).unwrap();
        assert_eq!(
            host.install(Plugin::new(manifest("demo", []))),
            Err(PluginError::DuplicatePlugin("demo".to_owned()))
        );
        assert_eq!(host.len(), 1);
    }

    #[test]
    fn a_manifest_outside_the_supported_schema_is_refused() {
        let mut manifest = manifest("demo", []);
        manifest.schema = octarium_ui_plugin_wire::PLUGIN_SCHEMA_VERSION + 1;
        let mut host = PluginHost::default();
        assert!(matches!(
            host.install(Plugin::new(manifest)).unwrap_err(),
            PluginError::Schema { .. }
        ));
    }

    #[test]
    fn a_window_factory_error_stops_the_mount() {
        let mut host = PluginHost::default();
        host.install(Plugin::new(manifest("demo", [])).window(Box::new(|_| {
            Err(PluginError::DuplicateKind(KindId::from_static("demo")))
        })))
        .unwrap();
        let bus = Rc::new(EventBus::default());
        let commands: Rc<dyn WindowCommands> = Rc::new(NoCommands);
        in_owner(|owner| {
            let error = match host.mount(&WindowInstall {
                owner,
                bus: &bus,
                commands: &commands,
            }) {
                Ok(_) => panic!("the factory error stops the mount"),
                Err(error) => error,
            };
            assert_eq!(
                error,
                PluginError::DuplicateKind(KindId::from_static("demo"))
            );
        });
    }
}

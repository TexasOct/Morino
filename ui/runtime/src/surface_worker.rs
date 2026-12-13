//! Bridge between the surface worker registry and the runtime's own
//! [`WorkerPlugin`] loop.
//!
//! A feature registers a [`PluginWorker`] under an id it owns. The client
//! starts every registered worker and hands the runtime plugins it finds back
//! to its loop; the client never learns which feature a plugin belongs to.

use std::{any::Any, cell::RefCell, rc::Rc, sync::Mutex};

use octarium_ui_surface::plugin::{
    ServiceContainer, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
};

use crate::{scope::ScopeStamp, worker::WorkerPlugin};

type PublicationReader = Box<dyn Fn(&ScopeStamp)>;

/// UI-thread readers registered at worker startup. The connection supplies
/// the accepted scope even on a wake with only a feature publication.
#[derive(Default)]
pub struct SurfaceUpdates {
    readers: RefCell<Vec<PublicationReader>>,
}

impl SurfaceUpdates {
    pub fn register(&self, read: impl Fn(&ScopeStamp) + 'static) {
        self.readers.borrow_mut().push(Box::new(read));
    }

    pub fn poll(&self, scope: &ScopeStamp) {
        for read in self.readers.borrow().iter() {
            read(scope);
        }
    }
}

/// A surface worker that carries one runtime plugin until the client takes it.
pub struct PluginWorker {
    plugin: Mutex<Option<Box<dyn WorkerPlugin>>>,
}

impl PluginWorker {
    pub fn new(plugin: Box<dyn WorkerPlugin>) -> Self {
        Self {
            plugin: Mutex::new(Some(plugin)),
        }
    }
}

impl Worker for PluginWorker {
    fn start(self: Box<Self>, _cx: WorkerCx) -> Box<dyn WorkerHandle> {
        Box::new(PluginWorkerHandle {
            plugin: self.plugin,
        })
    }
}

/// The started handle; the runtime plugin stays here until taken.
pub struct PluginWorkerHandle {
    plugin: Mutex<Option<Box<dyn WorkerPlugin>>>,
}

impl WorkerHandle for PluginWorkerHandle {
    fn shutdown(&self) {
        if let Ok(mut plugin) = self.plugin.lock() {
            plugin.take();
        }
    }
}

/// Take the runtime plugin out of one started handle, if it is ours.
pub fn take_plugin(handle: &dyn WorkerHandle) -> Option<Box<dyn WorkerPlugin>> {
    let any = handle as &dyn Any;
    let handle = any.downcast_ref::<PluginWorkerHandle>()?;
    handle.plugin.lock().ok()?.take()
}

/// The handles and runtime plugins one start produced.
pub type StartedWorkers = (
    Vec<(&'static str, Box<dyn WorkerHandle>)>,
    Vec<Box<dyn WorkerPlugin>>,
);

/// Start every registered surface worker and split the handles into runtime
/// plugins and everything the caller keeps for shutdown.
pub fn start_workers(
    registry: WorkerRegistry,
    environment: Rc<dyn Any>,
    services: ServiceContainer,
    backend: Option<std::sync::Arc<dyn octarium_ui_surface::plugin::DaemonWorker>>,
) -> StartedWorkers {
    let mut cx = WorkerCx::new(environment, services);
    if let Some(backend) = backend {
        cx = cx.with_backend(backend);
    }
    let mut kept = Vec::new();
    let mut plugins = Vec::new();
    for (id, handle) in registry.start(cx) {
        match take_plugin(&*handle) {
            Some(plugin) => plugins.push(plugin),
            None => kept.push((id, handle)),
        }
    }
    (kept, plugins)
}

#[cfg(test)]
mod tests {
    use std::{any::Any, rc::Rc};

    use octarium_ui_surface::plugin::{
        ServiceContainer, Worker, WorkerCx, WorkerHandle, WorkerRegistry,
    };

    use super::{PluginWorker, start_workers, take_plugin};
    use crate::worker::WorkerPlugin;

    struct KeptHandle;

    impl WorkerHandle for KeptHandle {
        fn shutdown(&self) {}
    }

    struct KeptWorker;

    impl Worker for KeptWorker {
        fn start(self: Box<Self>, _cx: WorkerCx) -> Box<dyn WorkerHandle> {
            Box::new(KeptHandle)
        }
    }

    #[derive(Default)]
    struct Counting;

    impl WorkerPlugin for Counting {
        fn id(&self) -> &'static str {
            "counting"
        }
    }

    #[test]
    fn a_runtime_plugin_starts_once_and_is_taken_once() {
        let mut registry = WorkerRegistry::new();
        registry.register("counting", PluginWorker::new(Box::new(Counting)));
        let cx = WorkerCx::new(Rc::new(()) as Rc<dyn Any>, ServiceContainer::new());
        let handles = registry.start(cx);

        assert_eq!(handles.len(), 1);
        assert_eq!(handles[0].0, "counting");
        let plugin = take_plugin(&*handles[0].1).expect("plugin");
        assert_eq!(plugin.id(), "counting");
        assert!(take_plugin(&*handles[0].1).is_none(), "taken only once");
        handles[0].1.shutdown();
    }

    #[test]
    fn starting_workers_splits_plugins_from_kept_handles() {
        let mut registry = WorkerRegistry::new();
        registry.register("plugin", PluginWorker::new(Box::new(Counting)));
        registry.register("kept", KeptWorker);
        let (kept, plugins) = start_workers(
            registry,
            Rc::new(()) as Rc<dyn Any>,
            ServiceContainer::new(),
            None,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, "kept");
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id(), "counting");
        for (_, handle) in kept {
            handle.shutdown();
        }
    }
}

//! Plugin-owned background workers.
//!
//! A plugin registers its worker half under a name it owns. The client starts
//! every registered worker with its shared runtime environment and never learns
//! which feature a worker belongs to. Handles are published into the service
//! container by the worker itself.

use std::{any::Any, collections::BTreeMap, rc::Rc, sync::Mutex};

use crate::plugin::ServiceContainer;

/// What a worker gets when the client starts it.
#[derive(Clone)]
pub struct WorkerCx {
    /// The client's runtime environment, opaque to the surface. A worker
    /// downcasts it to the concrete runtime type it was written against.
    pub environment: Rc<dyn Any>,
    /// Shared services the worker may read and publish into.
    pub services: ServiceContainer,
}

impl WorkerCx {
    pub fn new(environment: Rc<dyn Any>, services: ServiceContainer) -> Self {
        Self {
            environment,
            services,
        }
    }

    pub fn environment<T: 'static>(&self) -> Option<&T> {
        self.environment.downcast_ref::<T>()
    }
}

/// One plugin's background half.
pub trait Worker: 'static {
    fn start(self: Box<Self>, cx: WorkerCx) -> Box<dyn WorkerHandle>;
}

/// A started worker, owned by the client for the process lifetime.
pub trait WorkerHandle: std::any::Any + 'static {
    fn shutdown(&self);
}

/// The workers plugins installed, in stable id order.
#[derive(Default)]
pub struct WorkerRegistry {
    workers: BTreeMap<&'static str, Box<dyn Worker>>,
}

impl WorkerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one worker. Returns whether it replaced an earlier one.
    pub fn register(&mut self, id: &'static str, worker: impl Worker) -> bool {
        self.workers.insert(id, Box::new(worker)).is_some()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.workers.contains_key(id)
    }

    pub fn ids(&self) -> Vec<&'static str> {
        self.workers.keys().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.workers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }

    /// Start every registered worker once. The registry is consumed.
    pub fn start(self, cx: WorkerCx) -> Vec<(&'static str, Box<dyn WorkerHandle>)> {
        self.workers
            .into_iter()
            .map(|(id, worker)| (id, worker.start(cx.clone())))
            .collect()
    }
}

/// A surface worker handle that carries a typed payload until the caller takes it.
pub struct HandedOffWorker<T: 'static> {
    payload: Mutex<Option<T>>,
}

impl<T: 'static> HandedOffWorker<T> {
    pub fn new(payload: T) -> Self {
        Self {
            payload: Mutex::new(Some(payload)),
        }
    }

    pub fn boxed(payload: T) -> Box<dyn WorkerHandle> {
        Box::new(Self::new(payload))
    }
}

impl<T: 'static> WorkerHandle for HandedOffWorker<T> {
    fn shutdown(&self) {
        if let Ok(mut payload) = self.payload.lock() {
            payload.take();
        }
    }
}

/// Take the handed-off payload out of one started handle, if its type matches.
pub fn take_handed_off<T: 'static>(handle: &dyn WorkerHandle) -> Option<T> {
    let any = handle as &dyn Any;
    let handle = any.downcast_ref::<HandedOffWorker<T>>()?;
    handle.payload.lock().ok()?.take()
}

/// The handles and extracted payloads one start produced.
pub type StartedWorkers<T> = (Vec<(&'static str, Box<dyn WorkerHandle>)>, Vec<T>);

/// Start every registered surface worker and split the handles into extracted
/// payloads and everything the caller keeps for shutdown.
pub fn start_workers<T: 'static>(
    registry: WorkerRegistry,
    environment: Rc<dyn Any>,
    services: ServiceContainer,
) -> StartedWorkers<T> {
    let cx = WorkerCx::new(environment, services);
    let mut kept = Vec::new();
    let mut taken = Vec::new();
    for (id, handle) in registry.start(cx) {
        match take_handed_off::<T>(&*handle) {
            Some(payload) => taken.push(payload),
            None => kept.push((id, handle)),
        }
    }
    (kept, taken)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    struct PayloadWorker {
        name: &'static str,
    }

    impl Worker for PayloadWorker {
        fn start(self: Box<Self>, _cx: WorkerCx) -> Box<dyn WorkerHandle> {
            HandedOffWorker::<&'static str>::boxed(self.name)
        }
    }

    #[test]
    fn a_handed_off_payload_is_taken_once() {
        let mut registry = WorkerRegistry::new();
        registry.register("counting", PayloadWorker { name: "counting" });
        let cx = WorkerCx::new(Rc::new(()) as Rc<dyn Any>, ServiceContainer::new());
        let handles = registry.start(cx);

        assert_eq!(handles.len(), 1);
        assert_eq!(handles[0].0, "counting");
        let payload = take_handed_off::<&'static str>(&*handles[0].1).expect("payload");
        assert_eq!(payload, "counting");
        assert!(
            take_handed_off::<&'static str>(&*handles[0].1).is_none(),
            "taken only once"
        );
        handles[0].1.shutdown();
    }

    #[test]
    fn starting_workers_splits_payloads_from_kept_handles() {
        let mut registry = WorkerRegistry::new();
        registry.register("plugin", PayloadWorker { name: "counting" });
        registry.register("kept", KeptWorker);
        let (kept, taken) = start_workers::<&'static str>(
            registry,
            Rc::new(()) as Rc<dyn Any>,
            ServiceContainer::new(),
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, "kept");
        assert_eq!(taken, vec!["counting"]);
        for (_, handle) in kept {
            handle.shutdown();
        }
    }
}

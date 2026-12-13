//! Plugin-owned background workers.
//!
//! A plugin registers its worker half under a name it owns. The client starts
//! every registered worker with its shared runtime environment and never learns
//! which feature a worker belongs to. Handles are published into the service
//! container by the worker itself.

use std::{any::Any, collections::BTreeMap, rc::Rc, sync::Arc};

use crate::plugin::ServiceContainer;

/// What a worker gets when the client starts it.
#[derive(Clone)]
pub struct WorkerCx {
    /// The client's runtime environment, opaque to the surface. A worker
    /// downcasts it to the concrete runtime type it was written against.
    pub environment: Rc<dyn Any>,
    /// Shared services the worker may read and publish into.
    pub services: ServiceContainer,
    backend: Option<Arc<dyn super::worker_daemon::DaemonWorker>>,
}

impl WorkerCx {
    pub fn new(environment: Rc<dyn Any>, services: ServiceContainer) -> Self {
        Self {
            environment,
            services,
            backend: None,
        }
    }

    /// Attach the Send + Sync backend capability for off-thread work.
    pub fn with_backend(mut self, backend: Arc<dyn super::worker_daemon::DaemonWorker>) -> Self {
        self.backend = Some(backend);
        self
    }

    /// The worker-side backend, when the client installed one.
    pub fn backend(&self) -> Option<Arc<dyn super::worker_daemon::DaemonWorker>> {
        self.backend.clone()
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

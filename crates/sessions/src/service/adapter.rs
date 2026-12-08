//! Backend scheduling compatibility name for the neutral live-session host.
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, mpsc},
    thread,
};

pub(crate) use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
#[cfg(any(test, feature = "test-support"))]
use octarium_sync::PoisonExt;

/// A unit of background work. Tests can inject a deterministic executor.
pub type WorkerJob = Box<dyn FnOnce() + Send + 'static>;

/// Off-thread job runner for runtime polling and bounded shutdown.
#[derive(Clone)]
pub struct WorkerSpawner(Arc<dyn Fn(WorkerJob) + Send + Sync>);

impl WorkerSpawner {
    /// Selects an executor for owned jobs, such as a thread pool or bounded queue.
    pub fn new(spawn: impl Fn(WorkerJob) + Send + Sync + 'static) -> Self {
        Self(Arc::new(spawn))
    }
    pub fn threaded() -> Self {
        Self(Arc::new(|job| {
            let _ = thread::spawn(job);
        }))
    }

    /// Reuses one thread for a producer with its own admission limit.
    /// The thread drains accepted jobs and exits when the last handle drops.
    pub fn serial(name: &str) -> io::Result<Self> {
        let (send, receive) = mpsc::channel::<WorkerJob>();
        thread::Builder::new().name(name.into()).spawn(move || {
            for job in receive {
                // Match the isolation of one thread per job. The job's
                // producer guard still observes and records unwinding.
                let _ = catch_unwind(AssertUnwindSafe(job));
            }
        })?;
        Ok(Self::new(move |job| {
            // Dropping an undelivered job also drops its producer guard.
            let _ = send.send(job);
        }))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[cfg(any(test, feature = "test-support"))]
    pub fn queued(queue: Arc<std::sync::Mutex<std::collections::VecDeque<WorkerJob>>>) -> Self {
        Self(Arc::new(move |job| {
            queue.lock_or_recover().push_back(job);
        }))
    }

    pub fn spawn(&self, job: WorkerJob) {
        (self.0)(job);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn serial_worker_reuses_its_thread_after_a_job_panics() {
        let worker = WorkerSpawner::serial("test-serial").unwrap();
        let (send, receive) = mpsc::channel();
        let first = send.clone();
        worker.spawn(Box::new(move || {
            first.send(thread::current().id()).unwrap();
            panic!("test job unwind");
        }));
        worker.spawn(Box::new(move || {
            send.send(thread::current().id()).unwrap();
        }));
        let timeout = Duration::from_secs(5);
        let first_id = receive.recv_timeout(timeout).unwrap();
        assert_eq!(first_id, receive.recv_timeout(timeout).unwrap());
    }
}

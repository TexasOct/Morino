//! Dispatch of workspace lifecycle events to mounted worker plugins.
//!
//! The workspace runtime owns the worker list; the client owns the host that
//! supplies the request sequence, the task scope and the UI wake. This is the
//! narrow port between the two: the runtime never sees the client's window,
//! model or feature handles.

use std::time::Instant;

use morino_api::WorkspaceKey;
use morino_ui_core::runtime::worker::{WorkerEvent, WorkerHost, WorkerPlugin};

/// The worker plugins mounted on one workspace runtime.
#[derive(Default)]
pub struct WorkspaceWorkers {
    workers: Vec<Box<dyn WorkerPlugin>>,
}

impl WorkspaceWorkers {
    pub fn register(&mut self, worker: Box<dyn WorkerPlugin>) {
        let id = worker.id();
        assert!(
            !self.workers.iter().any(|existing| existing.id() == id),
            "duplicate worker plugin registered: {id}"
        );
        self.workers.push(worker);
    }

    pub fn is_empty(&self) -> bool {
        self.workers.is_empty()
    }

    pub fn len(&self) -> usize {
        self.workers.len()
    }

    /// Deliver one lifecycle event to every worker in registration order.
    pub fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        for worker in &mut self.workers {
            worker.event(reborrow(&event), host);
        }
    }

    /// Poll every worker; `true` means at least one has more to do now.
    pub fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        let mut changed = false;
        for worker in &mut self.workers {
            changed |= worker.poll(host);
        }
        changed
    }

    /// Ask every worker for the work a workspace archive must run first.
    pub fn prepare_archive(
        &mut self,
        key: &WorkspaceKey,
        host: &mut dyn WorkerHost,
    ) -> Result<Vec<Box<dyn FnOnce()>>, String> {
        let mut commits = Vec::new();
        for worker in &mut self.workers {
            if let Some(commit) = worker.prepare_archive(key, host)? {
                commits.push(commit);
            }
        }
        Ok(commits)
    }

    /// The earliest instant any worker wants to be polled again.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.workers
            .iter()
            .filter_map(|worker| worker.next_deadline())
            .min()
    }

    /// Whether every worker has no work left in flight.
    pub fn all_settled(&self) -> bool {
        self.workers.iter().all(|worker| worker.settled())
    }

    /// Tell every worker it is being dropped.
    pub fn finish(&mut self) {
        for worker in &mut self.workers {
            worker.finished();
        }
    }
}

/// `WorkerEvent` borrows its payloads and is not `Clone`, so each worker gets
/// a fresh event reconstructed from the same borrows.
fn reborrow<'a>(event: &WorkerEvent<'a>) -> WorkerEvent<'a> {
    match event {
        WorkerEvent::Connected => WorkerEvent::Connected,
        WorkerEvent::SelectStarted {
            request,
            workspace,
            control,
        } => WorkerEvent::SelectStarted {
            request: *request,
            workspace,
            control: *control,
        },
        WorkerEvent::ScopeAttached { scope } => WorkerEvent::ScopeAttached { scope },
        WorkerEvent::ScopeRevealed { scope } => WorkerEvent::ScopeRevealed { scope },
        WorkerEvent::ScopeDetached { scope, reason } => WorkerEvent::ScopeDetached {
            scope,
            reason: *reason,
        },
        WorkerEvent::PrewarmStart { target } => WorkerEvent::PrewarmStart { target },
        WorkerEvent::PrewarmPoll { workspace, service } => {
            WorkerEvent::PrewarmPoll { workspace, service }
        }
        WorkerEvent::PrewarmCancel { workspace, service } => {
            WorkerEvent::PrewarmCancel { workspace, service }
        }
        WorkerEvent::CatalogUpdated { catalog } => WorkerEvent::CatalogUpdated { catalog },
        WorkerEvent::Archived { key } => WorkerEvent::Archived { key },
        WorkerEvent::LocaleChanged(locale) => WorkerEvent::LocaleChanged(*locale),
        WorkerEvent::ActivityChanged(mode) => WorkerEvent::ActivityChanged(*mode),
        WorkerEvent::BackgroundReadOnlyChanged(readonly) => {
            WorkerEvent::BackgroundReadOnlyChanged(*readonly)
        }
        WorkerEvent::Revalidate { reason } => WorkerEvent::Revalidate { reason: *reason },
        WorkerEvent::MemoryWarning => WorkerEvent::MemoryWarning,
        WorkerEvent::Shutdown => WorkerEvent::Shutdown,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::Pin,
        sync::{Arc, Mutex},
        task::Waker,
        time::Duration,
    };

    use morino_api::BackendId;
    use morino_domain::workspace::WorkspaceId;
    use morino_ui_core::runtime::tasks::{FeatureTasks, TaskKey};

    use super::*;

    #[derive(Default)]
    struct Host {
        tasks: NoTasks,
    }

    impl WorkerHost for Host {
        fn request(&self) -> u64 {
            1
        }
        fn stopping(&self) -> bool {
            false
        }
        fn tasks(&mut self) -> &mut dyn FeatureTasks {
            &mut self.tasks
        }
        fn wake_ui(&self) {}
        fn advance(
            &mut self,
            _next: u64,
            commit: &mut dyn FnMut() -> Result<(), String>,
        ) -> Result<(), String> {
            commit()
        }
    }

    #[derive(Default)]
    struct NoTasks;

    impl FeatureTasks for NoTasks {
        fn spawn_boxed(
            &mut self,
            _key: TaskKey,
            _future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
        ) {
        }
        fn cancel_owner(&mut self, _owner: &'static str) {}
        fn waker(&self) -> &Waker {
            Waker::noop()
        }
    }

    struct TestWorker {
        id: &'static str,
        deadline: Option<Instant>,
        settled: bool,
        events: Arc<Mutex<Vec<String>>>,
    }

    impl WorkerPlugin for TestWorker {
        fn id(&self) -> &'static str {
            self.id
        }

        fn event(&mut self, event: WorkerEvent<'_>, _host: &mut dyn WorkerHost) {
            let name = match event {
                WorkerEvent::Connected => "connected",
                WorkerEvent::Archived { .. } => "archived",
                WorkerEvent::Shutdown => "shutdown",
                _ => "other",
            };
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:{name}", self.id));
        }

        fn poll(&mut self, _host: &mut dyn WorkerHost) -> bool {
            !self.settled
        }

        fn next_deadline(&self) -> Option<Instant> {
            self.deadline
        }

        fn settled(&self) -> bool {
            self.settled
        }

        fn prepare_archive(
            &mut self,
            _key: &WorkspaceKey,
            _host: &mut dyn WorkerHost,
        ) -> Result<Option<Box<dyn FnOnce()>>, String> {
            let id = self.id;
            Ok(Some(Box::new(move || {
                let _ = id;
            })))
        }

        fn finished(&mut self) {
            self.events
                .lock()
                .unwrap()
                .push(format!("{}:finished", self.id));
        }
    }

    fn key() -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("b").unwrap(),
            workspace: WorkspaceId::parse("w").unwrap(),
        }
    }

    #[test]
    fn dispatch_reaches_every_worker_in_order() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let near = Instant::now();
        let far = near + Duration::from_secs(1);
        let mut workers = WorkspaceWorkers::default();
        workers.register(Box::new(TestWorker {
            id: "first",
            deadline: Some(far),
            settled: false,
            events: events.clone(),
        }));
        workers.register(Box::new(TestWorker {
            id: "second",
            deadline: Some(near),
            settled: true,
            events: events.clone(),
        }));
        let mut host = Host::default();

        workers.event(WorkerEvent::Connected, &mut host);
        assert!(workers.poll(&mut host));
        assert_eq!(workers.next_deadline(), Some(near));
        assert!(!workers.all_settled());
        assert_eq!(workers.prepare_archive(&key(), &mut host).unwrap().len(), 2);
        workers.finish();

        assert_eq!(
            events.lock().unwrap().as_slice(),
            [
                "first:connected",
                "second:connected",
                "first:finished",
                "second:finished",
            ]
        );
    }

    #[test]
    #[should_panic(expected = "duplicate worker plugin registered")]
    fn duplicate_ids_are_rejected() {
        let mut workers = WorkspaceWorkers::default();
        let events = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..2 {
            workers.register(Box::new(TestWorker {
                id: "same",
                deadline: None,
                settled: true,
                events: events.clone(),
            }));
        }
    }
}

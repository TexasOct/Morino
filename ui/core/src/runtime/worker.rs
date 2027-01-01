//! The worker plugin contract.
//!
//! A worker owns backend-side state for one feature: it receives lifecycle
//! events and polls its own work. The host gives it a narrow port for the
//! request sequence, the task scope and the UI wake, never the client's
//! window or model.

use std::{
    any::Any,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::settings::locale::SupportedLocale;
use tokio::sync::Notify;

use crate::runtime::{
    activity::{ClientActivityMode, RevalidateReason},
    scope::{PrewarmTarget, ScopeAttachment, WorkspaceCatalog},
    tasks::FeatureTasks,
};

/// Shared runtime services a worker plugin is built against.
#[derive(Clone)]
pub struct RuntimeEnv {
    pub request: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub worker_notify: Arc<Notify>,
    pub ui_wake: Arc<Notify>,
    pub client_directory: PathBuf,
}

impl RuntimeEnv {
    pub fn current_request(&self) -> Option<u64> {
        (!self.stop.load(Ordering::Acquire)).then(|| self.request.load(Ordering::Acquire))
    }

    pub fn wake_worker(&self) {
        self.worker_notify.notify_one();
    }
}

/// Why a workspace scope stopped being attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachReason {
    /// The workspace was archived.
    Archived,
    /// Another workspace became the selection.
    Unselected,
    /// The physical daemon link was lost.
    LinkLost,
    /// The client intentionally parked sockets while backgrounded on mobile.
    Parked,
    /// The same workspace is being reacquired on reconnect.
    Reconnect,
    /// The daemon released the workspace observation lease.
    Released,
    /// The runtime is resetting selection state.
    Reset,
    /// The runtime is stopping.
    Stopped,
}

/// One lifecycle event a worker answers.
pub enum WorkerEvent<'a> {
    /// The primary service connection is usable.
    Connected,
    /// A workspace selection started. `request` is the new sequence.
    SelectStarted {
        request: u64,
        workspace: &'a WorkspaceKey,
        control: &'a dyn Any,
    },
    /// A workspace scope was attached and may be read.
    ScopeAttached { scope: &'a ScopeAttachment<'a> },
    /// An attached scope became visible.
    ScopeRevealed { scope: &'a ScopeAttachment<'a> },
    /// An attached scope stopped being current.
    ScopeDetached {
        scope: &'a ScopeAttachment<'a>,
        reason: DetachReason,
    },
    /// A prewarm started for a workspace.
    PrewarmStart { target: &'a PrewarmTarget<'a> },
    /// A running prewarm may be polled.
    PrewarmPoll {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
    /// A running prewarm is no longer needed.
    PrewarmCancel {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
    /// The workspace catalog changed.
    CatalogUpdated { catalog: &'a WorkspaceCatalog },
    /// A workspace archive finished.
    Archived { key: &'a WorkspaceKey },
    /// The interface locale changed.
    LocaleChanged(SupportedLocale),
    /// The client's foreground/background/suspended mode changed.
    ActivityChanged(ClientActivityMode),
    /// Whether active workspace controllers must stay read-only while backgrounded.
    BackgroundReadOnlyChanged(bool),
    /// Read-only domain revalidation after wake, long unfocus, link probe, or network change.
    Revalidate { reason: RevalidateReason },
    /// OS signaled low-memory pressure; drop rebuildable caches.
    MemoryWarning,
    /// The runtime is shutting down.
    Shutdown,
}

/// The services a worker may use while it handles one event or poll.
pub trait WorkerHost {
    /// The request sequence the runtime is currently driving.
    fn request(&self) -> u64;
    /// Whether the runtime is stopping; a stopping worker must not commit.
    fn stopping(&self) -> bool;
    /// The task scope owned by this worker.
    fn tasks(&mut self) -> &mut dyn FeatureTasks;
    /// Wake the UI so it polls after this turn.
    fn wake_ui(&self);
    /// Advance the request sequence, running `commit` only if the advance wins.
    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String>;

    /// This turn's clock.
    fn now(&self) -> Instant {
        Instant::now()
    }

    /// The request the accepted model was built for.
    fn active_request(&self) -> u64 {
        self.request()
    }

    /// Whether the active scope's worker observation is healthy.
    fn scope_healthy(&self) -> bool {
        false
    }
}

/// A feature's backend half.
pub trait WorkerPlugin: Send {
    /// Stable identity for diagnostics and task ownership.
    fn id(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    /// One lifecycle event.
    fn event(&mut self, event: WorkerEvent<'_>, host: &mut dyn WorkerHost) {
        let _ = (event, host);
    }

    /// Do this turn's work. `true` means there is more to do immediately.
    fn poll(&mut self, host: &mut dyn WorkerHost) -> bool {
        let _ = host;
        false
    }

    /// When the runtime should poll again, if it is waiting on time.
    fn next_deadline(&self) -> Option<Instant> {
        None
    }

    /// Whether the worker has no work left in flight.
    fn settled(&self) -> bool {
        true
    }

    /// The plan a workspace archive must run before it proceeds.
    ///
    /// This is the one request-response the event loop cannot express: the
    /// host asks, the worker may return work to run first, and the archive
    /// waits for the answer.
    fn prepare_archive(
        &mut self,
        key: &WorkspaceKey,
        host: &mut dyn WorkerHost,
    ) -> Result<Option<Box<dyn FnOnce()>>, String> {
        let _ = (key, host);
        Ok(None)
    }

    /// The worker is being dropped.
    fn finished(&mut self) {}
}

/// A worker's opaque per-scope state, when it keeps one.
pub trait WorkerState: Any {}

impl<T: Any> WorkerState for T {}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, pin::Pin, rc::Rc, task::Waker};

    use morino_api::BackendId;
    use morino_domain::workspace::WorkspaceId;

    use super::*;
    use crate::runtime::tasks::TaskKey;

    #[test]
    fn a_worker_answers_only_the_events_it_handles() {
        struct Quiet;
        impl WorkerPlugin for Quiet {}
        let mut worker = Quiet;
        assert_eq!(worker.id(), std::any::type_name::<Quiet>());
        assert!(worker.settled());
        assert_eq!(worker.next_deadline(), None);
        assert!(!worker.poll(&mut Host::default()));
        let workspace = workspace();
        worker.event(
            WorkerEvent::SelectStarted {
                request: 2,
                workspace: &workspace,
                control: &(),
            },
            &mut Host::default(),
        );
    }

    #[derive(Default)]
    struct Host {
        request: u64,
        stopping: bool,
        tasks: Tasks,
        wakes: Rc<RefCell<u32>>,
    }

    impl WorkerHost for Host {
        fn request(&self) -> u64 {
            self.request
        }
        fn stopping(&self) -> bool {
            self.stopping
        }
        fn tasks(&mut self) -> &mut dyn FeatureTasks {
            &mut self.tasks
        }
        fn wake_ui(&self) {
            *self.wakes.borrow_mut() += 1;
        }
        fn advance(
            &mut self,
            next: u64,
            commit: &mut dyn FnMut() -> Result<(), String>,
        ) -> Result<(), String> {
            if self.stopping {
                return Err("stopping".to_owned());
            }
            commit()?;
            self.request = next;
            Ok(())
        }
    }

    #[derive(Default)]
    struct Tasks;

    impl FeatureTasks for Tasks {
        fn spawn_boxed(
            &mut self,
            _: TaskKey,
            _: Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>>,
        ) {
        }
        fn cancel_owner(&mut self, _: &'static str) {}
        fn waker(&self) -> &Waker {
            Waker::noop()
        }
    }

    #[test]
    fn a_host_advances_only_when_the_commit_wins() {
        let mut host = Host::default();
        let wakes = host.wakes.clone();
        let mut committed = 0;
        host.advance(4, &mut || {
            committed += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!((host.request, committed), (4, 1));
        host.stopping = true;
        assert!(host.advance(5, &mut || Ok(())).is_err());
        assert_eq!(host.request, 4);
        host.wake_ui();
        assert_eq!(*wakes.borrow(), 1);
    }

    fn workspace() -> WorkspaceKey {
        WorkspaceKey {
            backend: BackendId::parse("b").unwrap(),
            workspace: WorkspaceId::parse("w").unwrap(),
        }
    }
}

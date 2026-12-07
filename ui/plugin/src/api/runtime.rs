//! Worker-side plugin lifecycle and the services available to its callbacks.

use std::{
    any::Any,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::Waker,
    time::Instant,
};

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::settings::locale::SupportedLocale;
use tokio::sync::Notify;

use super::scope::{DetachReason, PrewarmTarget, ScopeAttachment, WorkspaceCatalog};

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

pub struct PollContext<'a> {
    pub now: Instant,
    pub stopping: bool,
    pub active_request: u64,
    pub current_request: &'a AtomicU64,
    pub scope_healthy: bool,
    pub tasks: &'a mut dyn FeatureTasks,
    pub ui_wake: &'a Arc<Notify>,
}

/// Request-sequence and shutdown gate owned by a feature runtime without exposing
/// business types to the runtime kernel.
pub trait RequestGate: Send + Sync {
    fn advance(
        &self,
        request: &AtomicU64,
        stop: &AtomicBool,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String>;

    fn on_stop(&self, stop: &AtomicBool);
}

/// Two-phase commit handle for workspace archival checks (for example, unsaved
/// editor buffers).
pub trait ArchiveCommit: Send {
    fn commit(self: Box<Self>);
}

/// Prewarm lifecycle event dispatched to [`FeatureRuntime::on_prewarm`].
#[derive(Clone, Copy)]
pub enum PrewarmEvent<'a> {
    Start(&'a PrewarmTarget<'a>),
    Poll {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
    Cancel {
        workspace: &'a WorkspaceKey,
        service: &'a ServiceId,
    },
}

pub trait FeatureRuntime: Send {
    fn id(&self) -> &'static str {
        std::any::type_name::<Self>()
    }

    fn on_primary_connected(&mut self) {}

    fn on_select_started(
        &mut self,
        _request: u64,
        _workspace: &WorkspaceKey,
        _control: &dyn Any,
        _ctx: &mut PollContext<'_>,
    ) {
    }

    fn on_scope_attached(
        &mut self,
        _scope: &ScopeAttachment<'_>,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn on_scope_revealed(&mut self, _scope: &ScopeAttachment<'_>, _ctx: &mut PollContext<'_>) {}

    fn on_scope_detached(
        &mut self,
        _reason: DetachReason,
        _ctx: &mut PollContext<'_>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn on_prewarm(&mut self, _event: PrewarmEvent<'_>, _ctx: &mut PollContext<'_>) -> bool {
        true
    }

    fn on_catalog_updated(&mut self, _catalog: &WorkspaceCatalog, _ctx: &mut PollContext<'_>) {}

    fn prepare_workspace_archive(
        &mut self,
        _key: &WorkspaceKey,
    ) -> Result<Option<Box<dyn ArchiveCommit>>, String> {
        Ok(None)
    }

    fn on_workspace_archived(&mut self, _key: &WorkspaceKey, _ctx: &mut PollContext<'_>) {}

    fn on_locale_changed(&mut self, _locale: SupportedLocale) {}

    fn poll(&mut self, _ctx: &mut PollContext<'_>) -> bool {
        false
    }

    fn next_deadline(&self) -> Option<Instant> {
        None
    }

    fn on_shutdown(&mut self, _ctx: &mut PollContext<'_>) {}

    fn on_finished(&mut self) {}

    fn is_settled(&self) -> bool {
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TaskKey {
    pub owner: &'static str,
    pub id: u64,
}

impl TaskKey {
    pub const fn new(owner: &'static str, id: u64) -> Self {
        Self { owner, id }
    }
}

/// Task operations available to a plugin while the worker polls it.
pub trait FeatureTasks: Send + Sync {
    fn spawn_boxed(
        &mut self,
        key: TaskKey,
        future: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
    );

    fn cancel_owner(&mut self, owner: &'static str);

    fn waker(&self) -> &Waker;
}

impl dyn FeatureTasks + '_ {
    pub fn spawn(&mut self, key: TaskKey, future: impl Future<Output = ()> + Send + 'static) {
        self.spawn_boxed(key, Box::pin(future));
    }
}

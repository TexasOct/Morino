//! App runtime composition: connection, workspace acquisition and admission,
//! core registry/lifecycle coordination, and plugin dispatch. Feature owners
//! keep their own state, originals and fences inside their crates and attach via
//! `morino-ui-runtime::feature::FeatureRuntime`. No toolkit objects or
//! synchronous IO cross into the native UI.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

use morino_api::{BackendHandle, ServiceId, SessionKey, WorkspaceKey};
use morino_domain::settings::locale::SupportedLocale;
use morino_ui_core::{
    runtime::{
        activity::{ClientActivityMode, PlatformSignal, PlatformSyncPolicy},
        clock::{ClockSample, ContinuousDeadline, SleepGapDetector},
        mailbox::WorkerIntent,
        reconnect::ReconnectState,
        tasks::TaskRunner,
    },
    store::ClientStore,
};
use morino_ui_workspace::{
    Binding, WorkspaceOwner,
    observation::WorkspaceObserver,
    prewarm::Prewarm,
    selection::SelectionRequest,
    snapshot::{Latest, Snapshot},
};
use tokio::sync::Notify;

use crate::{
    RemoteWorkspace,
    ipc::{RegistryCommandObservation, surface::SurfaceMutationSender},
};

pub(crate) type WorkspaceHandle =
    morino_ui_workspace::runtime::WorkspaceHandle<RegistryCommandObservation>;
pub(crate) type WorkspaceRuntime =
    morino_ui_workspace::runtime::WorkspaceRuntime<RegistryCommandObservation>;

mod connection;
use connection::Action;
pub(crate) use connection::Connection;
#[cfg(any(test, feature = "service-tests"))]
pub use connection::FeatureOwner;
#[cfg(feature = "service-tests")]
pub use connection::{ClientInstaller, Feature};

mod daemons;
pub(crate) use daemons::ProfileChange;

pub(crate) const DAEMON_DISCONNECTED: &str = "Daemon connection was disconnected";
mod failure;
mod lifecycle;
use failure::Failure;
mod projection;
#[cfg(test)]
use morino_api::{BackendId, Command, CommandResult};
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod workspace;
use workspace::backend::BackendOwner;

type PaneIntent = WorkerIntent<Worker>;

const POLL_INTERVAL: Duration = Duration::from_millis(16);

/// Controllable clock seam for runtime lifecycle timers and continuous deadlines.
pub(in crate::runtime) trait RuntimeClock: Send + Sync {
    fn instant(&self) -> Instant;
    fn sample(&self) -> ClockSample;
}

pub(in crate::runtime) struct SystemClock;

impl RuntimeClock for SystemClock {
    fn instant(&self) -> Instant {
        Instant::now()
    }

    fn sample(&self) -> ClockSample {
        morino_ui_core::runtime::clock::sample()
    }
}

/// Explicit mobile/desktop background lifecycle state separate from `ClientActivityMode`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::runtime) enum BackgroundLifecycle {
    Foreground,
    Grace {
        generation: u64,
        deadline: ContinuousDeadline,
    },
    #[allow(dead_code)]
    KeepAlive {
        generation: u64,
    },
    Parked,
}

struct Observation {
    backend: BackendHandle,
    observer: WorkspaceObserver,
    service: ServiceId,
    daemon_service: ServiceId,
    initial_hints: Option<Vec<SessionKey>>,
    incarnation: u64,
    // Last field to drop: acquired transport lifetime stays on the worker.
    workspace: Arc<RemoteWorkspace>,
}

pub(in crate::runtime) enum TaskOutcome {
    WorkspacePrewarmed {
        key: WorkspaceKey,
        ticket: u64,
        daemon: ServiceId,
        result: Result<Arc<RemoteWorkspace>, Failure>,
    },
    WorkspaceAcquired {
        selection: SelectionRequest,
        started: Instant,
        result: Result<Binding<RemoteWorkspace>, Failure>,
    },
}

struct Worker {
    prewarm: Prewarm<workspace::prewarm::Ready>,
    prewarm_window_ready: Arc<AtomicBool>,
    presentation: Arc<OnceLock<ClientStore>>,
    backend: BackendOwner,
    daemons: daemons::DaemonPool,
    actions: Arc<Mutex<Option<Action>>>,
    platform_signals: Arc<Mutex<VecDeque<PlatformSignal>>>,
    bg_epoch: Arc<AtomicU64>,
    background_generation: u64,
    background_state: BackgroundLifecycle,
    background_readonly: bool,
    clock: Arc<dyn RuntimeClock>,
    latest: Arc<Mutex<Latest>>,
    ui_wake: Arc<Notify>,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    observation: Option<Observation>,
    observation_incarnation: u64,
    has_observed_content: bool,
    model: Snapshot,
    reconnect: ReconnectState,
    observation_retry: ReconnectState,
    policy: PlatformSyncPolicy,
    activity: ClientActivityMode,
    last_ui_activity: ClientActivityMode,
    sleep_detector: SleepGapDetector,
    away_since: Option<ClockSample>,
    last_revalidate: Option<ClockSample>,
    last_network: Option<(morino_ui_core::runtime::activity::NetworkKind, Instant)>,
    recovery_started: Option<(Instant, &'static str, u64)>,
    primary_wake_verified_seq: u64,
    /// Open session keys preserved across link/observation loss for rehydration hints.
    retained_hints: Vec<SessionKey>,
    /// The workspace service retained across a link failure.
    retained_service: Option<ServiceId>,
    retain_content: bool,
    pane_intents: Receiver<PaneIntent>,
    project_roots: Receiver<workspace::AddProject>,
    pub(in crate::runtime) workspace_runtime: Option<WorkspaceRuntime>,
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
    surface_mutations: Arc<SurfaceMutationSender>,
    /// Where the app publishes its locale; read once per tick.
    locale: Arc<Mutex<SupportedLocale>>,
    locale_applied: SupportedLocale,
    tasks: TaskRunner,
    task_outcomes: Arc<Mutex<VecDeque<TaskOutcome>>>,
}

impl Worker {
    pub(super) fn with_workspace_runtime<R>(
        &mut self,
        f: impl FnOnce(&mut Self, &mut WorkspaceRuntime) -> R,
    ) -> R {
        let mut runtime = self
            .workspace_runtime
            .take()
            .expect("workspace runtime mounted");
        let result = f(self, &mut runtime);
        self.workspace_runtime = Some(runtime);
        result
    }

    pub(super) fn workspace_runtime_ref(&self) -> &WorkspaceRuntime {
        self.workspace_runtime
            .as_ref()
            .expect("workspace runtime mounted")
    }

    pub(super) fn refuse_queued_panes(&mut self) {
        morino_ui_core::runtime::mailbox::refuse_intents(&self.pane_intents);
        if let Some(workspace_runtime) = self.workspace_runtime.as_mut() {
            workspace_runtime.refuse_all();
        }
    }

    pub(super) fn drain_platform_signals(&mut self) -> bool {
        let signals: Vec<PlatformSignal> = self
            .platform_signals
            .lock()
            .map(|mut pending| pending.drain(..).collect())
            .unwrap_or_default();
        if signals.is_empty() {
            return false;
        }
        for signal in signals {
            self.handle_platform_signal(signal);
        }
        true
    }

    pub(super) fn pane_commands(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..16 {
            let Ok(intent) = self.pane_intents.try_recv() else {
                break;
            };
            changed = true;
            intent.run(self);
        }
        changed
    }
}

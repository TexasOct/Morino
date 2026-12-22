//! App runtime composition: connection, workspace acquisition and admission,
//! core registry/lifecycle coordination, and plugin dispatch. Feature owners
//! keep their own state, originals and fences inside their crates and attach via
//! `octarium-ui-runtime::feature::FeatureRuntime`. No toolkit objects or
//! synchronous IO cross into the native UI.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

use octarium_api::{BackendHandle, ServiceId, SessionKey, WorkspaceKey};

use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_core::runtime::reconnect::ReconnectState;

pub(crate) type WorkspaceHandle =
    octarium_ui_workspace::runtime::WorkspaceHandle<crate::ipc::RegistryCommandObservation>;
pub(crate) type WorkspaceRuntime =
    octarium_ui_workspace::runtime::WorkspaceRuntime<crate::ipc::RegistryCommandObservation>;
use octarium_ui_workspace::{
    Binding, WorkspaceOwner,
    snapshot::{Latest, Snapshot},
};

use crate::RemoteWorkspace;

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
use octarium_ui_core::runtime::tasks::TaskRunner;

#[cfg(test)]
use octarium_api::{BackendId, Command, CommandResult};
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod workspace;
use workspace::backend::BackendOwner;

type PaneIntent = octarium_ui_core::runtime::mailbox::WorkerIntent<Worker>;

const POLL_INTERVAL: Duration = Duration::from_millis(16);

struct Observation {
    backend: BackendHandle,
    observer: octarium_ui_workspace::observation::WorkspaceObserver,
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
        selection: octarium_ui_workspace::selection::SelectionRequest,
        started: Instant,
        result: Result<Binding<RemoteWorkspace>, Failure>,
    },
}

struct Worker {
    prewarm: octarium_ui_workspace::prewarm::Prewarm<workspace::prewarm::Ready>,
    prewarm_window_ready: Arc<AtomicBool>,
    presentation: Arc<std::sync::OnceLock<octarium_ui_core::store::ClientStore>>,
    backend: BackendOwner,
    daemons: daemons::DaemonPool,
    actions: Arc<Mutex<Option<Action>>>,
    latest: Arc<Mutex<Latest>>,
    ui_wake: Arc<tokio::sync::Notify>,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    observation: Option<Observation>,
    observation_incarnation: u64,
    has_observed_content: bool,
    model: Snapshot,
    reconnect: ReconnectState,
    observation_retry: ReconnectState,
    policy: octarium_ui_core::runtime::activity::PlatformSyncPolicy,
    activity: octarium_ui_core::runtime::activity::ClientActivityMode,
    last_ui_activity: octarium_ui_core::runtime::activity::ClientActivityMode,
    sleep_detector: octarium_ui_core::runtime::clock::SleepGapDetector,
    away_since: Option<octarium_ui_core::runtime::clock::ClockSample>,
    last_revalidate: Option<octarium_ui_core::runtime::clock::ClockSample>,
    park_deadline: Option<Instant>,
    parked: bool,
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
    surface_mutations: Arc<crate::ipc::surface::SurfaceMutationSender>,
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
        octarium_ui_core::runtime::mailbox::refuse_intents(&self.pane_intents);
        if let Some(workspace_runtime) = self.workspace_runtime.as_mut() {
            workspace_runtime.refuse_all();
        }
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

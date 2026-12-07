//! App runtime composition: connection, workspace acquisition and admission,
//! core registry/lifecycle coordination, and plugin dispatch. Feature owners
//! keep their own state, originals and fences inside their crates and attach via
//! `octarium-ui-runtime::feature::FeatureRuntime`. No toolkit objects or
//! synchronous IO cross into the native UI.

#[cfg(test)]
use std::thread;

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, BackendId, BackendSnapshot, Command, ServiceId, SessionKey, WorkspaceKey,
};
#[cfg(test)]
use octarium_api::{CommandResult, RequestHandle, RequestPoll};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_runtime::reconnect::ReconnectState;
pub(crate) use octarium_ui_runtime::snapshot::{self, Latest, Snapshot, Status};
use octarium_ui_workspace::{Binding, WorkspaceOwner};

use crate::{ClientControl, RemoteWorkspace};

pub(crate) mod archive;
mod daemons;
pub(crate) use daemons::ProfileChange;

pub(crate) const DAEMON_DISCONNECTED: &str = "Daemon connection was disconnected";
mod failure;
mod lifecycle;
use failure::Failure;
mod projection;
pub(crate) mod rename;
use octarium_ui_runtime::tasks::{self, TaskRunner};
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod workspace;
use workspace::backend::BackendOwner;
pub(crate) use workspace::registry::{DraftSettingsReceipt, DraftSettingsResult};

type PaneIntent = octarium_ui_runtime::mailbox::WorkerIntent<Worker>;

const POLL_INTERVAL: Duration = Duration::from_millis(16);

enum Action {
    Connect(u64),
    Select(
        u64,
        WorkspaceKey,
        Option<ProvisionedWorkspace>,
        Vec<SessionKey>,
    ),
}

struct ProvisionedWorkspace {
    daemon: ServiceId,
    project: octarium_domain::workspace::ProjectId,
}

/// Only nonblocking channels/atomics cross the UI boundary. Drop never joins.
pub(crate) struct Connection {
    prewarm_window_ready: Arc<AtomicBool>,
    presentation: Arc<std::sync::OnceLock<octarium_ui_store::ClientStore>>,
    worker_notify: Arc<tokio::sync::Notify>,
    actions: Arc<Mutex<Option<Action>>>,
    latest: Arc<Mutex<Latest>>,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    /// Projection input for locale; features are notified on change.
    locale: Arc<Mutex<SupportedLocale>>,
    panes: SyncSender<PaneIntent>,
    features: Arc<octarium_ui_runtime::feature::FeatureHandles>,
    #[cfg(test)]
    registry_refreshes: workspace::registry::Refreshes,
    /// Project roots the user chose to register; never a selection.
    projects: SyncSender<workspace::AddProject>,
    /// Active workspace lanes, keyed by backend + workspace so cross-daemon
    /// image and file readers resolve the owning daemon directly.
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
}

impl Connection {
    pub(crate) fn feature<H: std::any::Any + Send + Sync + 'static>(&self) -> Option<&H> {
        self.features.get::<H>()
    }
}

struct Observation {
    backend: BackendHandle,
    observer: octarium_ui_runtime::observation::WorkspaceObserver,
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
    presentation: Arc<std::sync::OnceLock<octarium_ui_store::ClientStore>>,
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
    /// The workspace service retained across a link failure.
    retained_service: Option<ServiceId>,
    retain_content: bool,
    pane_intents: Receiver<PaneIntent>,
    project_roots: Receiver<workspace::AddProject>,
    renames: rename::Renames,
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
    /// Where the app publishes its locale; read once per tick.
    locale: Arc<Mutex<SupportedLocale>>,
    locale_applied: SupportedLocale,
    tasks: TaskRunner,
    features: octarium_ui_runtime::feature::FeatureRegistry,
    task_outcomes: Arc<Mutex<VecDeque<TaskOutcome>>>,
}

impl Worker {
    pub(super) fn refuse_queued_panes(&mut self) {
        octarium_ui_runtime::mailbox::refuse_intents(&self.pane_intents);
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

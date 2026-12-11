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

use octarium_api::{BackendHandle, BackendSnapshot, ServiceId, SessionKey, WorkspaceKey};

use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_runtime::reconnect::ReconnectState;

pub(crate) type WorkspaceHandle =
    octarium_ui_workspace::runtime::WorkspaceHandle<crate::ipc::RegistryCommandObservation>;
pub(crate) type WorkspaceRuntime =
    octarium_ui_workspace::runtime::WorkspaceRuntime<crate::ipc::RegistryCommandObservation>;
pub(crate) use octarium_ui_workspace::snapshot::{self, Latest, Snapshot, Status};
use octarium_ui_workspace::{Binding, WorkspaceOwner};

use crate::{ClientControl, RemoteWorkspace};

mod daemons;
pub(crate) use daemons::ProfileChange;

pub(crate) const DAEMON_DISCONNECTED: &str = "Daemon connection was disconnected";
mod failure;
mod lifecycle;
use failure::Failure;
mod projection;
use octarium_ui_runtime::tasks::{self, TaskRunner};

#[cfg(test)]
use octarium_api::{BackendId, Command, CommandResult, RequestHandle};
#[cfg(test)]
pub(crate) mod tests;
pub(crate) mod workspace;
use workspace::backend::BackendOwner;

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
    features: Arc<FeatureOwner>,
    #[cfg(test)]
    registry_refreshes: workspace::host::Refreshes,
    /// Project roots the user chose to register; never a selection.
    projects: SyncSender<workspace::AddProject>,
    /// Active workspace lanes, keyed by backend + workspace so cross-daemon
    /// image and file readers resolve the owning daemon directly.
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
}

/// The feature handles one connection owns, named explicitly.
///
/// A handle is reached through a typed field, never a `&dyn Any` table. Each
/// feature crate names the handle it exposes; the client decides where it lives.
#[derive(Default)]
pub struct FeatureOwner {
    pub git: Option<octarium_ui_git::plugin::GitHandle>,
    pub files: Option<octarium_ui_files::runtime::FilesHandle<RemoteWorkspace>>,
    pub sessions: Option<octarium_ui_sessions::runtime::SessionsHandle>,
    pub terminal: Option<octarium_ui_terminal::binding::TerminalHandle<RemoteWorkspace>>,
    pub workspace: Option<WorkspaceHandle>,
}

/// A handle a connection exposes without a type-erased table.
///
/// The handle type itself says where the connection keeps it, so lookup is
/// static and no caller can ask for a type the owner does not know.
pub trait Feature: 'static {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self>;
}

impl Feature for octarium_ui_git::plugin::GitHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.git.as_ref()
    }
}

impl Feature for octarium_ui_files::runtime::FilesHandle<RemoteWorkspace> {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.files.as_ref()
    }
}

impl Feature for octarium_ui_sessions::runtime::SessionsHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.sessions.as_ref()
    }
}

impl Feature for octarium_ui_terminal::binding::TerminalHandle<RemoteWorkspace> {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.terminal.as_ref()
    }
}

impl Feature for WorkspaceHandle {
    fn from_owner(owner: &FeatureOwner) -> Option<&Self> {
        owner.workspace.as_ref()
    }
}

/// The installer the window hands to the runtime thread.
///
/// It builds each feature's worker and handle together, so the two halves share
/// one mailbox, and it records the handle in the named owner.
pub type ClientInstaller = Box<
    dyn FnOnce(
            &octarium_ui_runtime::worker::RuntimeEnv,
            &mut FeatureOwner,
            &mut octarium_ui_workspace::workers::WorkspaceWorkers,
        ) -> std::io::Result<()>
        + Send,
>;

impl Connection {
    pub(crate) fn feature<H: Feature>(&self) -> Option<&H> {
        H::from_owner(&self.features)
    }

    pub(crate) fn install_presentation_store(&self, store: octarium_ui_store::ClientStore) {
        let _ = self.presentation.set(store);
    }
}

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
    pub(in crate::runtime) workspace_runtime: Option<WorkspaceRuntime>,
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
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
        octarium_ui_runtime::mailbox::refuse_intents(&self.pane_intents);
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

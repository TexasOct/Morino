//! App runtime composition: connection, workspace acquisition and admission,
//! observation intake and Snapshot publication. Feature owners keep their own
//! state, originals and fences: session intents cross through the
//! `ui-sessions` mailbox pair and Files/Git pane intents go to their
//! `ui-files` actors. No toolkit objects or synchronous IO cross into the
//! native UI. Shared state and thread-boundary types stay here; the private
//! submodules group implementation by lifecycle, workspace, terminal, session,
//! projection and pane wiring.

#[cfg(test)]
use std::thread;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, BackendId, BackendSnapshot, Command, CommandResult, ErrorCode, RequestHandle,
    RequestPoll, ServiceId, SessionKey, WorkspaceKey, snapshots::SessionSnapshot,
};
use octarium_client_workspace::{Binding, WorkspaceOwner};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_files::{
    browser::{FileBrowser, FilesIntent, FilesScope},
    editor::Editor,
};
use octarium_ui_git::reader::{GitAction, GitIntent, GitPresence, GitReader, GitScope};
use octarium_ui_sessions::{
    controller::{
        DraftFactory, SessionController, SessionHandle,
        mailbox::{self, Admission, Outcome, Projection, SessionInbox, SessionMailbox},
    },
    row::SessionRow,
};
use snapshot::{NativeTab, Snapshot, Status};

use crate::{ClientControl, RemoteWorkspace};

pub(crate) mod archive;
mod daemons;
pub(crate) use daemons::ProfileChange;

pub(crate) const DAEMON_DISCONNECTED: &str = "Daemon connection was disconnected";
mod dispatch;
mod failure;
pub(crate) mod files;
mod lifecycle;
use failure::Failure;
mod project;
mod projection;
pub(crate) mod rename;
pub(crate) mod session;
pub(crate) mod snapshot;
mod tasks;
mod terminal;
#[cfg(test)]
mod tests;
use octarium_ui_sessions::viewport_cache;
pub(crate) mod workspace;
pub(crate) use session::closing::SessionCloseResult;
use workspace::backend::BackendOwner;
pub(crate) use workspace::{
    ProjectRegistration,
    registry::{CreateWorkspaceResult, DraftSettingsReceipt, DraftSettingsResult},
};

/// Intents on the shared bounded worker mailbox.
enum PaneIntent {
    CreateFile(files::create::Queued),
    PrepareFileRoot(files::create::PreparationQueued),
    RenameRegistry(rename::Queued),
    WorkspaceArchive(archive::Action),
    RemoveProject(archive::RemoveProject),
    HostChange(archive::HostAction),
    LocalTls(archive::LocalTlsAction),
    RenameSession(rename::SessionQueued),
    CloseSession(session::closing::Queued),
    Files(FilesIntent),
    Git(Box<GitIntent>),
    Registry(workspace::registry::Queued),
    #[allow(dead_code)]
    Daemons(daemons::Command),
}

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

/// The latest published model plus the dirty session keys accumulated from
/// every publication the UI has not taken yet. `take` moves both out at once;
/// `publish` unions so coalesced frames cannot lose a dirty key.
#[derive(Clone, PartialEq, Eq)]
struct PublicationScope {
    request: u64,
    service: Option<ServiceId>,
    workspace: Option<WorkspaceKey>,
}

#[derive(Default)]
pub(crate) struct Latest {
    files_wake: Arc<files::wake::FilesWake>,
    model_wake: Arc<files::wake::FilesWake>,
    // Keep the hint live until the window takes a snapshot. A racing publish
    // can make the window’s nonblocking take miss, so it must wake it again.
    files_pending: bool,
    model: Option<Snapshot>,
    /// Keys dirtied since the last `take`, bounded by the observed scope's
    /// sessions plus locally touched keys. The UI normally takes every frame;
    /// a scope replacement clears it so it cannot grow without bound across
    /// requests, services or workspaces.
    dirty: HashSet<SessionKey>,
    reset: bool,
    scope: Option<PublicationScope>,
}

impl Latest {
    fn publish(
        &mut self,
        model: Snapshot,
        dirty: impl IntoIterator<Item = SessionKey>,
        reset: bool,
    ) {
        let scope = PublicationScope {
            request: model.request,
            service: model.service.clone(),
            workspace: model.selected.clone(),
        };
        // Publish owns scope replacement. A caller can still force a reset,
        // but it cannot accidentally merge keys from an older request,
        // service or workspace.
        let replaced = self
            .scope
            .as_ref()
            .is_some_and(|previous| previous != &scope);
        self.model = Some(model);
        if replaced || reset {
            self.dirty.clear();
        }
        self.dirty.extend(dirty);
        self.reset |= reset || replaced;
        self.scope = Some(scope);
    }

    fn take(&mut self) -> Option<Snapshot> {
        let mut model = self.model.take()?;
        self.files_pending = false;
        model.sessions_dirty = self.dirty.drain().collect();
        model.sessions_reset = std::mem::take(&mut self.reset);
        Some(model)
    }
}

/// Only nonblocking channels/atomics cross the UI boundary. Drop never joins.
pub(crate) struct Connection {
    presentation: Arc<std::sync::OnceLock<crate::persistence::client_store::ClientStore>>,
    worker_notify: Arc<tokio::sync::Notify>,
    terminal: Arc<Mutex<Option<TerminalBinding>>>,
    terminals: Arc<Mutex<TerminalRegistry>>,
    actions: Arc<Mutex<Option<Action>>>,
    latest: Arc<Mutex<Latest>>,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    local_preferences: Arc<Mutex<Option<octarium_ui_settings::preferences::LocalStateHandle>>>,
    /// The session intents' UI half; the worker holds its inbox.
    sessions: Rc<SessionMailbox>,
    /// Projection input for retained readings; the worker reprojects on change.
    locale: Arc<Mutex<SupportedLocale>>,
    panes: SyncSender<PaneIntent>,
    reading_demand: session::details::DemandSlot,
    git_demand: files::git::DemandSlot,
    #[cfg(test)]
    registry_refreshes: workspace::registry::Refreshes,
    file_creates: files::create::Owner,
    /// Project roots the user chose to register; never a selection.
    projects: SyncSender<workspace::AddProject>,
    /// Explicit "new session" presses: the workspace and the App's submission.
    creations: SyncSender<(WorkspaceKey, u64, Option<session::FirstSession>)>,
    /// Workspace-owned file buffers survive session and workspace navigation.
    editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
    /// Active workspace lanes, keyed by backend + workspace so cross-daemon
    /// image and file readers resolve the owning daemon directly.
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
}

/// Stable bindings keep receipt identity; only the workspace index is revoked
/// on reconnect. Never choose an arbitrary historical binding for reuse.
#[derive(Default)]
struct TerminalRegistry {
    bindings: HashMap<u64, TerminalBinding>,
    current: HashMap<WorkspaceKey, u64>,
    /// Logical disk identity is consumed only when allocating a fresh controller.
    restore_ids: HashMap<WorkspaceKey, octarium_domain::workspace::WorkspaceTerminalId>,
}

#[derive(Clone)]
pub(crate) struct TerminalBinding {
    /// Binding identity, not the workspace observation request.
    pub(crate) request: u64,
    pub(crate) authority_request: u64,
    pub(crate) retired: Arc<AtomicBool>,
    pub(crate) controller: octarium_ui_terminal::controller::TerminalController,
    pub(crate) scope: octarium_ui_terminal::controller::TerminalScope,
    pub(crate) opener: octarium_ui_terminal::pty::PtyOpener,
    pub(crate) agent_intent: Option<octarium_api::terminal_agents::TerminalAgentRestore>,
    // The opener holds a transport, not its acquired workspace lease.
    owner: Arc<RemoteWorkspace>,
    control_service: ServiceId,
}

struct Creation {
    request: u64,
    submission: u64,
    workspace: WorkspaceKey,
    handle: RequestHandle<CommandResult>,
    first: Option<session::FirstSession>,
    backend: BackendHandle,
}

struct Observation {
    backend: BackendHandle,
    sessions: SessionController,
    service: ServiceId,
    daemon_service: ServiceId,
    published_cursor: Option<octarium_api::identity::EventCursor>,
    details: session::details::Details,
    /// Selected sessions pre-opened from saved layout hints before the UI
    /// publishes its restored reading demand.
    pending_hints: HashSet<SessionKey>,
    /// Restore hints waiting for an accepted initial workspace snapshot.
    initial_hints: Option<Vec<SessionKey>>,
    git_overview: files::git::Observation,
    // Last field to drop: acquired transport lifetime stays on the worker.
    workspace: Arc<RemoteWorkspace>,
}

pub(in crate::runtime) enum TaskOutcome {
    WorkspaceAcquired {
        request: u64,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
        started: Instant,
        result: Result<Binding<RemoteWorkspace>, Failure>,
    },
    PreferencesReady {
        request: u64,
        workspace: WorkspaceKey,
        result: Result<Option<octarium_store::persistence::ClientStateV4>, String>,
    },
    WorkspaceGitReady {
        entries: Vec<(WorkspaceKey, snapshot::WorkspaceGitSummary)>,
    },
}

struct PendingEditorAttachment {
    request: u64,
    control: ClientControl,
    scope: FilesScope,
    workspace: Arc<RemoteWorkspace>,
}

/// Bounded automatic link recovery. It restores a link and observation only;
/// it never replays a command whose outcome was not authoritatively settled.
#[derive(Default)]
struct ReconnectState {
    attempts: u32,
    next_at: Option<Instant>,
    started: Option<Instant>,
    exhausted: bool,
}

impl ReconnectState {
    fn snapshot(&self) -> snapshot::ReconnectSnapshot {
        snapshot::ReconnectSnapshot {
            active: self.next_at.is_some(),
            attempts: self.attempts,
            exhausted: self.exhausted,
        }
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn schedule(&mut self, now: Instant) {
        const BASE: Duration = Duration::from_millis(500);
        const MAX: Duration = Duration::from_secs(30);
        const BUDGET: Duration = Duration::from_secs(300);
        const ATTEMPTS: u32 = 8;
        if self.exhausted {
            return;
        }
        let started = *self.started.get_or_insert(now);
        if self.attempts >= ATTEMPTS || now.saturating_duration_since(started) >= BUDGET {
            self.exhausted = true;
            self.next_at = None;
            return;
        }
        let factor = 1_u32 << self.attempts.min(6);
        let delay = BASE.saturating_mul(factor).min(MAX);
        self.attempts = self.attempts.saturating_add(1);
        self.next_at = Some(now + delay);
    }

    fn take_due(&mut self, now: Instant) -> bool {
        let Some(at) = self.next_at else {
            return false;
        };
        if now < at {
            return false;
        }
        self.next_at = None;
        true
    }
}

struct Worker {
    presentation: Arc<std::sync::OnceLock<crate::persistence::client_store::ClientStore>>,
    terminal: Arc<Mutex<Option<TerminalBinding>>>,
    terminals: Arc<Mutex<TerminalRegistry>>,
    editors: Arc<Mutex<HashMap<WorkspaceKey, Editor>>>,
    backend: BackendOwner,
    daemons: daemons::DaemonPool,
    actions: Arc<Mutex<Option<Action>>>,
    latest: Arc<Mutex<Latest>>,
    request: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    observation: Option<Observation>,
    model: Snapshot,
    reconnect: ReconnectState,
    /// The workspace service retained across a link failure. It is compared
    /// with the newly acquired observation so retained readings are not
    /// mistaken for a fresh service scope.
    retained_service: Option<ServiceId>,
    /// A reconnect reuses the same workspace request and keeps the previous
    /// readings until the new observation supplies an authoritative snapshot.
    retain_content: bool,
    /// The session intents' worker half: edits, dispatch, watermarks, rows.
    inbox: SessionInbox,
    warm_readings: session::details::WarmReadings,
    pending_files_changed: bool,
    viewport_cache: viewport_cache::Cache,
    bookmarks: viewport_cache::Cache,
    viewport_handoffs: viewport_cache::Previews,
    pane_intents: Receiver<PaneIntent>,
    reading_demand: session::details::DemandSlot,
    git_demand: files::git::DemandSlot,
    file_creates: files::create::Owner,
    project_roots: Receiver<workspace::AddProject>,
    creation_intents: Receiver<(WorkspaceKey, u64, Option<session::FirstSession>)>,
    /// The one original CreateSession request; it outlives navigation.
    creation: Option<Creation>,
    first_prompts: Vec<(
        u64,
        RequestHandle<CommandResult>,
        session::FirstPromptReceipt,
    )>,
    renames: HashMap<octarium_api::BackendId, rename::Job>,
    session_renames: HashMap<SessionKey, rename::Ticket>,
    closing_sessions: Vec<session::closing::SessionClose>,
    close_workspaces: HashMap<u64, session::closing::CloseAuthority>,
    workspace_lanes: Arc<WorkspaceOwner<RemoteWorkspace>>,
    // This weak handle carries no draft state or original request ownership.
    session: SessionHandle,
    draft_factory: Option<DraftFactory>,
    snapshots: HashMap<SessionKey, Arc<SessionSnapshot>>,
    retired_sessions: Vec<SessionController>,
    /// Where the app publishes its locale; read once per tick.
    locale: Arc<Mutex<SupportedLocale>>,
    locale_applied: SupportedLocale,
    local_preferences: Arc<Mutex<Option<octarium_ui_settings::preferences::LocalStateHandle>>>,
    files: Option<FileBrowser>,
    git: GitReader,
    git_status_cache: files::git::StatusCache,
    files_tree_cache: files::ReadCache<octarium_ui_files::TreeProjectionItem>,
    files_incarnation: u64,
    files_admission_error: Option<(FilesScope, String)>,
    /// Rows whose controller views the last projection actually rebuilt.
    projected_rows: usize,
    tasks: tasks::TaskRunner,
    task_outcomes: Arc<Mutex<VecDeque<TaskOutcome>>>,
    pending_editor: Option<PendingEditorAttachment>,
    pending_preferences: Option<(
        u64,
        WorkspaceKey,
        Result<Option<octarium_store::persistence::ClientStateV4>, String>,
    )>,
    git_probe_key: Option<Vec<(WorkspaceKey, std::path::PathBuf)>>,
    /// When the last workspace-fact sweep started. Repository facts change
    /// outside this client (a branch switch in a terminal), so the cached key
    /// alone cannot keep the navigator honest.
    git_probe_at: Option<std::time::Instant>,
}

impl Connection {
    pub(crate) fn wake_worker(&self) {
        self.worker_notify.notify_one();
    }

    pub(crate) fn load_daemon_profiles(
        &self,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| daemons::Command::LoadProfiles { result })
    }

    pub(crate) fn edit_daemon_profiles(
        &self,
        revision: u64,
        change: ProfileChange,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        self.daemon_profiles(|result| daemons::Command::EditProfiles {
            revision,
            change,
            result,
        })
    }

    fn daemon_profiles(
        &self,
        command: impl FnOnce(
            mpsc::SyncSender<Result<crate::daemon::ProfileCatalog, String>>,
        ) -> daemons::Command,
    ) -> Result<Receiver<Result<crate::daemon::ProfileCatalog, String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::Daemons(command(sender)))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    /// Connect a registered daemon profile inside the worker without touching UI threads.
    #[allow(dead_code)]
    pub(crate) fn connect_daemon(
        &self,
        id: crate::daemon::ProfileId,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::Daemons(daemons::Command::Connect {
                id,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[allow(dead_code)]
    pub(crate) fn add_daemon_url(
        &self,
        id: crate::daemon::ProfileId,
        label: String,
        url: String,
    ) -> Result<Receiver<Result<(), String>>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::Daemons(daemons::Command::AddUrlAndConnect {
                id,
                label,
                url,
                result: sender,
            }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(receiver)
    }

    #[allow(dead_code)]
    pub(crate) fn disconnect_daemon(&self, id: crate::daemon::ProfileId) -> Result<(), String> {
        self.panes
            .try_send(PaneIntent::Daemons(daemons::Command::Disconnect { id }))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn reload_daemons(&self) -> Result<(), String> {
        self.panes
            .try_send(PaneIntent::Daemons(daemons::Command::Reload))
            .map_err(|_| "Daemon command mailbox busy or unavailable".to_string())?;
        self.wake_worker();
        Ok(())
    }
}

#[cfg(test)]
mod latest_tests {
    use octarium_api::BackendId;
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    fn key(name: &str) -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("latest").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        }
    }

    #[test]
    fn coalesced_publications_union_dirty_keys_until_taken() {
        let mut latest = Latest::default();
        latest.publish(Snapshot::connecting(1), [key("a")], false);
        latest.publish(Snapshot::connecting(1), [key("b")], false);
        let model = latest.take().expect("published model");
        let mut dirty = model.sessions_dirty;
        dirty.sort_by_key(|key| key.session.to_string());
        assert_eq!(dirty, vec![key("a"), key("b")]);
        assert!(!model.sessions_reset);
        assert!(latest.take().is_none());
    }

    #[test]
    fn a_new_request_clears_dirty_keys_even_without_a_callers_reset() {
        let mut latest = Latest::default();
        latest.publish(Snapshot::connecting(1), [key("old")], false);
        latest.publish(Snapshot::connecting(2), [key("new")], false);
        let model = latest.take().expect("published model");
        assert_eq!(model.sessions_dirty, vec![key("new")]);
        assert!(model.sessions_reset);
    }

    #[test]
    fn service_or_workspace_replacement_clears_dirty_keys() {
        let mut first = Snapshot::connecting(1);
        first.service = Some(ServiceId {
            backend: BackendId::parse("first").unwrap(),
            epoch: 1,
        });
        first.selected = Some(WorkspaceKey {
            backend: BackendId::parse("first").unwrap(),
            workspace: WorkspaceId::parse("first").unwrap(),
        });
        let mut latest = Latest::default();
        latest.publish(first, [key("old")], false);

        let mut second = Snapshot::connecting(1);
        second.service = Some(ServiceId {
            backend: BackendId::parse("second").unwrap(),
            epoch: 1,
        });
        second.selected = Some(WorkspaceKey {
            backend: BackendId::parse("second").unwrap(),
            workspace: WorkspaceId::parse("second").unwrap(),
        });
        latest.publish(second, [key("new")], false);
        let model = latest.take().expect("published model");
        assert_eq!(model.sessions_dirty, vec![key("new")]);
        assert!(model.sessions_reset);
    }

    #[test]
    fn replacement_scope_discards_keys_from_the_previous_scope() {
        let mut latest = Latest::default();
        latest.publish(Snapshot::connecting(1), [key("old")], false);
        latest.publish(Snapshot::connecting(2), [key("new")], true);
        let model = latest.take().expect("published model");
        assert_eq!(model.sessions_dirty, vec![key("new")]);
        assert!(model.sessions_reset);
    }
}

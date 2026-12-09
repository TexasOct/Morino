//! Window view model: an accepted worker publication plus local presentation.
//! Local navigation, editor state and errors do not mutate worker facts.
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_files::{browser::FilesView, view::FilesModel};
pub(in crate::nsh) use octarium_ui_git::reader::WorkspaceGitSummary;
use octarium_ui_sessions::{
    composer::state::ComposerModel, controller::mailbox::Watermarks, reading::row::SessionRow,
};

// Registry row contract for the existing draft and sidebar views.
use crate::runtime::snapshot::Status as ObservedStatus;
pub(in crate::nsh) use crate::runtime::snapshot::{
    ATTACHED_DAEMON_ROW, DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState,
    ProjectRow, Snapshot, WorkspaceRow,
};
use octarium_ui_runtime::reconnect::ReconnectSnapshot;
use octarium_ui_sessions::reading::history::projection::HistoryView;
pub(in crate::nsh) use octarium_ui_sessions::window::tab::SessionTabSnapshot;
use octarium_ui_workspace::window::HostFacts;

/// The connection fact the host pill states. The UI renders it in the current
/// locale; the session count is read live from the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Connecting,
    WorkerUnavailable,
    NoWorkspaces,
    SelectWorkspace,
    OpeningWorkspace,
    Observing,
    ObservationUnavailable,
    ProjectAdded(String),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Model {
    pub(crate) request: u64,
    /// Processing watermarks of the composer's submissions, from the session
    /// inbox. Processing, never success.
    pub(crate) watermarks: Watermarks,
    pub(crate) service: Option<octarium_api::ServiceId>,
    /// Control bootstrap authority for registry navigation, not observation IO.
    pub(crate) registry_service: Option<octarium_api::ServiceId>,
    pub(crate) registry_request: Option<u64>,
    pub(crate) member_activity: std::sync::Arc<
        std::collections::HashMap<WorkspaceKey, octarium_api::observe::summary::WorkspaceActivity>,
    >,
    pub(crate) registry_version: Option<octarium_api::snapshots::RegistryVersion>,
    pub(crate) archive: octarium_ui_workspace::snapshot::ArchiveView,
    pub(crate) status: Status,
    pub(crate) error: Option<String>,
    pub(crate) connected: bool,
    pub(crate) link_health: Option<crate::LinkHealthSnapshot>,
    pub(crate) reconnect: ReconnectSnapshot,
    /// Last admitted handshake metadata; never grants connection authority.
    pub(crate) server_hostname: Option<String>,
    pub(crate) daemons: Vec<DaemonRow>,
    pub(crate) projects: Vec<ProjectRow>,
    pub(crate) workspaces: Vec<WorkspaceRow>,
    pub(crate) selected: Option<WorkspaceKey>,
    pub(crate) files: FilesView,
    pub(crate) active_file: Option<octarium_domain::workspace::WorkspaceFileId>,
    pub(crate) files_composing: bool,
    pub(crate) sessions: Vec<SessionRow>,
    /// Native session facts changed since the last publication. Only these
    /// rows rebuild their row and tab views; unchanged rows share their Arc.
    pub(crate) sessions_dirty: Vec<octarium_api::SessionKey>,
    /// The whole session scope was replaced (service or workspace), so every
    /// retained row and tab is stale regardless of its revision.
    pub(crate) sessions_reset: bool,
    pub(crate) history: std::collections::HashMap<octarium_api::SessionKey, HistoryView>,
    pub(crate) viewport_previews: octarium_ui_sessions::reading::viewport_cache::Previews,
    pub(crate) viewport_handoffs: octarium_ui_sessions::reading::viewport_cache::Handoffs,
    pub(crate) session_tabs:
        std::collections::HashMap<octarium_api::SessionKey, SessionTabSnapshot>,
    /// The App submission whose CreateSession request is still open.
    pub(crate) creating: Option<u64>,
    /// The latest created session and the submission that asked for it.
    pub(crate) created: Option<(u64, octarium_api::SessionKey)>,
    /// The latest submission the worker settled: refused, created or failed.
    pub(crate) creation_settled: u64,
}

/// One frame's observation identity, copied out of the model.
///
/// A plugin may write the model signal during the same frame, so the facts
/// cannot borrow it. `service` and `selected` are the two non-`Copy` fields and
/// are cloned once per frame.
pub(crate) struct Facts {
    request: u64,
    service: Option<ServiceId>,
    selected: Option<WorkspaceKey>,
    connected: bool,
    observing: bool,
}

impl Facts {
    pub(crate) fn of(model: &Model) -> Self {
        Self {
            request: model.request,
            service: model.service.clone(),
            selected: model.selected.clone(),
            connected: model.connected,
            observing: model.status == Status::Observing,
        }
    }

    pub(crate) fn host(&self, accepted_snapshot: bool) -> HostFacts<'_> {
        HostFacts {
            request: self.request,
            service: self.service.as_ref(),
            selected: self.selected.as_ref(),
            connected: self.connected,
            observing: self.observing,
            accepted_snapshot,
        }
    }
}

impl Model {
    pub(crate) fn observed_scope(&self) -> Option<(&ServiceId, &WorkspaceKey)> {
        self.service
            .as_ref()
            .zip(self.selected.as_ref())
            .filter(|_| self.connected)
    }

    pub(super) fn workspace_observation(&self) -> Option<(u64, &WorkspaceKey, &ServiceId)> {
        if self.status != Status::Observing {
            return None;
        }
        let (service, workspace) = self.observed_scope()?;
        Some((self.request, workspace, service))
    }

    /// Live title and mark win once known. A cold-open row can precede its saved
    /// title, so a placeholder on that row must not erase the display fallback.
    /// The tab's merged close title and identity mark: an observed row wins
    /// unless it is still loading history, and a saved label fills a cold or
    /// unnamed session. The merge rules live in `octarium-ui-sessions`.
    pub(in crate::nsh) fn session_tab_label(
        &self,
        key: &octarium_api::SessionKey,
        cached: Option<&octarium_domain::workspace::SessionTabLabel>,
    ) -> (String, Option<&'static octarium_ui_theme::brand::AgentMark>) {
        self.session_tab_facts(key, cached).merged()
    }

    /// The exact facts one session tab merges, for callers that need the
    /// feature's presentation rather than just the merged title.
    pub(in crate::nsh) fn session_tab_facts(
        &self,
        key: &octarium_api::SessionKey,
        cached: Option<&octarium_domain::workspace::SessionTabLabel>,
    ) -> octarium_ui_sessions::window::tab::SessionTabFacts {
        let settings = self.session_tabs.get(key).map(|facts| {
            octarium_ui_sessions::window::tab::SettingsFacts {
                agent: facts.settings_agent.clone(),
                history_loading: facts.history_loading,
            }
        });
        octarium_ui_sessions::window::tab::SessionTabFacts::from_host(
            self.sessions
                .iter()
                .find(|row| &row.key == key)
                .map(|row| row.title.clone()),
            settings,
            cached.map(|label| octarium_ui_sessions::window::tab::SavedLabel {
                title: label.title.clone(),
                agent: label.agent,
            }),
        )
    }

    /// Whether this projection still belongs to the captured workspace registry.
    pub(crate) fn matches_registry(&self, request: u64, service: &ServiceId) -> bool {
        self.connected
            && self.request == request
            && self.registry_request == Some(request)
            && self.registry_service.as_ref() == Some(service)
    }

    /// The retained draft can target a connected host without switching the visible workspace.
    pub(crate) fn draft_service(&self, backend: &octarium_api::BackendId) -> Option<&ServiceId> {
        if !self.connected {
            return None;
        }
        self.daemons
            .iter()
            .find_map(|host| {
                host.service
                    .as_ref()
                    .filter(|service| host.connected && &service.backend == backend)
            })
            .or_else(|| {
                self.registry_service.as_ref().filter(|service| {
                    &service.backend == backend && self.matches_registry(self.request, service)
                })
            })
    }

    pub(crate) fn workspace_project_archived(&self, workspace: &WorkspaceKey) -> bool {
        self.workspaces
            .iter()
            .find(|row| &row.key == workspace)
            .is_some_and(|row| {
                self.projects
                    .iter()
                    .any(|project| project.id == row.project_id && project.archived)
            })
    }

    pub(crate) fn draft_projects(&self, service: &ServiceId) -> Option<&[ProjectRow]> {
        if self.draft_service(&service.backend) != Some(service) {
            return None;
        }
        if self.matches_registry(self.request, service) {
            return Some(crate::runtime::snapshot::active_projects(&self.projects));
        }
        self.daemons
            .iter()
            .find(|host| host.connected && host.service.as_ref() == Some(service))
            .map(|host| crate::runtime::snapshot::active_projects(&host.projects))
    }

    pub(crate) fn connecting(request: u64) -> Self {
        Snapshot::connecting(request).into()
    }

    pub(super) fn apply_sessions(
        &mut self,
        data: octarium_ui_sessions::runtime::SessionsPublication,
        preserve_existing_error: bool,
    ) {
        self.watermarks = data.watermarks;
        self.sessions = data.sessions;
        self.sessions_dirty = data.sessions_dirty;
        self.sessions_reset = data.sessions_reset;
        self.history = data.history;
        self.viewport_previews = data.viewport_previews;
        self.viewport_handoffs = data.viewport_handoffs;
        self.session_tabs = data.session_tabs;
        self.creating = data.creating;
        self.created = data.created;
        self.creation_settled = data.creation_settled;
        if preserve_existing_error {
            if self.error.is_none() {
                self.error = data.error;
            }
        } else if let Some(error) = data.error {
            self.error = Some(error);
        }
    }
}

impl From<Snapshot> for Model {
    fn from(snapshot: Snapshot) -> Self {
        let Snapshot {
            request,
            service,
            registry_service,
            registry_request,
            member_activity,
            registry_version,
            archive,
            status,
            error,
            connected,
            link_health,
            reconnect,
            server_hostname,
            daemons,
            projects,
            workspaces,
            selected,
        } = snapshot;
        Self {
            request,
            watermarks: Default::default(),
            service,
            registry_service,
            registry_request,
            member_activity,
            registry_version,
            archive,
            status: status.into(),
            error,
            connected,
            link_health,
            reconnect,
            server_hostname,
            daemons,
            projects,
            workspaces,
            selected,
            files: FilesView::default(),
            sessions: Default::default(),
            sessions_dirty: Default::default(),
            sessions_reset: false,
            history: Default::default(),
            viewport_previews: Default::default(),
            viewport_handoffs: Default::default(),
            session_tabs: Default::default(),
            creating: None,
            created: None,
            creation_settled: 0,
            active_file: None,
            files_composing: false,
        }
    }
}

impl From<ObservedStatus> for Status {
    fn from(status: ObservedStatus) -> Self {
        match status {
            ObservedStatus::Connecting => Self::Connecting,
            ObservedStatus::NoWorkspaces => Self::NoWorkspaces,
            ObservedStatus::SelectWorkspace => Self::SelectWorkspace,
            ObservedStatus::OpeningWorkspace => Self::OpeningWorkspace,
            ObservedStatus::Observing => Self::Observing,
            ObservedStatus::ObservationUnavailable => Self::ObservationUnavailable,
            ObservedStatus::ProjectAdded(name) => Self::ProjectAdded(name),
        }
    }
}

/// The composer reads the same published model the app does.
impl ComposerModel for Model {
    fn request(&self) -> u64 {
        self.request
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn workspace(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    fn service(&self) -> Option<&ServiceId> {
        self.service.as_ref()
    }

    fn sessions(&self) -> &[SessionRow] {
        &self.sessions
    }

    fn permission_submission(&self) -> u64 {
        self.watermarks.permission
    }

    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

/// The Files panes read the same published model the app does.
impl FilesModel for Model {
    fn active_file(&self) -> Option<&octarium_domain::workspace::WorkspaceFileId> {
        self.active_file.as_ref()
    }
    fn files_composing(&self) -> bool {
        self.files_composing
    }
    fn request(&self) -> u64 {
        self.request
    }

    fn connected(&self) -> bool {
        self.connected
    }

    fn selected(&self) -> Option<&WorkspaceKey> {
        self.selected.as_ref()
    }

    fn files(&self) -> &FilesView {
        &self.files
    }
}

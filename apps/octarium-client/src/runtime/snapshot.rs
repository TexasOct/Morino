//! Worker-owned publication facts. Native display state and presentation-only
//! errors never enter the mailbox or the worker's authority checks.
use octarium_api::{BackendId, ServiceId, WorkspaceKey, snapshots::RegistrySnapshot};
use octarium_ui_files::browser::FilesView;
use octarium_ui_git::reader::GitView;
pub(crate) use octarium_ui_git::reader::WorkspaceGitSummary;
use octarium_ui_sessions::{controller::mailbox::Watermarks, row::SessionRow};

pub(crate) use octarium_ui_sessions::tab::SessionTabSnapshot;

pub(crate) use octarium_client_workspace::registry::{ProjectRow, WorkspaceRow};

/// Connection-recovery progress published to the UI without leaking timer internals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReconnectSnapshot {
    pub(crate) active: bool,
    pub(crate) attempts: u32,
    pub(crate) exhausted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DaemonEndpointSummary {
    Unix { socket: std::path::PathBuf },
    Remote { host: String, port: u16 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum MemberFeedState {
    #[default]
    Unknown,
    Live,
    Stale,
}

pub(crate) const LOCAL_DAEMON_ROW: &str = ":primary";
pub(crate) const ATTACHED_DAEMON_ROW: &str = ":attached";

/// Independent status and host-scoped registry for one daemon connection.
/// Projects on different daemons never merge even when paths or titles match.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct DaemonRow {
    pub(crate) id: Option<crate::daemon::ProfileId>,
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) primary: bool,
    pub(crate) endpoint: DaemonEndpointSummary,
    pub(crate) service: Option<ServiceId>,
    pub(crate) hostname: Option<String>,
    pub(crate) verified_backend: Option<octarium_api::BackendId>,
    pub(crate) connecting: bool,
    pub(crate) connected: bool,
    pub(crate) connect_supported: bool,
    pub(crate) member_feed: MemberFeedState,
    pub(crate) link_health: Option<crate::LinkHealthSnapshot>,
    pub(crate) reconnect: ReconnectSnapshot,
    pub(crate) error: Option<String>,
    pub(crate) registry_version: Option<octarium_api::snapshots::RegistryVersion>,
    pub(crate) projects: Vec<ProjectRow>,
    pub(crate) workspaces: Vec<WorkspaceRow>,
}

/// Connection and workspace observation status; the window owns its copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Connecting,
    NoWorkspaces,
    SelectWorkspace,
    OpeningWorkspace,
    Observing,
    ObservationUnavailable,
    ProjectAdded(String),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Snapshot {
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
    pub(crate) archive: super::archive::ArchiveView,
    pub(crate) registry_version: Option<octarium_api::snapshots::RegistryVersion>,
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
    pub(crate) git: GitView,
    pub(crate) workspace_git: std::collections::HashMap<WorkspaceKey, WorkspaceGitSummary>,
    pub(crate) sessions: Vec<SessionRow>,
    /// Native session facts changed since the last publication. Only these
    /// rows rebuild their row and tab views; unchanged rows share their Arc.
    pub(crate) sessions_dirty: Vec<octarium_api::SessionKey>,
    /// The whole session scope was replaced (service or workspace), so every
    /// retained row and tab is stale regardless of its revision.
    pub(crate) sessions_reset: bool,
    pub(crate) history: std::collections::HashMap<
        octarium_api::SessionKey,
        octarium_ui_sessions::history::projection::HistoryView,
    >,
    pub(crate) viewport_previews: super::viewport_cache::Previews,
    pub(crate) viewport_handoffs: super::viewport_cache::Handoffs,
    pub(crate) session_tabs:
        std::collections::HashMap<octarium_api::SessionKey, SessionTabSnapshot>,
    /// The App submission whose CreateSession request is still open.
    pub(crate) creating: Option<u64>,
    /// The latest created session and the submission that asked for it.
    pub(crate) created: Option<(u64, octarium_api::SessionKey)>,
    /// The latest submission the worker settled: refused, created or failed.
    pub(crate) creation_settled: u64,
}

impl Snapshot {
    pub(super) fn observed_scope(&self) -> Option<(&ServiceId, &WorkspaceKey)> {
        self.service
            .as_ref()
            .zip(self.selected.as_ref())
            .filter(|_| self.connected)
    }

    /// Whether this projection still belongs to the captured workspace registry.
    pub(super) fn matches_registry(&self, request: u64, service: &ServiceId) -> bool {
        self.connected
            && self.request == request
            && self.registry_request == Some(request)
            && self.registry_service.as_ref() == Some(service)
    }

    #[allow(dead_code)]
    pub(crate) fn daemon_for_backend(&self, backend: &BackendId) -> Option<&DaemonRow> {
        self.daemons.iter().find(|daemon| {
            daemon
                .service
                .as_ref()
                .is_some_and(|s| &s.backend == backend)
        })
    }

    #[allow(dead_code)]
    pub(crate) fn projects_for_backend(&self, backend: &BackendId) -> &[ProjectRow] {
        self.daemon_for_backend(backend)
            .map(|daemon| daemon.projects.as_slice())
            .unwrap_or_else(|| {
                if self
                    .registry_service
                    .as_ref()
                    .is_some_and(|s| &s.backend == backend)
                {
                    self.projects.as_slice()
                } else {
                    &[]
                }
            })
    }

    pub(crate) fn connecting(request: u64) -> Self {
        Self {
            request,
            watermarks: Watermarks::default(),
            service: None,
            registry_service: None,
            member_activity: Default::default(),
            registry_request: None,
            registry_version: None,
            archive: Default::default(),
            status: Status::Connecting,
            error: None,
            connected: false,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            server_hostname: None,
            daemons: Vec::new(),
            projects: Vec::new(),
            workspaces: Vec::new(),
            selected: None,
            files: Default::default(),
            git: Default::default(),
            workspace_git: Default::default(),
            sessions: Vec::new(),
            sessions_dirty: Vec::new(),
            sessions_reset: false,
            history: Default::default(),
            viewport_previews: Default::default(),
            viewport_handoffs: Default::default(),
            session_tabs: Default::default(),
            creating: None,
            created: None,
            creation_settled: 0,
        }
    }

    pub(super) fn registry(
        &mut self,
        backend: &octarium_api::BackendId,
        registry: &RegistrySnapshot,
    ) {
        self.registry_version = registry.version.clone();
        let (projects, workspaces) = project_registry_rows(backend, registry);
        self.projects = projects;
        self.workspaces = workspaces;
    }
}

pub(crate) use octarium_client_workspace::registry::{active_projects, project_registry_rows};

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;

    use super::*;

    #[test]
    fn registry_projection_requires_connection_request_and_exact_service() {
        let service = ServiceId {
            backend: BackendId::parse("registry-test").unwrap(),
            epoch: 7,
        };
        let mut model = Snapshot::connecting(42);
        model.registry_service = Some(service.clone());
        model.registry_request = Some(42);
        assert!(!model.matches_registry(42, &service));

        model.connected = true;
        assert!(model.matches_registry(42, &service));
        assert!(!model.matches_registry(41, &service));
        let previous_service = ServiceId {
            epoch: 6,
            ..service.clone()
        };
        assert!(!model.matches_registry(42, &previous_service));

        model.registry_request = Some(41);
        assert!(!model.matches_registry(42, &service));
    }

    #[test]
    fn registry_publication_preserves_workspace_selection() {
        let backend = BackendId::parse("registry-test").unwrap();
        let selected = WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("selected").unwrap(),
        };
        let mut model = Snapshot::connecting(42);
        model.selected = Some(selected.clone());
        model.registry(&backend, &RegistrySnapshot::default());
        assert_eq!(model.selected, Some(selected));
    }
}

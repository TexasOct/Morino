//! Window view model: an accepted worker publication plus local presentation.
//! Local navigation, editor state and errors do not mutate worker facts.
use octarium_api::{ServiceId, WorkspaceKey};
/// What the shell shows about one workspace's Git state.
///
/// The window owns this shape; the Git feature fills it. A shell view reads the
/// summary and never names a Git reader type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::nsh) struct WorkspaceGitSummary {
    pub branch: Option<String>,
    pub worktree: std::path::PathBuf,
    pub linked_worktree: bool,
}

impl From<octarium_ui_git::reader::WorkspaceGitSummary> for WorkspaceGitSummary {
    fn from(summary: octarium_ui_git::reader::WorkspaceGitSummary) -> Self {
        Self {
            branch: summary.branch,
            worktree: summary.worktree,
            linked_worktree: summary.linked_worktree,
        }
    }
}
// Registry row contract for the existing draft and sidebar views.
use crate::runtime::snapshot::Status as ObservedStatus;
pub(in crate::nsh) use crate::runtime::snapshot::{
    ATTACHED_DAEMON_ROW, DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState,
    ProjectRow, Snapshot, WorkspaceRow,
};
use octarium_ui_runtime::reconnect::ReconnectSnapshot;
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
}

/// One frame's observation identity, copied out of the model.
///
/// A plugin may write the model signal during the same frame, so the facts
/// cannot borrow it. `service` and `selected` are the two non-`Copy` fields and
/// are cloned once per frame.
pub(crate) struct Facts {
    pub(crate) request: u64,
    pub(crate) service: Option<ServiceId>,
    pub(crate) selected: Option<WorkspaceKey>,
    pub(crate) connected: bool,
    pub(crate) observing: bool,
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

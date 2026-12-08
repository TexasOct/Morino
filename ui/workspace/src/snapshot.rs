//! Worker-owned publication facts. Native display state and presentation-only
//! errors never enter the mailbox or the worker's authority checks.

use std::{collections::HashMap, sync::Arc};

pub use crate::registry::{ProjectRow, WorkspaceRow, active_projects, project_registry_rows};
use octarium_api::{
    BackendId, ServiceId, WorkspaceKey,
    snapshots::{RegistrySnapshot, RegistryVersion},
};
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition};
use octarium_ui_ipc::outbound::LinkHealthSnapshot;

use octarium_ui_runtime::profile::ProfileId;
pub(crate) use octarium_ui_runtime::reconnect::ReconnectSnapshot;

#[derive(Clone, Default, PartialEq)]
pub struct ArchiveView {
    pub scope: Option<(u64, ServiceId)>,
    pub version: Option<RegistryVersion>,
    pub rows: Vec<WorkspaceDefinition>,
    pub error: Option<String>,
    pub deselected: Option<WorkspaceKey>,
}

pub struct RemoveProject {
    pub request: u64,
    pub service: ServiceId,
    pub project: ProjectId,
    pub version: RegistryVersion,
}

pub enum HostChange {
    Name(String),
    ProjectArchived { project: ProjectId, archived: bool },
    ProjectName { project: ProjectId, name: String },
    RegisterProject(std::path::PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonEndpointSummary {
    Unix { socket: std::path::PathBuf },
    Remote { host: String, port: u16 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MemberFeedState {
    #[default]
    Unknown,
    Live,
    Stale,
}

pub const LOCAL_DAEMON_ROW: &str = ":primary";
pub const ATTACHED_DAEMON_ROW: &str = ":attached";

/// Independent status and host-scoped registry for one daemon connection.
/// Projects on different daemons never merge even when paths or titles match.
#[derive(Clone, PartialEq, Eq)]
pub struct DaemonRow {
    pub id: Option<ProfileId>,
    pub key: String,
    pub label: String,
    pub primary: bool,
    pub endpoint: DaemonEndpointSummary,
    pub service: Option<ServiceId>,
    pub hostname: Option<String>,
    pub verified_backend: Option<BackendId>,
    pub connecting: bool,
    pub connected: bool,
    pub connect_supported: bool,
    pub member_feed: MemberFeedState,
    pub link_health: Option<LinkHealthSnapshot>,
    pub reconnect: ReconnectSnapshot,
    pub error: Option<String>,
    pub registry_version: Option<RegistryVersion>,
    pub projects: Vec<ProjectRow>,
    pub workspaces: Vec<WorkspaceRow>,
}

/// Connection and workspace observation status; the window owns its copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    NoWorkspaces,
    SelectWorkspace,
    OpeningWorkspace,
    Observing,
    ObservationUnavailable,
    ProjectAdded(String),
}

#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub request: u64,
    pub service: Option<ServiceId>,
    /// Control bootstrap authority for registry navigation, not observation IO.
    pub registry_service: Option<ServiceId>,
    pub registry_request: Option<u64>,
    pub member_activity:
        Arc<HashMap<WorkspaceKey, octarium_api::observe::summary::WorkspaceActivity>>,
    pub archive: ArchiveView,
    pub registry_version: Option<RegistryVersion>,
    pub status: Status,
    pub error: Option<String>,
    pub connected: bool,
    pub link_health: Option<LinkHealthSnapshot>,
    pub reconnect: ReconnectSnapshot,
    /// Last admitted handshake metadata; never grants connection authority.
    pub server_hostname: Option<String>,
    pub daemons: Vec<DaemonRow>,
    pub projects: Vec<ProjectRow>,
    pub workspaces: Vec<WorkspaceRow>,
    pub selected: Option<WorkspaceKey>,
}

impl Snapshot {
    /// Whether this projection still belongs to the captured workspace registry.
    pub fn matches_registry(&self, request: u64, service: &ServiceId) -> bool {
        self.connected
            && self.request == request
            && self.registry_request == Some(request)
            && self.registry_service.as_ref() == Some(service)
    }

    pub fn daemon_for_backend(&self, backend: &BackendId) -> Option<&DaemonRow> {
        self.daemons.iter().find(|daemon| {
            daemon
                .service
                .as_ref()
                .is_some_and(|s| &s.backend == backend)
        })
    }

    pub fn projects_for_backend(&self, backend: &BackendId) -> &[ProjectRow] {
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

    pub fn connecting(request: u64) -> Self {
        Self {
            request,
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
        }
    }

    pub fn registry(&mut self, backend: &BackendId, registry: &RegistrySnapshot) {
        self.registry_version = registry.version.clone();
        let (projects, workspaces) = project_registry_rows(backend, registry);
        self.projects = projects;
        self.workspaces = workspaces;
    }
}

/// The latest published core model. `take` moves it out so coalescing never
/// blocks the UI thread.
#[derive(Default)]
pub struct Latest {
    pub model_wake: Arc<tokio::sync::Notify>,
    pub model: Option<Snapshot>,
}

impl Latest {
    pub fn publish(&mut self, model: Snapshot) {
        self.model = Some(model);
    }

    pub fn take(&mut self) -> Option<Snapshot> {
        self.model.take()
    }
}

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

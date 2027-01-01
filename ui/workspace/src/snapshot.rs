//! Worker-owned publication facts. Native display state and presentation-only
//! errors never enter the mailbox or the worker's authority checks.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use morino_api::{
    BackendId, ServiceId, SessionKey, WorkspaceKey,
    notifications::{NotificationBaseline, NotificationDelta},
    observe::summary::{MemberSummary, WorkspaceActivity},
    snapshots::{RegistrySnapshot, RegistryVersion},
};
use morino_domain::workspace::{ProjectId, WorkspaceDefinition};
pub(crate) use morino_ui_core::runtime::reconnect::ReconnectSnapshot;
use morino_ui_core::{ipc::outbound::LinkHealthSnapshot, runtime::profile::ProfileId};
use morino_wire::{host_agents::WireHostAgentsSnapshot, surface::WireSurfaceSnapshot};
use tokio::sync::Notify;

pub use crate::registry::{ProjectRow, WorkspaceRow, active_projects, project_registry_rows};

#[derive(Clone, PartialEq)]
pub struct HostArchive {
    pub service: ServiceId,
    pub version: RegistryVersion,
    pub rows: Vec<WorkspaceDefinition>,
}

#[derive(Clone, Default, PartialEq)]
pub struct ArchiveView {
    pub scope: Option<(u64, ServiceId)>,
    pub version: Option<RegistryVersion>,
    pub rows: Vec<WorkspaceDefinition>,
    pub hosts: Vec<HostArchive>,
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
    RegisterProject(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DaemonEndpointSummary {
    Unix {
        socket: PathBuf,
    },
    Remote {
        host: String,
        port: u16,
    },
    PairedTls {
        host: String,
        port: u16,
        device_id: String,
    },
}

impl DaemonEndpointSummary {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Unix { .. })
    }

    pub fn supports_host_pairing(&self) -> bool {
        matches!(self, Self::Unix { .. } | Self::PairedTls { .. })
    }

    pub fn paired_device_id(&self) -> Option<&str> {
        match self {
            Self::PairedTls { device_id, .. } => Some(device_id.as_str()),
            Self::Unix { .. } | Self::Remote { .. } => None,
        }
    }

    pub fn remote_address(&self) -> Option<(&str, u16)> {
        match self {
            Self::Remote { host, port } | Self::PairedTls { host, port, .. } => {
                Some((host.as_str(), *port))
            }
            Self::Unix { .. } => None,
        }
    }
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
    pub can_manage_host: bool,
    pub can_manage_pairing: bool,
    pub member_feed: MemberFeedState,
    pub link_health: Option<LinkHealthSnapshot>,
    pub reconnect: ReconnectSnapshot,
    pub error: Option<String>,
    pub color: Option<String>,
    pub app_version: Option<String>,
    pub install_mode: Option<String>,
    pub can_upgrade: bool,
    pub update_channel: Option<String>,
    pub upstream_auth_endpoint_id: Option<String>,
    pub upstream_auth_label: Option<String>,
    pub upstream_auth_url: Option<String>,
    pub registry_version: Option<RegistryVersion>,
    pub projects: Vec<ProjectRow>,
    pub workspaces: Vec<WorkspaceRow>,
}

pub fn workspace_activity_rank(activity: Option<&WorkspaceActivity>) -> (u8, Reverse<usize>) {
    use morino_api::observe::summary::Activity;
    match activity {
        Some(row) => match row.activity {
            Activity::NeedsAttention => (0, Reverse(row.running)),
            Activity::Active => (1, Reverse(row.running)),
            Activity::Error => (2, Reverse(row.running)),
            Activity::Completed => (3, Reverse(row.running)),
            Activity::Idle | Activity::Unknown => (4, Reverse(0)),
        },
        None => (4, Reverse(0)),
    }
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

/// One sequenced notification delta preserved across coalesced `Snapshot` publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SequencedNotificationDelta {
    pub seq: u64,
    pub backend: BackendId,
    pub delta: NotificationDelta,
}

#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub request: u64,
    pub service: Option<ServiceId>,
    /// Control bootstrap authority for registry navigation, not observation IO.
    pub registry_service: Option<ServiceId>,
    pub registry_request: Option<u64>,
    pub member_activity: Arc<HashMap<WorkspaceKey, WorkspaceActivity>>,
    pub member_summaries: Arc<HashMap<SessionKey, MemberSummary>>,
    pub populated_workspaces: Arc<HashSet<WorkspaceKey>>,
    pub surface_snapshots: Arc<HashMap<BackendId, Arc<WireSurfaceSnapshot>>>,
    pub surface_sync_backends: Arc<HashSet<BackendId>>,
    pub host_agents_snapshots: Arc<HashMap<BackendId, Arc<WireHostAgentsSnapshot>>>,
    pub host_agents_sync_backends: Arc<HashSet<BackendId>>,
    pub notification_baselines: Arc<HashMap<BackendId, Arc<NotificationBaseline>>>,
    pub notification_deltas: Arc<Vec<SequencedNotificationDelta>>,
    /// DEPRECATED(notifications-legacy): capability cutover flag disabling
    /// legacy client-side notification inference for daemons advertising `notifications.v1`.
    pub authoritative_notification_backends: Arc<HashSet<BackendId>>,
    pub push_supported_backends: Arc<HashSet<BackendId>>,
    pub revalidate_seq: u64,
    pub route_sync_seq: u64,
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

    pub fn workspaces_for_backend(&self, backend: &BackendId) -> &[WorkspaceRow] {
        self.daemon_for_backend(backend)
            .map(|daemon| daemon.workspaces.as_slice())
            .unwrap_or_else(|| {
                if self
                    .registry_service
                    .as_ref()
                    .is_some_and(|s| &s.backend == backend)
                {
                    self.workspaces.as_slice()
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
            member_summaries: Default::default(),
            populated_workspaces: Default::default(),
            surface_snapshots: Default::default(),
            surface_sync_backends: Default::default(),
            host_agents_snapshots: Default::default(),
            host_agents_sync_backends: Default::default(),
            notification_baselines: Default::default(),
            notification_deltas: Default::default(),
            authoritative_notification_backends: Default::default(),
            push_supported_backends: Default::default(),
            revalidate_seq: 0,
            route_sync_seq: 0,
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
        self.populated_workspaces = Arc::new(
            registry
                .workspaces
                .iter()
                .filter(|ws| !ws.session_ids.is_empty())
                .map(|ws| WorkspaceKey {
                    backend: backend.clone(),
                    workspace: ws.id.clone(),
                })
                .collect(),
        );
        self.projects = projects;
        self.workspaces = workspaces;
    }

    pub fn current_registry_scope(&self) -> Option<(u64, ServiceId)> {
        let service = self.registry_service.as_ref()?;
        self.matches_registry(self.request, service)
            .then(|| (self.request, service.clone()))
    }

    pub fn archive_scope(&self) -> Option<(u64, ServiceId)> {
        self.current_registry_scope().or_else(|| {
            self.daemons
                .iter()
                .find_map(|d| d.connected.then(|| d.service.clone()).flatten())
                .map(|service| (self.request, service))
        })
    }

    pub fn can_manage_archive_for(&self, request: u64, service: &ServiceId) -> bool {
        self.matches_registry(request, service)
            || (self.request == request
                && self
                    .daemons
                    .iter()
                    .any(|d| d.connected && d.service.as_ref() == Some(service)))
    }

    pub fn registry_version_for_row(
        &self,
        request: u64,
        service: &ServiceId,
    ) -> Option<Option<RegistryVersion>> {
        if self.matches_registry(request, service) {
            return Some(self.registry_version.clone());
        }
        if self.request == request {
            return self
                .daemons
                .iter()
                .find(|d| d.connected && d.service.as_ref() == Some(service))
                .map(|d| d.registry_version.clone());
        }
        None
    }

    pub fn all_connected_workspaces(&self) -> impl Iterator<Item = &WorkspaceRow> {
        self.workspaces.iter().chain(
            self.daemons
                .iter()
                .filter(|daemon| daemon.connected)
                .flat_map(|daemon| &daemon.workspaces),
        )
    }

    pub fn workspace_available(&self, key: &WorkspaceKey) -> bool {
        self.all_connected_workspaces().any(|row| &row.key == key)
    }

    pub fn has_workspace(&self, key: &WorkspaceKey) -> bool {
        self.workspaces.iter().any(|row| &row.key == key)
            || self
                .daemons
                .iter()
                .any(|daemon| daemon.workspaces.iter().any(|row| &row.key == key))
    }

    pub fn first_available_workspace(&self) -> Option<WorkspaceKey> {
        self.all_connected_workspaces()
            .next()
            .map(|row| row.key.clone())
    }

    pub fn preferred_available_workspace(&self) -> Option<WorkspaceKey> {
        self.pick_preferred_workspace(None)
    }

    pub fn preferred_workspace_for_backend(&self, backend: &BackendId) -> Option<WorkspaceKey> {
        self.pick_preferred_workspace(Some(backend))
    }

    fn pick_preferred_workspace(&self, backend: Option<&BackendId>) -> Option<WorkspaceKey> {
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for row in self.all_connected_workspaces() {
            if backend.is_some_and(|target| &row.key.backend != target) {
                continue;
            }
            if seen.insert(&row.key) {
                candidates.push(row);
            }
        }
        if candidates.is_empty() {
            return None;
        }
        let non_archived: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|row| {
                !self
                    .projects_for_backend(&row.key.backend)
                    .iter()
                    .any(|project| project.id == row.project_id && project.archived)
            })
            .collect();
        let pool = if non_archived.is_empty() {
            &candidates
        } else {
            &non_archived
        };
        pool.iter()
            .enumerate()
            .min_by_key(|(idx, row)| {
                (
                    workspace_activity_rank(self.member_activity.get(&row.key)),
                    !self.populated_workspaces.contains(&row.key),
                    *idx,
                )
            })
            .map(|(_, row)| row.key.clone())
    }

    pub fn unique_workspace_for_project_path(&self, path: &Path) -> Option<WorkspaceKey> {
        let mut seen = HashSet::new();
        let all: Vec<&WorkspaceRow> = self
            .all_connected_workspaces()
            .filter(|row| seen.insert(row.key.clone()))
            .collect();
        if let Some(selected) = &self.selected {
            let mut on_backend = all.iter().filter(|row| {
                row.key.backend == selected.backend && row.project_id.as_path() == path
            });
            if let Some(first) = on_backend.next()
                && on_backend.next().is_none()
            {
                return Some(first.key.clone());
            }
        }
        let mut matches = all
            .into_iter()
            .filter(|row| row.project_id.as_path() == path);
        let first = matches.next()?;
        matches.next().is_none().then(|| first.key.clone())
    }

    pub fn project_create_scope(
        &self,
        backend: Option<&BackendId>,
        project: &ProjectId,
    ) -> Option<(u64, ServiceId)> {
        if let Some(backend) = backend {
            let row = self.daemon_for_backend(backend)?;
            let service = row.service.as_ref()?;
            (row.connected && row.projects.iter().any(|p| !p.archived && &p.id == project))
                .then(|| (self.request, service.clone()))
        } else {
            let (request, service) = self.current_registry_scope()?;
            self.projects_for_backend(&service.backend)
                .iter()
                .any(|row| !row.archived && &row.id == project)
                .then_some((request, service))
        }
    }

    pub fn project_removal_target(
        &self,
        request: u64,
        service: &ServiceId,
        project: &ProjectId,
    ) -> Option<RemoveProject> {
        let daemon_live = self.request == request
            && self
                .daemons
                .iter()
                .any(|d| d.connected && d.service.as_ref() == Some(service));
        if self.request != request || (!self.matches_registry(request, service) && !daemon_live) {
            return None;
        }
        let version = self
            .projects_for_backend(&service.backend)
            .iter()
            .find(|row| &row.id == project)?
            .version
            .clone()?;
        Some(RemoveProject {
            request,
            service: service.clone(),
            project: project.clone(),
            version,
        })
    }

    pub fn can_archive_workspace(
        &self,
        request: u64,
        service: &ServiceId,
        project: &ProjectId,
        key: &WorkspaceKey,
    ) -> Option<RegistryVersion> {
        if self.matches_registry(request, service) {
            let version = self.registry_version.clone()?;
            return self
                .workspaces
                .iter()
                .any(|row| &row.key == key && &row.project_id == project)
                .then_some(version);
        }
        if self.request != request {
            return None;
        }
        let daemon = self
            .daemons
            .iter()
            .find(|d| d.connected && d.service.as_ref() == Some(service))?;
        let version = daemon.registry_version.clone()?;
        daemon
            .workspaces
            .iter()
            .any(|row| &row.key == key && &row.project_id == project)
            .then_some(version)
    }

    pub fn daemon_display_name(&self, backend: &BackendId) -> String {
        let secondary_active = self.registry_service.is_some()
            && self
                .daemons
                .iter()
                .any(|d| !d.primary && d.service == self.registry_service);
        self.daemons
            .iter()
            .find(|d| {
                d.service
                    .as_ref()
                    .is_some_and(|service| &service.backend == backend)
            })
            .and_then(|d| {
                d.hostname
                    .clone()
                    .or_else(|| {
                        (d.primary && !secondary_active)
                            .then(|| self.server_hostname.clone())
                            .flatten()
                    })
                    .or_else(|| Some(d.label.clone()))
            })
            .or_else(|| {
                self.registry_service
                    .as_ref()
                    .filter(|service| &service.backend == backend)
                    .and(self.server_hostname.as_ref())
                    .cloned()
            })
            .unwrap_or_else(|| backend.as_str().to_owned())
    }

    pub fn daemon_index_for_backend(&self, backend: &BackendId) -> usize {
        self.daemons
            .iter()
            .position(|d| {
                d.service
                    .as_ref()
                    .is_some_and(|service| &service.backend == backend)
            })
            .unwrap_or(0)
    }

    pub fn project_registration_scope(
        &self,
        host_filter: Option<&str>,
    ) -> Option<(u64, ServiceId, bool)> {
        if !self.connected {
            return None;
        }
        if let Some(key) = host_filter {
            let row = self.daemons.iter().find(|d| d.key == key && d.connected)?;
            let service = row.service.clone()?;
            let local = matches!(row.endpoint, DaemonEndpointSummary::Unix { .. });
            return Some((self.request, service, local));
        }
        if let Some((request, service)) = self.current_registry_scope() {
            let local = self
                .daemon_for_backend(&service.backend)
                .is_none_or(|d| matches!(d.endpoint, DaemonEndpointSummary::Unix { .. }));
            return Some((request, service, local));
        }
        self.daemons.iter().find_map(|d| {
            if !d.connected {
                return None;
            }
            let service = d.service.clone()?;
            let local = matches!(d.endpoint, DaemonEndpointSummary::Unix { .. });
            Some((self.request, service, local))
        })
    }

    pub fn is_local_daemon_connected(&self, service: &ServiceId) -> bool {
        self.daemons.iter().any(|host| {
            host.connected
                && host.service.as_ref() == Some(service)
                && matches!(host.endpoint, DaemonEndpointSummary::Unix { .. })
        })
    }
}

/// The latest published core model. `take` moves it out so coalescing never
/// blocks the UI thread.
#[derive(Default)]
pub struct Latest {
    pub model_wake: Arc<Notify>,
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
    use morino_api::BackendId;
    use morino_domain::workspace::WorkspaceId;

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
            workspace: WorkspaceId::parse("selected").unwrap(),
        };
        let mut model = Snapshot::connecting(42);
        model.selected = Some(selected.clone());
        model.registry(&backend, &RegistrySnapshot::default());
        assert_eq!(model.selected, Some(selected));
    }

    fn test_service(backend: &str, epoch: u128) -> ServiceId {
        ServiceId {
            backend: BackendId::parse(backend).unwrap(),
            epoch,
        }
    }

    fn test_workspace_row(service: &ServiceId, id: &str, project_path: &str) -> WorkspaceRow {
        let project_id =
            ProjectId::from_persisted_path(std::path::Path::new(project_path)).unwrap();
        WorkspaceRow {
            key: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse(id).unwrap(),
            },
            title: id.to_owned(),
            project: "Project".into(),
            project_id,
            checkout: None,
            naming: None,
        }
    }

    #[test]
    fn snapshot_authority_and_multi_daemon_queries_match_client_semantics() {
        let primary = test_service("primary", 1);
        let secondary = test_service("secondary", 2);
        let p_alpha = ProjectId::from_persisted_path(std::path::Path::new("/tmp/alpha")).unwrap();
        let p_beta = ProjectId::from_persisted_path(std::path::Path::new("/tmp/beta")).unwrap();
        let ws_primary = test_workspace_row(&primary, "ws-p", "/tmp/alpha");
        let ws_secondary_live = test_workspace_row(&secondary, "ws-s-live", "/tmp/beta");
        let ws_secondary_offline =
            test_workspace_row(&test_service("offline", 3), "ws-s-off", "/tmp/beta");
        let reg_version = RegistryVersion {
            generation: "4".into(),
            revision: 9,
        };

        let mut model = Snapshot::connecting(12);
        model.connected = true;
        model.registry_service = Some(primary.clone());
        model.registry_request = Some(12);
        model.registry_version = Some(reg_version.clone());
        model.server_hostname = Some("mac.local".into());
        model.projects = vec![ProjectRow {
            id: p_alpha.clone(),
            title: "Alpha".into(),
            archived: false,
            version: Some(reg_version.clone()),
        }];
        model.workspaces = vec![ws_primary.clone()];
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: "local".into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                },
                service: Some(primary.clone()),
                hostname: None,
                verified_backend: None,
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                color: None,
                app_version: None,
                install_mode: None,
                can_upgrade: false,
                update_channel: None,
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
                registry_version: Some(reg_version.clone()),
                projects: model.projects.clone(),
                workspaces: model.workspaces.clone(),
            },
            DaemonRow {
                id: None,
                key: "remote".into(),
                label: "Remote".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "remote.host".into(),
                    port: 9000,
                },
                service: Some(secondary.clone()),
                hostname: Some("remote.local".into()),
                verified_backend: None,
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                color: None,
                app_version: None,
                install_mode: None,
                can_upgrade: false,
                update_channel: None,
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
                registry_version: Some(reg_version.clone()),
                projects: vec![ProjectRow {
                    id: p_beta.clone(),
                    title: "Beta".into(),
                    archived: false,
                    version: Some(reg_version.clone()),
                }],
                workspaces: vec![ws_secondary_live.clone()],
            },
            DaemonRow {
                id: None,
                key: "offline".into(),
                label: "Offline".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "off.host".into(),
                    port: 9001,
                },
                service: Some(test_service("offline", 3)),
                hostname: None,
                verified_backend: None,
                connecting: false,
                connected: false,
                connect_supported: false,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Unknown,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                color: None,
                app_version: None,
                install_mode: None,
                can_upgrade: false,
                update_channel: None,
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
                registry_version: None,
                projects: Vec::new(),
                workspaces: vec![ws_secondary_offline.clone()],
            },
        ];

        assert_eq!(model.current_registry_scope(), Some((12, primary.clone())));
        assert!(model.workspace_available(&ws_primary.key));
        assert!(model.workspace_available(&ws_secondary_live.key));
        assert!(!model.workspace_available(&ws_secondary_offline.key));
        assert!(model.has_workspace(&ws_secondary_offline.key));
        assert_eq!(
            model.first_available_workspace(),
            Some(ws_primary.key.clone())
        );
        assert_eq!(
            model.unique_workspace_for_project_path(std::path::Path::new("/tmp/alpha")),
            Some(ws_primary.key.clone())
        );
        assert_eq!(
            model.project_create_scope(Some(&secondary.backend), &p_beta),
            Some((12, secondary.clone()))
        );
        assert_eq!(
            model.project_create_scope(None, &p_alpha),
            Some((12, primary.clone()))
        );
        assert!(
            model
                .project_removal_target(12, &primary, &p_alpha)
                .is_some()
        );
        assert_eq!(
            model.can_archive_workspace(12, &primary, &p_alpha, &ws_primary.key),
            Some(reg_version)
        );
        assert_eq!(model.daemon_display_name(&primary.backend), "mac.local");
        assert_eq!(
            model.daemon_display_name(&secondary.backend),
            "remote.local"
        );
        assert_eq!(model.daemon_index_for_backend(&secondary.backend), 1);
        assert!(model.is_local_daemon_connected(&primary));
        assert!(!model.is_local_daemon_connected(&secondary));
        assert_eq!(
            model.project_registration_scope(None),
            Some((12, primary.clone(), true))
        );
        assert_eq!(
            model.project_registration_scope(Some("remote")),
            Some((12, secondary, false))
        );
        assert_eq!(model.project_registration_scope(Some("offline")), None);

        model.daemons.clear();
        assert_eq!(
            model.project_registration_scope(None),
            Some((12, primary, true))
        );
    }

    #[test]
    fn preferred_available_workspace_ranks_attention_and_running_over_idle_and_archived() {
        use morino_api::observe::summary::{Activity, WorkspaceActivity};

        let primary = test_service("primary", 1);
        let secondary = test_service("secondary", 2);
        let p_archived = ProjectId::from_persisted_path(std::path::Path::new("/tmp/arch")).unwrap();
        let p_live = ProjectId::from_persisted_path(std::path::Path::new("/tmp/live")).unwrap();

        let ws_arch = test_workspace_row(&primary, "ws-arch", "/tmp/arch");
        let ws_idle = test_workspace_row(&primary, "ws-idle", "/tmp/live");
        let ws_done = test_workspace_row(&primary, "ws-done", "/tmp/live");
        let ws_err = test_workspace_row(&primary, "ws-err", "/tmp/live");
        let ws_active_1 = test_workspace_row(&secondary, "ws-active-1", "/tmp/live");
        let ws_active_2 = test_workspace_row(&secondary, "ws-active-2", "/tmp/live");
        let ws_attention = test_workspace_row(&secondary, "ws-attention", "/tmp/live");

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(primary.clone());
        model.projects = vec![
            ProjectRow {
                id: p_archived,
                title: "Archived".into(),
                archived: true,
                version: None,
            },
            ProjectRow {
                id: p_live.clone(),
                title: "Live".into(),
                archived: false,
                version: None,
            },
        ];
        model.workspaces = vec![
            ws_arch.clone(),
            ws_idle.clone(),
            ws_done.clone(),
            ws_err.clone(),
        ];
        model.daemons = vec![DaemonRow {
            id: None,
            key: "sec".into(),
            label: "Secondary".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::Remote {
                host: "127.0.0.1".into(),
                port: 47879,
            },
            service: Some(secondary.clone()),
            hostname: None,
            verified_backend: None,
            connecting: false,
            connected: true,
            connect_supported: true,
            can_manage_host: false,
            can_manage_pairing: false,
            member_feed: MemberFeedState::Live,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            error: None,
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: vec![ProjectRow {
                id: p_live,
                title: "Live".into(),
                archived: false,
                version: None,
            }],
            workspaces: vec![
                ws_active_1.clone(),
                ws_active_2.clone(),
                ws_attention.clone(),
            ],
        }];

        let mut activity = HashMap::new();
        activity.insert(
            ws_arch.key.clone(),
            WorkspaceActivity {
                activity: Activity::NeedsAttention,
                running: 3,
            },
        );
        activity.insert(
            ws_idle.key.clone(),
            WorkspaceActivity {
                activity: Activity::Idle,
                running: 0,
            },
        );
        activity.insert(
            ws_done.key.clone(),
            WorkspaceActivity {
                activity: Activity::Completed,
                running: 0,
            },
        );
        activity.insert(
            ws_err.key.clone(),
            WorkspaceActivity {
                activity: Activity::Error,
                running: 0,
            },
        );
        activity.insert(
            ws_active_1.key.clone(),
            WorkspaceActivity {
                activity: Activity::Active,
                running: 1,
            },
        );
        activity.insert(
            ws_active_2.key.clone(),
            WorkspaceActivity {
                activity: Activity::Active,
                running: 2,
            },
        );
        activity.insert(
            ws_attention.key.clone(),
            WorkspaceActivity {
                activity: Activity::NeedsAttention,
                running: 1,
            },
        );
        model.member_activity = Arc::new(activity);

        assert_eq!(
            model.preferred_available_workspace(),
            Some(ws_attention.key.clone())
        );
        assert_eq!(
            model.preferred_workspace_for_backend(&primary.backend),
            Some(ws_err.key.clone())
        );

        // Removing attention drops to the busiest active workspace (2 running > 1 running).
        let mut activity = (*model.member_activity).clone();
        activity.remove(&ws_attention.key);
        model.member_activity = Arc::new(activity);
        assert_eq!(
            model.preferred_available_workspace(),
            Some(ws_active_2.key.clone())
        );

        // Error ranks above Completed, which ranks above Idle; archived stays skipped.
        let mut activity = (*model.member_activity).clone();
        activity.remove(&ws_active_1.key);
        activity.remove(&ws_active_2.key);
        model.member_activity = Arc::new(activity);
        assert_eq!(
            model.preferred_available_workspace(),
            Some(ws_err.key.clone())
        );

        let mut activity = (*model.member_activity).clone();
        activity.remove(&ws_err.key);
        model.member_activity = Arc::new(activity);
        assert_eq!(
            model.preferred_available_workspace(),
            Some(ws_done.key.clone())
        );
    }

    #[test]
    fn registry_version_for_row_resolves_primary_and_secondary_connected_daemons() {
        let primary = ServiceId {
            backend: BackendId::parse("primary").unwrap(),
            epoch: 1,
        };
        let secondary = ServiceId {
            backend: BackendId::parse("secondary").unwrap(),
            epoch: 2,
        };
        let v_primary = RegistryVersion {
            generation: "1".into(),
            revision: 3,
        };
        let v_secondary = RegistryVersion {
            generation: "2".into(),
            revision: 7,
        };
        let mut model = Snapshot::connecting(5);
        model.connected = true;
        model.registry_request = Some(5);
        // Simulate secondary currently promoted as registry_service.
        model.registry_service = Some(secondary.clone());
        model.registry_version = Some(v_secondary.clone());
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: std::path::PathBuf::from("/tmp/primary.sock"),
                },
                service: Some(primary.clone()),
                hostname: None,
                verified_backend: Some(primary.backend.clone()),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                color: None,
                app_version: None,
                install_mode: None,
                can_upgrade: false,
                update_channel: None,
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
                registry_version: Some(v_primary.clone()),
                projects: Vec::new(),
                workspaces: Vec::new(),
            },
            DaemonRow {
                id: None,
                key: "sec".into(),
                label: "Remote".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "127.0.0.1".into(),
                    port: 9000,
                },
                service: Some(secondary.clone()),
                hostname: None,
                verified_backend: Some(secondary.backend.clone()),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: None,
                color: None,
                app_version: None,
                install_mode: None,
                can_upgrade: false,
                update_channel: None,
                upstream_auth_endpoint_id: None,
                upstream_auth_label: None,
                upstream_auth_url: None,
                registry_version: Some(v_secondary.clone()),
                projects: Vec::new(),
                workspaces: Vec::new(),
            },
        ];

        assert_eq!(
            model.registry_version_for_row(5, &primary),
            Some(Some(v_primary))
        );
        assert_eq!(
            model.registry_version_for_row(5, &secondary),
            Some(Some(v_secondary))
        );
        assert_eq!(model.registry_version_for_row(4, &primary), None);
    }

    #[test]
    fn unique_workspace_for_project_path_finds_secondary_daemon_workspaces() {
        let primary = BackendId::parse("primary").unwrap();
        let secondary = BackendId::parse("secondary").unwrap();
        let sec_key = WorkspaceKey {
            backend: secondary.clone(),
            workspace: WorkspaceId::parse("ws-sec").unwrap(),
        };
        let target_path = std::path::Path::new("/remote/only");
        let project_id = ProjectId::from_persisted_path(target_path).unwrap();
        let mut model = Snapshot::connecting(1);
        model.workspaces = vec![WorkspaceRow {
            key: WorkspaceKey {
                backend: primary,
                workspace: WorkspaceId::parse("ws-pri").unwrap(),
            },
            title: "Primary".into(),
            project: "Local".into(),
            project_id: ProjectId::from_persisted_path(std::path::Path::new("/local/only"))
                .unwrap(),
            checkout: None,
            naming: None,
        }];
        model.daemons = vec![DaemonRow {
            id: None,
            key: "sec".into(),
            label: "Sec".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::Remote {
                host: "127.0.0.1".into(),
                port: 9000,
            },
            service: Some(ServiceId {
                backend: secondary.clone(),
                epoch: 2,
            }),
            hostname: None,
            verified_backend: Some(secondary),
            connecting: false,
            connected: true,
            connect_supported: false,
            can_manage_host: false,
            can_manage_pairing: false,
            member_feed: MemberFeedState::Live,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            error: None,
            color: None,
            app_version: None,
            install_mode: None,
            can_upgrade: false,
            update_channel: None,
            upstream_auth_endpoint_id: None,
            upstream_auth_label: None,
            upstream_auth_url: None,
            registry_version: None,
            projects: Vec::new(),
            workspaces: vec![WorkspaceRow {
                key: sec_key.clone(),
                title: "Remote".into(),
                project: "Remote".into(),
                project_id,
                checkout: None,
                naming: None,
            }],
        }];
        assert_eq!(
            model.unique_workspace_for_project_path(target_path),
            Some(sec_key)
        );
    }
}

//! Worker-owned publication facts. Native display state and presentation-only
//! errors never enter the mailbox or the worker's authority checks.
use octarium_api::{BackendId, ServiceId, WorkspaceKey, snapshots::RegistrySnapshot};
use octarium_domain::workspace::ProjectId;
use octarium_ui_files::browser::FilesView;
use octarium_ui_git::reader::GitView;
pub(crate) use octarium_ui_git::reader::WorkspaceGitSummary;
use octarium_ui_sessions::{controller::mailbox::Watermarks, row::SessionRow};

pub(crate) use octarium_ui_sessions::tab::SessionTabSnapshot;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceRow {
    pub(crate) key: WorkspaceKey,
    pub(crate) title: String,
    pub(crate) project: String,
    pub(crate) project_id: ProjectId,
    pub(crate) checkout: Option<std::path::PathBuf>,
    pub(crate) naming: Option<octarium_domain::workspace::WorkspaceNaming>,
}

impl WorkspaceRow {
    pub(crate) fn root(&self) -> &std::path::Path {
        self.checkout
            .as_deref()
            .unwrap_or_else(|| self.project_id.as_path())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ProjectRow {
    pub(crate) id: ProjectId,
    pub(crate) title: String,
    pub(crate) archived: bool,
    pub(crate) version: Option<octarium_api::snapshots::RegistryVersion>,
}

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

pub(super) fn project_registry_rows(
    backend: &BackendId,
    registry: &RegistrySnapshot,
) -> (Vec<ProjectRow>, Vec<WorkspaceRow>) {
    let mut projects: Vec<ProjectRow> = registry
        .projects
        .iter()
        .map(|project| ProjectRow {
            id: project.id.clone(),
            title: project.display_name.clone(),
            archived: registry.archived_projects.contains(&project.id),
            version: registry.version.clone(),
        })
        .collect();
    // Keep registry project order, including empty projects. An unlisted
    // parent still gets a group, in first-workspace order, without inventing
    // a label-based identity or hiding a registered workspace.
    for workspace in &registry.workspaces {
        if !projects
            .iter()
            .any(|project| project.id == workspace.project_id)
        {
            projects.push(ProjectRow {
                id: workspace.project_id.clone(),
                title: workspace.project_id.as_path().display().to_string(),
                archived: false,
                version: None,
            });
        }
    }
    let workspaces = registry
        .workspaces
        .iter()
        .map(|workspace| WorkspaceRow {
            key: WorkspaceKey {
                backend: backend.clone(),
                workspace: workspace.id.clone(),
            },
            title: workspace.name.clone(),
            naming: registry.workspace_naming.get(&workspace.id).cloned(),
            project_id: workspace.project_id.clone(),
            checkout: workspace.checkout.clone(),
            project: registry
                .projects
                .iter()
                .find(|project| project.id == workspace.project_id)
                .map(|project| project.display_name.clone())
                .unwrap_or_else(|| workspace.project_id.as_path().display().to_string()),
        })
        .collect();
    // Keep the active prefix contiguous for the draft picker, preserving order within each group.
    projects.sort_by_key(|row| row.archived);
    (projects, workspaces)
}

pub(crate) fn active_projects(projects: &[ProjectRow]) -> &[ProjectRow] {
    &projects[..projects.partition_point(|row| !row.archived)]
}

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::{ProjectMetadata, WorkspaceDefinition, WorkspaceId};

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

    fn project(path: &str, title: &str) -> ProjectMetadata {
        ProjectMetadata {
            id: ProjectId::from_persisted_path(std::path::Path::new(path)).unwrap(),
            display_name: title.into(),
            description: None,
        }
    }

    fn workspace(id: &str, project: &ProjectMetadata) -> WorkspaceDefinition {
        WorkspaceDefinition {
            id: WorkspaceId::parse(id).unwrap(),
            project_id: project.id.clone(),
            checkout: None,
            name: id.into(),
            session_ids: Vec::new(),
        }
    }

    fn registry(
        projects: Vec<ProjectMetadata>,
        workspaces: Vec<WorkspaceDefinition>,
    ) -> RegistrySnapshot {
        RegistrySnapshot {
            version: None,
            archived_projects: Default::default(),
            host_name: None,
            workspace_naming: workspaces
                .iter()
                .map(|row| {
                    (
                        row.id.clone(),
                        octarium_domain::workspace::WorkspaceNaming::user(),
                    )
                })
                .collect(),
            projects,
            workspaces,
        }
    }

    #[test]
    fn registry_preserves_project_identity_order_empty_groups_and_exact_workspace_keys() {
        let first = project("/tmp/nav-first", "Same label");
        let second = project("/tmp/nav-second", "Same label");
        let empty = project("/tmp/nav-empty", "Empty");
        let registry = registry(
            vec![second.clone(), empty.clone(), first.clone()],
            vec![
                workspace("first-b", &first),
                workspace("second-a", &second),
                workspace("first-a", &first),
            ],
        );
        let backend = BackendId::parse("navigation-test").unwrap();
        let mut model = Snapshot::connecting(0);
        model.registry(&backend, &registry);
        assert!(
            model
                .projects
                .iter()
                .map(|row| &row.id)
                .eq([&second.id, &empty.id, &first.id,])
        );
        assert_eq!(model.projects[0].title, model.projects[2].title);
        for (row, original) in model.workspaces.iter().zip(&registry.workspaces) {
            assert_eq!(row.project_id, original.project_id);
            assert_eq!(row.key.backend, backend);
            assert_eq!(row.key.workspace, original.id);
            assert_eq!(row.title, original.name);
            assert_eq!(row.project, "Same label");
        }
        // Reprojection cannot select a workspace or overwrite runtime rows.
        assert!(model.selected.is_none());
        assert!(model.sessions.is_empty());
    }

    #[test]
    fn registry_keeps_unlisted_parents_after_registered_projects_in_first_occurrence_order() {
        let registered = project("/tmp/nav-registered", "Registered");
        let unlisted_b = project("/tmp/nav-unlisted-b", "Ignored metadata");
        let unlisted_a = project("/tmp/nav-unlisted-a", "Ignored metadata");
        let mut model = Snapshot::connecting(0);
        model.registry(
            &BackendId::parse("navigation-test").unwrap(),
            &registry(
                vec![registered.clone()],
                vec![
                    workspace("b-1", &unlisted_b),
                    workspace("a-1", &unlisted_a),
                    workspace("b-2", &unlisted_b),
                ],
            ),
        );
        assert!(model.projects.iter().map(|row| &row.id).eq([
            &registered.id,
            &unlisted_b.id,
            &unlisted_a.id,
        ]));
        assert_eq!(model.projects[1].title, "/tmp/nav-unlisted-b");
        assert_eq!(model.workspaces[0].project, "/tmp/nav-unlisted-b");
        assert_eq!(model.projects.len(), 3);
    }
}

//! Pure workspace/project navigator tree and activity-list projection.
use std::collections::{HashMap, HashSet};

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey, observe::summary::Activity as MemberActivity,
};
use octarium_domain::workspace::ProjectId;
use octarium_ui_core::store::{ClientStore, ProjectKey, Selector};

use crate::snapshot::{ProjectRow, Snapshot, WorkspaceRow};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum NavigatorTarget {
    Project(ProjectId),
    Workspace(ProjectId, WorkspaceKey),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum NavigatorMode {
    #[default]
    Projects,
    Activity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityLevel {
    Error,
    Running,
    Done,
    Normal,
}

impl ActivityLevel {
    pub fn from_member_activity(activity: Option<MemberActivity>) -> Self {
        match activity {
            Some(MemberActivity::Error) => Self::Error,
            Some(MemberActivity::NeedsAttention | MemberActivity::Active) => Self::Running,
            Some(MemberActivity::Completed | MemberActivity::Idle | MemberActivity::Unknown)
            | None => Self::Normal,
        }
    }

    pub fn for_workspace(model: &Snapshot, key: &WorkspaceKey) -> Self {
        Self::from_member_activity(model.member_activity.get(key).map(|row| row.activity))
    }

    pub const fn rank(self) -> u8 {
        match self {
            Self::Error => 0,
            Self::Running => 1,
            Self::Done => 2,
            Self::Normal => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub daemon: String,
    pub host_index: usize,
    pub project: Option<String>,
    pub project_title: String,
    pub status: ActivityLevel,
}

impl WorkspaceSummary {
    pub fn for_workspace(
        model: &Snapshot,
        row: &WorkspaceRow,
        mode: NavigatorMode,
        valid: bool,
    ) -> Self {
        Self::for_workspace_with_status(model, row, mode, valid, None)
    }

    pub fn for_workspace_with_status(
        model: &Snapshot,
        row: &WorkspaceRow,
        mode: NavigatorMode,
        valid: bool,
        status_override: Option<ActivityLevel>,
    ) -> Self {
        Self {
            daemon: model.daemon_display_name(&row.key.backend),
            host_index: model.daemon_index_for_backend(&row.key.backend),
            project: (mode == NavigatorMode::Activity).then(|| row.project.clone()),
            project_title: row.project.clone(),
            status: if valid {
                status_override.unwrap_or_else(|| ActivityLevel::for_workspace(model, &row.key))
            } else {
                ActivityLevel::Normal
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigatorRow {
    pub service: Option<ServiceId>,
    pub request: u64,
    pub target: NavigatorTarget,
    pub occurrence: usize,
    pub title: String,
    pub diagnostic: Option<&'static str>,
    pub expanded: bool,
    pub selected: bool,
    pub summary: Option<WorkspaceSummary>,
    pub section_start: bool,
}

impl NavigatorRow {
    pub fn status(&self) -> ActivityLevel {
        self.summary
            .as_ref()
            .map_or(ActivityLevel::Normal, |summary| summary.status)
    }
}

#[derive(Default)]
pub struct WorkspaceNavigator {
    backend: Option<BackendId>,
    collapsed: HashSet<ProjectId>,
    last_selected: Option<WorkspaceKey>,
}

impl WorkspaceNavigator {
    pub fn toggle(&mut self, project: &ProjectId) {
        if !self.collapsed.remove(project) {
            self.collapsed.insert(project.clone());
        }
    }

    pub fn expand(&mut self, project: &ProjectId) {
        self.collapsed.remove(project);
    }

    pub fn rows(
        &mut self,
        model: &Snapshot,
        mode: NavigatorMode,
        store: Option<&ClientStore>,
        host_filter: Option<&str>,
    ) -> Vec<NavigatorRow> {
        self.rows_with_statuses(model, mode, store, host_filter, None)
    }

    pub fn rows_with_statuses(
        &mut self,
        model: &Snapshot,
        mode: NavigatorMode,
        store: Option<&ClientStore>,
        host_filter: Option<&str>,
        status_overrides: Option<&HashMap<WorkspaceKey, ActivityLevel>>,
    ) -> Vec<NavigatorRow> {
        let backend = model
            .registry_service
            .as_ref()
            .map(|service| service.backend.clone());
        if self.backend != backend {
            *self = Self {
                backend,
                ..Self::default()
            };
        }

        let secondary_target =
            host_filter.and_then(|key| model.daemons.iter().find(|d| !d.primary && d.key == key));
        let include_primary = secondary_target.is_none();

        let mut groups = Vec::new();
        let mut included_primary_service: Option<ServiceId> = None;
        if include_primary {
            let primary_daemon = model.daemons.iter().find(|d| d.primary);
            let primary_projects = if model.projects.is_empty()
                && let Some(daemon) = primary_daemon
                && !daemon.projects.is_empty()
            {
                &daemon.projects
            } else {
                &model.projects
            };
            let primary_workspaces = if model.workspaces.is_empty()
                && let Some(daemon) = primary_daemon
                && !daemon.workspaces.is_empty()
            {
                &daemon.workspaces
            } else {
                &model.workspaces
            };
            let primary_service = model
                .registry_service
                .clone()
                .or_else(|| primary_daemon.and_then(|d| d.service.clone()));
            if !primary_projects.is_empty() || !primary_workspaces.is_empty() {
                included_primary_service = primary_service.clone();
            }
            let primary_backend = primary_service
                .as_ref()
                .map(|s| s.backend.clone())
                .or_else(|| primary_daemon.and_then(|d| d.verified_backend.clone()));

            for project in ordered_projects(primary_projects, mode, store, primary_backend.as_ref())
            {
                let mut children = primary_workspaces
                    .iter()
                    .filter(|row| row.project_id == project.id)
                    .collect::<Vec<_>>();
                if project.archived && children.is_empty() {
                    continue;
                }
                let diagnostic = if primary_backend.is_none() {
                    Some("Backend authority unavailable")
                } else if primary_projects
                    .iter()
                    .filter(|row| row.id == project.id)
                    .count()
                    != 1
                {
                    Some("Ambiguous project identity")
                } else if children
                    .iter()
                    .any(|row| Some(&row.key.backend) != primary_backend.as_ref())
                {
                    Some("Foreign or mixed Backend authority")
                } else if children.iter().any(|row| {
                    primary_workspaces
                        .iter()
                        .filter(|other| other.key == row.key)
                        .count()
                        != 1
                }) {
                    Some("Ambiguous workspace identity")
                } else {
                    None
                };
                if mode == NavigatorMode::Projects && diagnostic.is_none() {
                    sort_workspaces_for_project(
                        &mut children,
                        store,
                        primary_backend.as_ref(),
                        &project.id,
                    );
                }
                groups.push((primary_service.clone(), project, children, diagnostic));
            }
        }

        let extra_daemons: Vec<_> = if let Some(daemon) = secondary_target {
            vec![daemon]
        } else if host_filter.is_none() {
            model
                .daemons
                .iter()
                .filter(|d| {
                    !d.primary
                        && (!d.projects.is_empty() || !d.workspaces.is_empty())
                        && !(included_primary_service.is_some()
                            && d.service == included_primary_service)
                })
                .collect()
        } else {
            Vec::new()
        };

        for daemon in extra_daemons {
            let daemon_backend = daemon
                .service
                .as_ref()
                .map(|s| s.backend.clone())
                .or_else(|| daemon.verified_backend.clone());
            for project in ordered_projects(&daemon.projects, mode, store, daemon_backend.as_ref())
            {
                let mut children = daemon
                    .workspaces
                    .iter()
                    .filter(|row| row.project_id == project.id)
                    .collect::<Vec<_>>();
                if project.archived && children.is_empty() {
                    continue;
                }
                let diagnostic = if daemon_backend.is_none() {
                    Some("Backend authority unavailable")
                } else {
                    None
                };
                if mode == NavigatorMode::Projects && diagnostic.is_none() {
                    sort_workspaces_for_project(
                        &mut children,
                        store,
                        daemon_backend.as_ref(),
                        &project.id,
                    );
                }
                groups.push((daemon.service.clone(), project, children, diagnostic));
            }
        }

        if self.last_selected != model.selected
            && let Some(selected) = &model.selected
            && let Some((_, parent, _, _)) = groups
                .iter()
                .find(|(_, _, children, _)| children.iter().any(|w| &w.key == selected))
        {
            self.collapsed.remove(&parent.id);
        }
        self.last_selected = model.selected.clone();

        self.collapsed
            .retain(|id| groups.iter().any(|(_, project, _, _)| &project.id == id));

        let mut rows = Vec::new();
        for (service, project, children, diagnostic) in groups {
            let expanded = diagnostic.is_some() || !self.collapsed.contains(&project.id);
            if mode == NavigatorMode::Projects {
                rows.push(NavigatorRow {
                    service: service.clone(),
                    request: model.request,
                    target: NavigatorTarget::Project(project.id.clone()),
                    occurrence: 0,
                    title: project.title.clone(),
                    diagnostic,
                    expanded,
                    selected: false,
                    summary: None,
                    section_start: false,
                });
            }
            if expanded || mode == NavigatorMode::Activity {
                rows.extend(children.into_iter().map(|row| NavigatorRow {
                    service: service.clone(),
                    request: model.request,
                    target: NavigatorTarget::Workspace(project.id.clone(), row.key.clone()),
                    occurrence: 0,
                    title: row.title.clone(),
                    diagnostic,
                    summary: Some(WorkspaceSummary::for_workspace_with_status(
                        model,
                        row,
                        mode,
                        diagnostic.is_none(),
                        status_overrides.and_then(|map| map.get(&row.key).copied()),
                    )),
                    section_start: false,
                    expanded: false,
                    selected: diagnostic.is_none() && model.selected.as_ref() == Some(&row.key),
                }));
            }
        }

        if include_primary {
            rows.extend(
                model
                    .workspaces
                    .iter()
                    .filter(|row| {
                        !model
                            .projects
                            .iter()
                            .any(|project| project.id == row.project_id)
                    })
                    .map(|row| NavigatorRow {
                        service: model.registry_service.clone(),
                        request: model.request,
                        target: NavigatorTarget::Workspace(row.project_id.clone(), row.key.clone()),
                        occurrence: 0,
                        title: row.title.clone(),
                        diagnostic: Some("Project authority unavailable"),
                        summary: Some(WorkspaceSummary::for_workspace(model, row, mode, false)),
                        section_start: false,
                        expanded: false,
                        selected: false,
                    }),
            );
        }

        let mut occurrences = HashMap::new();
        for row in &mut rows {
            let occurrence = occurrences.entry(row.target.clone()).or_insert(0);
            row.occurrence = *occurrence;
            *occurrence += 1;
        }
        if mode == NavigatorMode::Activity {
            rows.sort_by_key(|row| row.status().rank());
            let mut previous = None;
            for row in &mut rows {
                let status = row.status();
                row.section_start = previous != Some(status);
                previous = Some(status);
            }
        }
        rows
    }
}

fn ordered_projects<'a>(
    projects: &'a [ProjectRow],
    mode: NavigatorMode,
    store: Option<&ClientStore>,
    backend: Option<&BackendId>,
) -> Vec<&'a ProjectRow> {
    let mut ordered: Vec<&ProjectRow> = projects.iter().collect();
    if mode == NavigatorMode::Projects
        && let (Some(store), Some(backend)) = (store, backend)
    {
        let order = store.read(&Selector::project_order(backend.clone())).value;
        let rank: HashMap<_, _> = order
            .projects
            .iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        ordered.sort_by_key(|project| rank.get(&project.id).copied().unwrap_or(usize::MAX));
    }
    ordered
}

fn sort_workspaces_for_project(
    children: &mut [&WorkspaceRow],
    store: Option<&ClientStore>,
    backend: Option<&BackendId>,
    project_id: &ProjectId,
) {
    if let (Some(store), Some(backend)) = (store, backend) {
        let order = store
            .read(&Selector::order(ProjectKey {
                backend: backend.clone(),
                project: project_id.clone(),
            }))
            .value;
        let rank: HashMap<_, _> = order
            .workspaces
            .iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        children.sort_by_key(|r| rank.get(&r.key.workspace).copied().unwrap_or(usize::MAX));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use octarium_api::observe::summary::WorkspaceActivity;
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_core::store::{Patch, ProjectListOrderIntent, ProjectOrderIntent};

    use super::*;
    use crate::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState, ReconnectSnapshot};

    #[test]
    fn projects_mode_keeps_empty_project_empty_and_toggles_disclosure() {
        let backend = BackendId::parse("local").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let p_empty = ProjectId::from_persisted_path(std::path::Path::new("/tmp/empty")).unwrap();
        let p_full = ProjectId::from_persisted_path(std::path::Path::new("/tmp/full")).unwrap();
        let ws = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(service);
        model.projects = vec![
            ProjectRow {
                id: p_empty.clone(),
                title: "Empty".into(),
                archived: false,
                version: None,
            },
            ProjectRow {
                id: p_full.clone(),
                title: "Full".into(),
                archived: false,
                version: None,
            },
        ];
        model.workspaces = vec![WorkspaceRow {
            key: ws.clone(),
            title: "WS".into(),
            project: "Full".into(),
            project_id: p_full.clone(),
            checkout: None,
            naming: None,
        }];

        let mut nav = WorkspaceNavigator::default();
        let rows = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].target, NavigatorTarget::Project(p_empty.clone()));
        assert_eq!(rows[1].target, NavigatorTarget::Project(p_full.clone()));
        assert_eq!(
            rows[2].target,
            NavigatorTarget::Workspace(p_full.clone(), ws.clone())
        );

        nav.toggle(&p_full);
        let collapsed = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(collapsed.len(), 2);

        model.selected = Some(ws);
        let auto_expanded = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(auto_expanded.len(), 3);
        assert!(auto_expanded[2].selected);
    }

    #[test]
    fn activity_mode_groups_by_status_rank_and_marks_diagnostics() {
        let backend = BackendId::parse("local").unwrap();
        let project = ProjectId::from_persisted_path(std::path::Path::new("/tmp/p")).unwrap();
        let missing = ProjectId::from_persisted_path(std::path::Path::new("/tmp/missing")).unwrap();
        let k_run = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("run").unwrap(),
        };
        let k_err = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("err").unwrap(),
        };
        let k_orphan = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("orphan").unwrap(),
        };

        let mut activity = HashMap::new();
        activity.insert(
            k_run.clone(),
            WorkspaceActivity {
                activity: MemberActivity::Active,
                running: 1,
            },
        );
        activity.insert(
            k_err.clone(),
            WorkspaceActivity {
                activity: MemberActivity::Error,
                running: 0,
            },
        );

        let mut model = Snapshot::connecting(2);
        model.connected = true;
        model.registry_service = Some(ServiceId {
            backend: k_run.backend.clone(),
            epoch: 1,
        });
        model.member_activity = Arc::new(activity);
        model.projects = vec![ProjectRow {
            id: project.clone(),
            title: "P".into(),
            archived: false,
            version: None,
        }];
        model.workspaces = vec![
            WorkspaceRow {
                key: k_run,
                title: "Run".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: k_err,
                title: "Err".into(),
                project: "P".into(),
                project_id: project,
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: k_orphan,
                title: "Orphan".into(),
                project: "Missing".into(),
                project_id: missing,
                checkout: None,
                naming: None,
            },
        ];

        let mut nav = WorkspaceNavigator::default();
        let rows = nav.rows(&model, NavigatorMode::Activity, None, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "Err");
        assert!(rows[0].section_start);
        assert_eq!(rows[1].title, "Run");
        assert!(rows[1].section_start);
        assert_eq!(rows[2].title, "Orphan");
        assert!(rows[2].section_start);
        assert_eq!(rows[2].diagnostic, Some("Project authority unavailable"));
    }

    #[test]
    fn projects_mode_respects_host_filter_and_store_ordering() {
        let primary_backend = BackendId::parse("primary").unwrap();
        let secondary_backend = BackendId::parse("secondary").unwrap();
        let primary_service = ServiceId {
            backend: primary_backend.clone(),
            epoch: 1,
        };
        let secondary_service = ServiceId {
            backend: secondary_backend.clone(),
            epoch: 2,
        };
        let p_first = ProjectId::from_persisted_path(std::path::Path::new("/tmp/first")).unwrap();
        let p_second = ProjectId::from_persisted_path(std::path::Path::new("/tmp/second")).unwrap();
        let p_remote = ProjectId::from_persisted_path(std::path::Path::new("/tmp/remote")).unwrap();
        let ws_a = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("ws-a").unwrap(),
        };
        let ws_b = WorkspaceKey {
            backend: primary_backend.clone(),
            workspace: WorkspaceId::parse("ws-b").unwrap(),
        };
        let ws_remote = WorkspaceKey {
            backend: secondary_backend,
            workspace: WorkspaceId::parse("ws-r").unwrap(),
        };

        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(
            std::env::temp_dir().join(format!("octarium-ws-nav-test-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store = ClientStore::prepare(&dir.0)
            .unwrap()
            .start_on(rt.handle())
            .unwrap();
        let proj_rev = store
            .read(&Selector::project_order(primary_backend.clone()))
            .revision;
        store
            .submit(Patch::ProjectOrder {
                backend: primary_backend.clone(),
                expected: proj_rev,
                intent: ProjectListOrderIntent::Move {
                    moved: ProjectKey {
                        backend: primary_backend.clone(),
                        project: p_second.clone(),
                    },
                    before: Some(ProjectKey {
                        backend: primary_backend.clone(),
                        project: p_first.clone(),
                    }),
                    visible: vec![
                        ProjectKey {
                            backend: primary_backend.clone(),
                            project: p_first.clone(),
                        },
                        ProjectKey {
                            backend: primary_backend.clone(),
                            project: p_second.clone(),
                        },
                    ],
                },
            })
            .unwrap();
        let ws_rev = store
            .read(&Selector::order(ProjectKey {
                backend: primary_backend.clone(),
                project: p_first.clone(),
            }))
            .revision;
        store
            .submit(Patch::Order {
                project: ProjectKey {
                    backend: primary_backend.clone(),
                    project: p_first.clone(),
                },
                expected: ws_rev,
                intent: ProjectOrderIntent::Move {
                    moved: ws_b.clone(),
                    before: Some(ws_a.clone()),
                    visible: vec![ws_a.clone(), ws_b.clone()],
                },
            })
            .unwrap();

        let mut model = Snapshot::connecting(5);
        model.connected = true;
        model.registry_service = Some(primary_service);
        model.projects = vec![
            ProjectRow {
                id: p_first.clone(),
                title: "First".into(),
                archived: false,
                version: None,
            },
            ProjectRow {
                id: p_second.clone(),
                title: "Second".into(),
                archived: false,
                version: None,
            },
        ];
        model.workspaces = vec![
            WorkspaceRow {
                key: ws_a,
                title: "A".into(),
                project: "First".into(),
                project_id: p_first,
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_b,
                title: "B".into(),
                project: "First".into(),
                project_id: p_second.clone(),
                checkout: None,
                naming: None,
            },
        ];
        // Re-home ws_b under p_first for workspace sort verification.
        model.workspaces[1].project_id = model.workspaces[0].project_id.clone();
        model.daemons = vec![DaemonRow {
            id: None,
            key: "sec".into(),
            label: "Secondary".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::Remote {
                host: "sec.local".into(),
                port: 7000,
            },
            service: Some(secondary_service),
            hostname: Some("sec.local".into()),
            verified_backend: None,
            connecting: false,
            connected: true,
            connect_supported: true,
            member_feed: MemberFeedState::Live,
            link_health: None,
            reconnect: ReconnectSnapshot::default(),
            error: None,
            registry_version: None,
            projects: vec![ProjectRow {
                id: p_remote.clone(),
                title: "RemoteProj".into(),
                archived: false,
                version: None,
            }],
            workspaces: vec![WorkspaceRow {
                key: ws_remote,
                title: "R".into(),
                project: "RemoteProj".into(),
                project_id: p_remote,
                checkout: None,
                naming: None,
            }],
        }];

        let mut nav = WorkspaceNavigator::default();
        let ordered = nav.rows(&model, NavigatorMode::Projects, Some(&store), None);
        assert_eq!(ordered[0].title, "Second");
        assert_eq!(ordered[1].title, "First");
        assert_eq!(ordered[2].title, "B");
        assert_eq!(ordered[3].title, "A");
        assert_eq!(ordered[4].title, "RemoteProj");
        let _ = p_second;

        let filtered = nav.rows(&model, NavigatorMode::Projects, Some(&store), Some("sec"));
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "RemoteProj");
        assert_eq!(filtered[1].title, "R");
    }

    #[test]
    fn activity_mode_groups_done_section_from_status_overrides_and_ignores_invalid_rows() {
        let backend = BackendId::parse("local").unwrap();
        let project = ProjectId::from_persisted_path(std::path::Path::new("/tmp/p")).unwrap();
        let missing = ProjectId::from_persisted_path(std::path::Path::new("/tmp/missing")).unwrap();
        let k_run = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("run").unwrap(),
        };
        let k_done = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("done").unwrap(),
        };
        let k_orphan = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("orphan").unwrap(),
        };

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(ServiceId {
            backend: k_run.backend.clone(),
            epoch: 1,
        });
        model.projects = vec![ProjectRow {
            id: project.clone(),
            title: "P".into(),
            archived: false,
            version: None,
        }];
        model.workspaces = vec![
            WorkspaceRow {
                key: k_done.clone(),
                title: "DoneWs".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: k_run.clone(),
                title: "RunWs".into(),
                project: "P".into(),
                project_id: project,
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: k_orphan.clone(),
                title: "Orphan".into(),
                project: "Missing".into(),
                project_id: missing,
                checkout: None,
                naming: None,
            },
        ];

        let overrides = HashMap::from([
            (k_run, ActivityLevel::Running),
            (k_done, ActivityLevel::Done),
            (k_orphan, ActivityLevel::Error),
        ]);
        let mut nav = WorkspaceNavigator::default();
        let rows = nav.rows_with_statuses(
            &model,
            NavigatorMode::Activity,
            None,
            None,
            Some(&overrides),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "RunWs");
        assert_eq!(rows[0].status(), ActivityLevel::Running);
        assert!(rows[0].section_start);
        assert_eq!(rows[1].title, "DoneWs");
        assert_eq!(rows[1].status(), ActivityLevel::Done);
        assert!(rows[1].section_start);
        assert_eq!(rows[2].title, "Orphan");
        assert_eq!(rows[2].status(), ActivityLevel::Normal);
        assert!(rows[2].section_start);
    }

    #[test]
    fn promoted_secondary_host_is_not_duplicated_in_all_hosts_view() {
        let backend_a = BackendId::parse("host-a").unwrap();
        let backend_b = BackendId::parse("host-b").unwrap();
        let service_a = ServiceId {
            backend: backend_a.clone(),
            epoch: 1,
        };
        let service_b = ServiceId {
            backend: backend_b.clone(),
            epoch: 1,
        };
        let project_a =
            ProjectId::from_persisted_path(std::path::Path::new("/tmp/project-a")).unwrap();
        let project_b =
            ProjectId::from_persisted_path(std::path::Path::new("/tmp/project-b")).unwrap();
        let row_a = ProjectRow {
            id: project_a.clone(),
            title: "Project A".into(),
            archived: false,
            version: None,
        };
        let row_b = ProjectRow {
            id: project_b.clone(),
            title: "Project B".into(),
            archived: false,
            version: None,
        };

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(service_a.clone());
        model.projects = vec![row_a.clone()];
        model.daemons = vec![
            crate::snapshot::DaemonRow {
                id: None,
                key: "host-a".into(),
                label: "Host A".into(),
                primary: false,
                endpoint: crate::snapshot::DaemonEndpointSummary::Remote {
                    host: "192.168.1.10".into(),
                    port: 47879,
                },
                service: Some(service_a),
                hostname: None,
                verified_backend: Some(backend_a),
                connecting: false,
                connected: true,
                connect_supported: true,
                member_feed: Default::default(),
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: vec![row_a],
                workspaces: vec![],
            },
            crate::snapshot::DaemonRow {
                id: None,
                key: "host-b".into(),
                label: "Host B".into(),
                primary: false,
                endpoint: crate::snapshot::DaemonEndpointSummary::Remote {
                    host: "192.168.1.11".into(),
                    port: 47879,
                },
                service: Some(service_b),
                hostname: None,
                verified_backend: Some(backend_b),
                connecting: false,
                connected: true,
                connect_supported: true,
                member_feed: Default::default(),
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: vec![row_b],
                workspaces: vec![],
            },
        ];

        let mut nav = WorkspaceNavigator::default();
        let rows = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Project A");
        assert_eq!(rows[1].title, "Project B");
    }
}

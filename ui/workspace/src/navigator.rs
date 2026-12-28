//! Pure workspace/project navigator tree and activity-list projection.
use std::collections::{HashMap, HashSet};

use morino_api::{BackendId, ServiceId, WorkspaceKey, observe::summary::Activity};
use morino_domain::workspace::ProjectId;
use morino_ui_core::store::{ClientStore, ProjectKey, Selector};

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
    pub fn from_member_activity(activity: Option<Activity>) -> Self {
        match activity {
            Some(Activity::Error) => Self::Error,
            Some(Activity::NeedsAttention | Activity::Active) => Self::Running,
            Some(Activity::Completed | Activity::Idle | Activity::Unknown) | None => Self::Normal,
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
    collapsed: HashSet<(Option<BackendId>, ProjectId)>,
    last_selected: Option<WorkspaceKey>,
}

impl WorkspaceNavigator {
    pub fn toggle(&mut self, backend: Option<&BackendId>, project: &ProjectId) {
        let key = (backend.cloned(), project.clone());
        if !self.collapsed.remove(&key) {
            self.collapsed.insert(key);
        }
    }

    pub fn expand(&mut self, backend: Option<&BackendId>, project: &ProjectId) {
        self.collapsed.remove(&(backend.cloned(), project.clone()));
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
        if model.daemons.is_empty() {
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
        } else {
            self.backend = model
                .daemons
                .iter()
                .find(|d| d.primary)
                .and_then(|d| {
                    d.service
                        .as_ref()
                        .map(|service| service.backend.clone())
                        .or_else(|| d.verified_backend.clone())
                })
                .or_else(|| {
                    model
                        .registry_service
                        .as_ref()
                        .map(|service| service.backend.clone())
                });
        }

        let top_level_belongs_to_secondary = model.registry_service.is_some()
            && model
                .daemons
                .iter()
                .any(|d| !d.primary && d.service == model.registry_service);
        let primary_daemon = model.daemons.iter().find(|d| d.primary);
        let secondary_target =
            host_filter.and_then(|key| model.daemons.iter().find(|d| !d.primary && d.key == key));
        let include_primary = secondary_target.is_none()
            && (primary_daemon.is_some()
                || (!top_level_belongs_to_secondary
                    && (model.daemons.is_empty() || model.registry_service.is_some())));

        let mut groups = Vec::new();
        let mut included_primary_service: Option<ServiceId> = None;
        let (primary_projects, primary_workspaces, primary_service) =
            if let Some(daemon) = primary_daemon {
                if !top_level_belongs_to_secondary
                    && daemon.projects.is_empty()
                    && daemon.workspaces.is_empty()
                {
                    (
                        &model.projects,
                        &model.workspaces,
                        model
                            .registry_service
                            .clone()
                            .or_else(|| daemon.service.clone()),
                    )
                } else {
                    (
                        &daemon.projects,
                        &daemon.workspaces,
                        daemon.service.clone().or_else(|| {
                            (!top_level_belongs_to_secondary)
                                .then(|| model.registry_service.clone())
                                .flatten()
                        }),
                    )
                }
            } else {
                (
                    &model.projects,
                    &model.workspaces,
                    model.registry_service.clone(),
                )
            };
        if include_primary {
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

        for daemon in &extra_daemons {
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

        if mode == NavigatorMode::Projects
            && let Some(store) = store
        {
            let global = store.read(&Selector::global_project_order()).value;
            if !global.projects.is_empty() {
                let rank: HashMap<ProjectKey, usize> = global
                    .projects
                    .iter()
                    .enumerate()
                    .map(|(i, key)| (key.clone(), i))
                    .collect();
                groups.sort_by_key(|(service, project, _, _)| {
                    service
                        .as_ref()
                        .and_then(|s| {
                            rank.get(&ProjectKey {
                                backend: s.backend.clone(),
                                project: project.id.clone(),
                            })
                            .copied()
                        })
                        .unwrap_or(usize::MAX)
                });
            }
        }

        if self.last_selected != model.selected
            && let Some(selected) = &model.selected
            && let Some((service, parent, _, _)) = groups
                .iter()
                .find(|(_, _, children, _)| children.iter().any(|w| &w.key == selected))
        {
            self.collapsed.remove(&(
                service.as_ref().map(|s| s.backend.clone()),
                parent.id.clone(),
            ));
        }
        self.last_selected = model.selected.clone();

        self.collapsed.retain(|(backend, id)| {
            groups.iter().any(|(service, project, _, _)| {
                service.as_ref().map(|s| &s.backend) == backend.as_ref() && &project.id == id
            })
        });

        let mut rows = Vec::new();
        for (service, project, children, diagnostic) in groups {
            let expanded = diagnostic.is_some()
                || !self.collapsed.contains(&(
                    service.as_ref().map(|s| s.backend.clone()),
                    project.id.clone(),
                ));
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
                primary_workspaces
                    .iter()
                    .filter(|row| {
                        !primary_projects
                            .iter()
                            .any(|project| project.id == row.project_id)
                    })
                    .map(|row| NavigatorRow {
                        service: primary_service.clone(),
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
        for daemon in &extra_daemons {
            rows.extend(
                daemon
                    .workspaces
                    .iter()
                    .filter(|row| {
                        !daemon
                            .projects
                            .iter()
                            .any(|project| project.id == row.project_id)
                    })
                    .map(|row| NavigatorRow {
                        service: daemon.service.clone(),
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
            let occurrence = occurrences
                .entry((
                    row.service.as_ref().map(|service| service.backend.clone()),
                    row.target.clone(),
                ))
                .or_insert(0);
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
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    use morino_api::observe::summary::WorkspaceActivity;
    use morino_domain::workspace::WorkspaceId;
    use morino_ui_core::store::{Patch, ProjectListOrderIntent, ProjectOrderIntent};
    use tokio::runtime::Builder;

    use super::*;
    use crate::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState, ReconnectSnapshot};

    #[test]
    fn projects_mode_keeps_empty_project_empty_and_toggles_disclosure() {
        let backend = BackendId::parse("local").unwrap();
        let service = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let p_empty = ProjectId::from_persisted_path(Path::new("/tmp/empty")).unwrap();
        let p_full = ProjectId::from_persisted_path(Path::new("/tmp/full")).unwrap();
        let ws = WorkspaceKey {
            backend: backend.clone(),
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

        nav.toggle(Some(&backend), &p_full);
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
        let project = ProjectId::from_persisted_path(Path::new("/tmp/p")).unwrap();
        let missing = ProjectId::from_persisted_path(Path::new("/tmp/missing")).unwrap();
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
                activity: Activity::Active,
                running: 1,
            },
        );
        activity.insert(
            k_err.clone(),
            WorkspaceActivity {
                activity: Activity::Error,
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
        let p_first = ProjectId::from_persisted_path(Path::new("/tmp/first")).unwrap();
        let p_second = ProjectId::from_persisted_path(Path::new("/tmp/second")).unwrap();
        let p_remote = ProjectId::from_persisted_path(Path::new("/tmp/remote")).unwrap();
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

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(
            std::env::temp_dir().join(format!("morino-ws-nav-test-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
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

        // Global project order interleaves projects across primary and secondary daemons.
        let global_rev = store.read(&Selector::global_project_order()).revision;
        let k_first = ProjectKey {
            backend: primary_backend.clone(),
            project: model.projects[0].id.clone(),
        };
        let k_second = ProjectKey {
            backend: primary_backend,
            project: p_second,
        };
        let k_remote = ProjectKey {
            backend: model.daemons[0].service.as_ref().unwrap().backend.clone(),
            project: model.daemons[0].projects[0].id.clone(),
        };
        store
            .submit(Patch::GlobalProjectOrder {
                expected: global_rev,
                intent: ProjectListOrderIntent::Move {
                    moved: k_remote.clone(),
                    before: Some(k_first.clone()),
                    visible: vec![k_second, k_first, k_remote],
                },
            })
            .unwrap();
        let interleaved = nav.rows(&model, NavigatorMode::Projects, Some(&store), None);
        assert_eq!(interleaved[0].title, "Second");
        assert_eq!(interleaved[1].title, "RemoteProj");
        assert_eq!(interleaved[2].title, "R");
        assert_eq!(interleaved[3].title, "First");
        assert_eq!(interleaved[4].title, "B");
        assert_eq!(interleaved[5].title, "A");

        let filtered = nav.rows(&model, NavigatorMode::Projects, Some(&store), Some("sec"));
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].title, "RemoteProj");
        assert_eq!(filtered[1].title, "R");
    }

    #[test]
    fn activity_mode_groups_done_section_from_status_overrides_and_ignores_invalid_rows() {
        let backend = BackendId::parse("local").unwrap();
        let project = ProjectId::from_persisted_path(Path::new("/tmp/p")).unwrap();
        let missing = ProjectId::from_persisted_path(Path::new("/tmp/missing")).unwrap();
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
        let project_a = ProjectId::from_persisted_path(Path::new("/tmp/project-a")).unwrap();
        let project_b = ProjectId::from_persisted_path(Path::new("/tmp/project-b")).unwrap();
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
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: Default::default(),
                link_health: None,
                reconnect: Default::default(),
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
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: Default::default(),
                link_health: None,
                reconnect: Default::default(),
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

    #[test]
    fn selecting_remote_workspace_keeps_primary_projects_in_all_hosts_and_filter_views() {
        let local_backend = BackendId::parse("local").unwrap();
        let remote_backend = BackendId::parse("fedora").unwrap();
        let local_service = ServiceId {
            backend: local_backend.clone(),
            epoch: 1,
        };
        let remote_service = ServiceId {
            backend: remote_backend.clone(),
            epoch: 1,
        };
        let p_local = ProjectId::from_persisted_path(Path::new("/tmp/local-proj")).unwrap();
        let p_remote = ProjectId::from_persisted_path(Path::new("/tmp/remote-proj")).unwrap();
        let ws_local = WorkspaceKey {
            backend: local_backend.clone(),
            workspace: WorkspaceId::parse("ws-local").unwrap(),
        };
        let ws_remote = WorkspaceKey {
            backend: remote_backend.clone(),
            workspace: WorkspaceId::parse("ws-remote").unwrap(),
        };
        let local_proj_row = ProjectRow {
            id: p_local.clone(),
            title: "LocalProj".into(),
            archived: false,
            version: None,
        };
        let remote_proj_row = ProjectRow {
            id: p_remote.clone(),
            title: "IMSWeb".into(),
            archived: false,
            version: None,
        };
        let local_ws_row = WorkspaceRow {
            key: ws_local.clone(),
            title: "LocalWs".into(),
            project: "LocalProj".into(),
            project_id: p_local.clone(),
            checkout: None,
            naming: None,
        };
        let remote_ws_row = WorkspaceRow {
            key: ws_remote.clone(),
            title: "RemoteWs".into(),
            project: "IMSWeb".into(),
            project_id: p_remote.clone(),
            checkout: None,
            naming: None,
        };

        // Start with local workspace active and collapse the local project.
        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(local_service.clone());
        model.projects = vec![local_proj_row.clone()];
        model.workspaces = vec![local_ws_row.clone()];
        model.selected = Some(ws_local);
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: crate::snapshot::LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                },
                service: Some(local_service.clone()),
                hostname: Some("mac.local".into()),
                verified_backend: Some(local_backend.clone()),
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
                registry_version: None,
                projects: vec![local_proj_row],
                workspaces: vec![local_ws_row],
            },
            DaemonRow {
                id: None,
                key: "fedora-texas".into(),
                label: "fedora-texas".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "192.168.31.160".into(),
                    port: 47879,
                },
                service: Some(remote_service.clone()),
                hostname: Some("fedora-texas".into()),
                verified_backend: Some(remote_backend),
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
                projects: vec![remote_proj_row.clone()],
                workspaces: vec![remote_ws_row.clone()],
            },
        ];

        let mut nav = WorkspaceNavigator::default();
        let initial = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(initial.len(), 4);
        nav.toggle(Some(&local_backend), &p_local);
        let collapsed = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(collapsed.len(), 3);
        assert_eq!(collapsed[0].title, "LocalProj");
        assert!(!collapsed[0].expanded);

        // Simulate selecting the remote workspace (`apply_secondary_to_model`).
        model.registry_service = Some(remote_service);
        model.projects = vec![remote_proj_row];
        model.workspaces = vec![remote_ws_row];
        model.selected = Some(ws_remote);

        let all_rows = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(all_rows.len(), 3);
        assert_eq!(all_rows[0].title, "LocalProj");
        assert!(!all_rows[0].expanded);
        assert_eq!(all_rows[0].service, Some(local_service));
        assert_eq!(all_rows[1].title, "IMSWeb");
        assert_eq!(all_rows[2].title, "RemoteWs");
        assert!(all_rows[2].selected);

        let local_only = nav.rows(
            &model,
            NavigatorMode::Projects,
            None,
            Some(crate::snapshot::LOCAL_DAEMON_ROW),
        );
        assert_eq!(local_only.len(), 1);
        assert_eq!(local_only[0].title, "LocalProj");

        let remote_only = nav.rows(&model, NavigatorMode::Projects, None, Some("fedora-texas"));
        assert_eq!(remote_only.len(), 2);
        assert_eq!(remote_only[0].title, "IMSWeb");
        assert_eq!(remote_only[1].title, "RemoteWs");
        assert!(remote_only[1].selected);

        // When primary has zero projects and a remote workspace is promoted,
        // local filter stays empty and All hosts shows remote once without duplication.
        model.daemons[0].projects.clear();
        model.daemons[0].workspaces.clear();
        let empty_local = nav.rows(
            &model,
            NavigatorMode::Projects,
            None,
            Some(crate::snapshot::LOCAL_DAEMON_ROW),
        );
        assert!(empty_local.is_empty());

        let all_with_empty_local = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(all_with_empty_local.len(), 2);
        assert_eq!(all_with_empty_local[0].title, "IMSWeb");
        assert_eq!(all_with_empty_local[1].title, "RemoteWs");
    }

    #[test]
    fn all_hosts_shows_all_daemons_even_when_primary_reconnecting_or_paths_match() {
        let local_backend = BackendId::parse("local").unwrap();
        let fedora_backend = BackendId::parse("fedora").unwrap();
        let ubuntu_backend = BackendId::parse("ubuntu").unwrap();
        let fedora_service = ServiceId {
            backend: fedora_backend.clone(),
            epoch: 1,
        };
        let ubuntu_service = ServiceId {
            backend: ubuntu_backend.clone(),
            epoch: 1,
        };
        let p_local = ProjectId::from_persisted_path(Path::new("/Users/texas/local-app")).unwrap();
        let p_shared = ProjectId::from_persisted_path(Path::new("/home/texas/app")).unwrap();
        let p_missing = ProjectId::from_persisted_path(Path::new("/home/texas/missing")).unwrap();
        let ws_local = WorkspaceKey {
            backend: local_backend.clone(),
            workspace: WorkspaceId::parse("ws-local").unwrap(),
        };
        let ws_fedora = WorkspaceKey {
            backend: fedora_backend.clone(),
            workspace: WorkspaceId::parse("ws-fedora").unwrap(),
        };
        let ws_fedora_orphan = WorkspaceKey {
            backend: fedora_backend.clone(),
            workspace: WorkspaceId::parse("ws-orphan").unwrap(),
        };
        let ws_ubuntu = WorkspaceKey {
            backend: ubuntu_backend.clone(),
            workspace: WorkspaceId::parse("ws-ubuntu").unwrap(),
        };

        let shared_proj = ProjectRow {
            id: p_shared.clone(),
            title: "app".into(),
            archived: false,
            version: None,
        };
        let fedora_ws = WorkspaceRow {
            key: ws_fedora.clone(),
            title: "FedoraWs".into(),
            project: "app".into(),
            project_id: p_shared.clone(),
            checkout: None,
            naming: None,
        };
        let fedora_orphan = WorkspaceRow {
            key: ws_fedora_orphan,
            title: "FedoraOrphan".into(),
            project: "missing".into(),
            project_id: p_missing,
            checkout: None,
            naming: None,
        };

        let mut model = Snapshot::connecting(5);
        model.connected = true;
        model.registry_service = Some(fedora_service.clone());
        model.projects = vec![shared_proj.clone()];
        model.workspaces = vec![fedora_ws.clone(), fedora_orphan.clone()];
        model.selected = Some(ws_fedora);
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: crate::snapshot::LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: "/tmp/local.sock".into(),
                },
                service: None,
                hostname: Some("mac.local".into()),
                verified_backend: Some(local_backend),
                connecting: true,
                connected: false,
                connect_supported: false,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Stale,
                link_health: None,
                reconnect: ReconnectSnapshot::default(),
                error: Some("reconnecting".into()),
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
                    id: p_local.clone(),
                    title: "LocalApp".into(),
                    archived: false,
                    version: None,
                }],
                workspaces: vec![WorkspaceRow {
                    key: ws_local,
                    title: "LocalWs".into(),
                    project: "LocalApp".into(),
                    project_id: p_local,
                    checkout: None,
                    naming: None,
                }],
            },
            DaemonRow {
                id: None,
                key: "fedora-texas".into(),
                label: "fedora-texas".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "192.168.31.160".into(),
                    port: 47879,
                },
                service: Some(fedora_service),
                hostname: Some("fedora-texas".into()),
                verified_backend: Some(fedora_backend),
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
                projects: vec![shared_proj.clone()],
                workspaces: vec![fedora_ws, fedora_orphan],
            },
            DaemonRow {
                id: None,
                key: "ubuntu-box".into(),
                label: "ubuntu-box".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "192.168.31.161".into(),
                    port: 47879,
                },
                service: Some(ubuntu_service),
                hostname: Some("ubuntu-box".into()),
                verified_backend: Some(ubuntu_backend),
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
                projects: vec![shared_proj],
                workspaces: vec![WorkspaceRow {
                    key: ws_ubuntu,
                    title: "UbuntuWs".into(),
                    project: "app".into(),
                    project_id: p_shared.clone(),
                    checkout: None,
                    naming: None,
                }],
            },
        ];

        let mut nav = WorkspaceNavigator::default();
        let rows = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].title, "LocalApp");
        assert_eq!(rows[0].diagnostic, None);
        assert_eq!(rows[1].title, "LocalWs");
        assert_eq!(rows[1].diagnostic, None);
        assert_eq!(rows[2].title, "app");
        assert_eq!(rows[2].occurrence, 0);
        assert_eq!(rows[3].title, "FedoraWs");
        assert!(rows[3].selected);
        assert_eq!(rows[4].title, "app");
        assert_eq!(rows[4].occurrence, 0);
        assert_eq!(rows[5].title, "UbuntuWs");
        assert_eq!(rows[6].title, "FedoraOrphan");
        assert_eq!(rows[6].diagnostic, Some("Project authority unavailable"));
        assert_eq!(rows[2].target, NavigatorTarget::Project(p_shared.clone()));
        assert_eq!(rows[4].target, NavigatorTarget::Project(p_shared.clone()));

        let fedora_backend = model.daemons[1].verified_backend.clone().unwrap();
        nav.toggle(Some(&fedora_backend), &p_shared);
        let collapsed = nav.rows(&model, NavigatorMode::Projects, None, None);
        assert_eq!(collapsed.len(), 6);
        assert!(!collapsed[2].expanded);
        assert!(collapsed[3].expanded);
        assert_eq!(collapsed[4].title, "UbuntuWs");
    }
}

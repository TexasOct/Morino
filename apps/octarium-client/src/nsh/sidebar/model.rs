//! Pure sidebar projection model and workspace display summary (UI-independent).

use std::collections::{HashMap, HashSet};

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey, observe::summary::Activity as MemberActivity,
};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_git::reader::WorkspaceGitSummary;
use octarium_ui_store::{ClientStore, ProjectKey, Selector};
use octarium_ui_theme::style::StatusLight;
use octarium_ui_workspace::snapshot::{ProjectRow, Snapshot, WorkspaceRow};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::nsh::sidebar) enum Target {
    Project(ProjectId),
    NewWorkspace(ProjectId),
    Workspace(ProjectId, WorkspaceKey),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::nsh) enum Mode {
    #[default]
    Projects,
    Activity,
}

/// The three states a workspace row shows, in the same grammar as a session
/// tab: running, error, or normal.
pub(in crate::nsh::sidebar) fn status(model: &Snapshot, key: &WorkspaceKey) -> StatusLight {
    match model.member_activity.get(key).map(|row| row.activity) {
        Some(MemberActivity::Error) => StatusLight::Error,
        Some(MemberActivity::NeedsAttention | MemberActivity::Active) => StatusLight::Running,
        Some(MemberActivity::Completed | MemberActivity::Idle | MemberActivity::Unknown) | None => {
            StatusLight::Normal
        }
    }
}

pub(in crate::nsh::sidebar) fn rank(status: StatusLight) -> u8 {
    match status {
        StatusLight::Error => 0,
        StatusLight::Running => 1,
        StatusLight::Done => 2,
        StatusLight::Normal => 3,
    }
}

pub(in crate::nsh::sidebar) const fn message(status: StatusLight) -> MessageId {
    match status {
        StatusLight::Error => MessageId::NavigatorStatusError,
        StatusLight::Running => MessageId::NavigatorStatusRunning,
        StatusLight::Done => MessageId::NavigatorStatusDone,
        StatusLight::Normal => MessageId::NavigatorStatusNormal,
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::nsh::sidebar) struct Summary {
    pub(super) daemon: String,
    pub(super) host_index: usize,
    pub(super) project: Option<String>,
    pub(super) project_title: String,
    pub(super) git: Option<WorkspaceGitSummary>,
    pub(super) status: StatusLight,
}

impl Summary {
    pub(super) fn for_workspace(
        model: &Snapshot,
        row: &WorkspaceRow,
        git: &HashMap<WorkspaceKey, WorkspaceGitSummary>,
        mode: Mode,
        valid: bool,
    ) -> Self {
        let daemon = model
            .daemons
            .iter()
            .find(|d| {
                d.service
                    .as_ref()
                    .is_some_and(|service| service.backend == row.key.backend)
            })
            .and_then(|d| {
                d.hostname
                    .clone()
                    .or_else(|| d.primary.then(|| model.server_hostname.clone()).flatten())
                    .or_else(|| Some(d.label.clone()))
            })
            .or_else(|| {
                model
                    .registry_service
                    .as_ref()
                    .filter(|service| service.backend == row.key.backend)
                    .and(model.server_hostname.as_ref())
                    .cloned()
            })
            .unwrap_or_else(|| row.key.backend.as_str().to_owned());
        let host_index = model
            .daemons
            .iter()
            .position(|d| {
                d.service
                    .as_ref()
                    .is_some_and(|service| service.backend == row.key.backend)
            })
            .unwrap_or(0);
        Self {
            daemon,
            host_index,
            project: (mode == Mode::Activity).then(|| row.project.clone()),
            project_title: row.project.clone(),
            git: valid.then(|| git.get(&row.key).cloned()).flatten(),
            status: if valid {
                status(model, &row.key)
            } else {
                StatusLight::Normal
            },
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::nsh::sidebar) struct Row {
    pub(super) service: Option<ServiceId>,
    pub(super) request: u64,
    pub(super) target: Target,
    pub(super) occurrence: usize,
    pub(super) title: String,
    pub(super) diagnostic: Option<&'static str>,
    pub(super) expanded: bool,
    pub(super) selected: bool,
    pub(super) summary: Option<Summary>,
    pub(super) section_start: bool,
}

impl Row {
    pub(in crate::nsh::sidebar) fn status(&self) -> StatusLight {
        self.summary
            .as_ref()
            .map_or(StatusLight::Normal, |summary| summary.status)
    }
}

pub(in crate::nsh::sidebar) struct RowFacts {
    pub(super) git_summaries: Option<HashMap<WorkspaceKey, WorkspaceGitSummary>>,
    pub(super) git_observed: Option<(WorkspaceKey, WorkspaceGitSummary)>,
}

#[derive(Default)]
pub(in crate::nsh::sidebar) struct SidebarProjection {
    backend: Option<BackendId>,
    git_service: Option<ServiceId>,
    git: HashMap<WorkspaceKey, WorkspaceGitSummary>,
    collapsed: HashSet<ProjectId>,
    last_selected: Option<WorkspaceKey>,
}

impl SidebarProjection {
    fn is_expanded(&self, project: &ProjectId) -> bool {
        !self.collapsed.contains(project)
    }

    pub(in crate::nsh::sidebar) fn toggle(&mut self, project: &ProjectId) {
        if !self.collapsed.remove(project) {
            self.collapsed.insert(project.clone());
        }
    }

    pub(in crate::nsh::sidebar) fn rows(
        &mut self,
        model: &Snapshot,
        facts: RowFacts,
        mode: Mode,
        store: Option<&ClientStore>,
        host_filter: Option<&str>,
    ) -> Vec<Row> {
        let RowFacts {
            git_summaries,
            git_observed,
        } = facts;
        let backend = model
            .registry_service
            .as_ref()
            .map(|service| service.backend.clone());
        if self.backend != backend {
            *self = Self {
                backend: backend.clone(),
                ..Self::default()
            };
        }
        if self.git_service != model.registry_service {
            self.git_service = model.registry_service.clone();
            self.git.clear();
        }
        if let Some((key, summary)) = git_observed {
            self.git.insert(key, summary);
        }
        if let Some(summaries) = git_summaries {
            for (key, summary) in summaries {
                self.git.entry(key).or_insert(summary);
            }
        }
        let has_workspace = |key: &WorkspaceKey| {
            model.workspaces.iter().any(|row| &row.key == key)
                || model
                    .daemons
                    .iter()
                    .any(|d| d.workspaces.iter().any(|row| &row.key == key))
        };
        self.git.retain(|key, _| has_workspace(key));

        let secondary_target =
            host_filter.and_then(|key| model.daemons.iter().find(|d| !d.primary && d.key == key));
        let include_primary = secondary_target.is_none();

        let mut groups = Vec::new();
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
                if mode == Mode::Projects && diagnostic.is_none() {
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
                .filter(|d| !d.primary && (!d.projects.is_empty() || !d.workspaces.is_empty()))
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
                if mode == Mode::Projects && diagnostic.is_none() {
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
            let expanded = diagnostic.is_some() || self.is_expanded(&project.id);
            if mode == Mode::Projects {
                rows.push(Row {
                    service: service.clone(),
                    request: model.request,
                    target: Target::Project(project.id.clone()),
                    occurrence: 0,
                    title: project.title.clone(),
                    diagnostic,
                    expanded,
                    selected: false,
                    summary: None,
                    section_start: false,
                });
            }
            if mode == Mode::Projects
                && !project.archived
                && expanded
                && children.is_empty()
                && diagnostic.is_none()
            {
                rows.push(Row {
                    service: service.clone(),
                    request: model.request,
                    target: Target::NewWorkspace(project.id.clone()),
                    occurrence: 0,
                    title: project.title.clone(),
                    diagnostic: None,
                    expanded: false,
                    selected: false,
                    summary: None,
                    section_start: false,
                });
            }
            if expanded || mode == Mode::Activity {
                rows.extend(children.into_iter().map(|row| Row {
                    service: service.clone(),
                    request: model.request,
                    target: Target::Workspace(project.id.clone(), row.key.clone()),
                    occurrence: 0,
                    title: row.title.clone(),
                    diagnostic,
                    summary: Some(Summary::for_workspace(
                        model,
                        row,
                        &self.git,
                        mode,
                        diagnostic.is_none(),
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
                    .map(|row| Row {
                        service: model.registry_service.clone(),
                        request: model.request,
                        target: Target::Workspace(row.project_id.clone(), row.key.clone()),
                        occurrence: 0,
                        title: row.title.clone(),
                        diagnostic: Some("Project authority unavailable"),
                        summary: Some(Summary::for_workspace(model, row, &self.git, mode, false)),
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
        if mode == Mode::Activity {
            rows.sort_by_key(|row| rank(row.status()));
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
    mode: Mode,
    store: Option<&ClientStore>,
    backend: Option<&BackendId>,
) -> Vec<&'a ProjectRow> {
    let mut ordered: Vec<&ProjectRow> = projects.iter().collect();
    if mode == Mode::Projects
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
    use super::*;
    use octarium_api::observe::summary::WorkspaceActivity;
    use octarium_domain::workspace::WorkspaceId;
    use std::sync::Arc;

    fn facts() -> RowFacts {
        RowFacts {
            git_summaries: None,
            git_observed: None,
        }
    }

    #[test]
    fn projects_mode_shows_new_workspace_placeholder_and_toggles_disclosure() {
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

        let mut proj = SidebarProjection::default();
        let rows = proj.rows(&model, facts(), Mode::Projects, None, None);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].target, Target::Project(p_empty.clone()));
        assert_eq!(rows[1].target, Target::NewWorkspace(p_empty.clone()));
        assert_eq!(rows[2].target, Target::Project(p_full.clone()));
        assert_eq!(
            rows[3].target,
            Target::Workspace(p_full.clone(), ws.clone())
        );

        proj.toggle(&p_full);
        let collapsed = proj.rows(&model, facts(), Mode::Projects, None, None);
        assert_eq!(collapsed.len(), 3);

        // Selecting a workspace expands its collapsed parent project automatically.
        model.selected = Some(ws.clone());
        let auto_expanded = proj.rows(&model, facts(), Mode::Projects, None, None);
        assert_eq!(auto_expanded.len(), 4);
        assert!(auto_expanded[3].selected);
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
                key: k_run.clone(),
                title: "Run".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: k_err.clone(),
                title: "Err".into(),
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

        let mut proj = SidebarProjection::default();
        let rows = proj.rows(&model, facts(), Mode::Activity, None, None);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "Err");
        assert!(rows[0].section_start);
        assert_eq!(rows[1].title, "Run");
        assert!(rows[1].section_start);
        assert_eq!(rows[2].title, "Orphan");
        assert!(rows[2].section_start);
        assert_eq!(rows[2].diagnostic, Some("Project authority unavailable"));
    }
}

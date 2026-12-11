//! Presentation-only bridge to the shared ordered/disclosure owner. Virtual
//! project IDs are retained per Backend; they never escape as registry authority.
use std::collections::HashMap;

use octarium_api::{BackendId, ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;

use super::summary::Summary;
use crate::nsh::{
    ui::shell::sidebar::model::{NavigationModel, ProjectRow},
    window::model::{Model, WorkspaceGitSummary},
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Project(ProjectId),
    NewWorkspace(ProjectId),
    Workspace(ProjectId, WorkspaceKey),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Projects,
    Activity,
}

#[derive(Clone, PartialEq)]
pub(super) struct Row {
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
    fn status(&self) -> octarium_ui_theme::style::StatusLight {
        self.summary
            .as_ref()
            .map_or(Default::default(), |summary| summary.status)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HostSelection {
    pub(super) key: String,
    pub(super) backend: Option<BackendId>,
}

#[derive(Default)]
pub(super) struct Binding {
    backend: Option<BackendId>,
    git_service: Option<ServiceId>,
    git: HashMap<WorkspaceKey, WorkspaceGitSummary>,
    agents: HashMap<WorkspaceKey, Vec<&'static octarium_ui_theme::brand::AgentMark>>,
    projects: HashMap<ProjectId, ProjectId>,
    next_project: u64,
    navigation: NavigationModel,
}

impl Binding {
    fn project_key(&mut self, id: &ProjectId, backend: &BackendId) -> ProjectId {
        self.projects
            .entry(id.clone())
            .or_insert_with(|| {
                // A bounded, collision-free namespace, not a caption or row index.
                // Domain project paths may already occupy their full length limit.
                let backend = backend
                    .as_str()
                    .bytes()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                let serial = self.next_project;
                self.next_project += 1;
                ProjectId::from_persisted_path(std::path::Path::new(&format!(
                    "/navigation/{backend}/{serial}"
                )))
                .expect("bounded ASCII navigation identity")
            })
            .clone()
    }

    pub(super) fn rows(
        &mut self,
        model: &Model,
        git: Option<&octarium_ui_git::kernel::GitState>,
        sessions: Option<&std::rc::Rc<octarium_ui_sessions::window::SessionsWindowState>>,
        mode: Mode,
        lights: &HashMap<octarium_api::WorkspaceKey, octarium_ui_theme::style::StatusLight>,
    ) -> Vec<Row> {
        self.ordered_rows(model, git, sessions, mode, lights, None)
    }

    pub(super) fn ordered_rows(
        &mut self,
        model: &Model,
        git: Option<&octarium_ui_git::kernel::GitState>,
        sessions: Option<&std::rc::Rc<octarium_ui_sessions::window::SessionsWindowState>>,
        mode: Mode,
        lights: &HashMap<octarium_api::WorkspaceKey, octarium_ui_theme::style::StatusLight>,
        store: Option<&crate::nsh::window::presentation_contract::ClientStore>,
    ) -> Vec<Row> {
        self.ordered_rows_for_host(model, git, sessions, mode, lights, store, None)
    }

    pub(super) fn ordered_rows_for_host(
        &mut self,
        model: &Model,
        git: Option<&octarium_ui_git::kernel::GitState>,
        sessions: Option<&std::rc::Rc<octarium_ui_sessions::window::SessionsWindowState>>,
        mode: Mode,
        lights: &HashMap<octarium_api::WorkspaceKey, octarium_ui_theme::style::StatusLight>,
        store: Option<&crate::nsh::window::presentation_contract::ClientStore>,
        host_filter: Option<&HostSelection>,
    ) -> Vec<Row> {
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
        // Retain last observed Git facts within this daemon epoch. Unlike Git
        // identity, activity is live and is never carried across observation scopes.
        if self.git_service != model.registry_service {
            self.git_service = model.registry_service.clone();
            self.git.clear();
            self.agents.clear();
        }
        if let Some(git) = git {
            if let Some((key, summary)) = git.observed_summary(
                model.connected,
                model.request,
                model.registry_request,
                model.selected.as_ref(),
                model.registry_service.as_ref(),
            ) {
                self.git.insert(key, summary.into());
            }
            for (key, summary) in git.summaries() {
                self.git.entry(key).or_insert(summary.into());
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
        if model.connected
            && let Some(selected_key) = &model.selected
            && model
                .service
                .as_ref()
                .is_some_and(|service| service.backend == selected_key.backend)
        {
            let mut marks: Vec<&'static octarium_ui_theme::brand::AgentMark> = Vec::new();
            if let Some(sessions) = sessions {
                let rows = octarium_ui_sessions::store::rows(sessions.store);
                let tabs = octarium_ui_sessions::store::session_tabs(sessions.store);
                for row in &rows {
                    if row.key.workspace == *selected_key
                        && let Some(mark) = tabs
                            .get(&row.key)
                            .and_then(|tab| tab.settings_agent.as_deref())
                            .and_then(octarium_ui_theme::brand::agent_mark)
                        && !marks.contains(&mark)
                    {
                        marks.push(mark);
                    }
                }
            }
            if !marks.is_empty() {
                self.agents.insert(selected_key.clone(), marks);
            }
        }
        self.agents.retain(|key, _| has_workspace(key));

        let secondary_target = host_filter.and_then(|selection| {
            model
                .daemons
                .iter()
                .find(|d| !d.primary && d.key == selection.key)
        });
        let include_primary = secondary_target.is_none();

        let mut groups = Vec::new();
        let mut shared = Vec::new();
        if include_primary {
            let filter_backend = host_filter.and_then(|selection| selection.backend.as_ref());
            for project in ordered_projects(&model.projects, mode, store, backend.as_ref()) {
                let mut children = model
                    .workspaces
                    .iter()
                    .filter(|row| {
                        row.project_id == project.id
                            && filter_backend.is_none_or(|b| &row.key.backend == b)
                    })
                    .collect::<Vec<_>>();
                if project.archived && children.is_empty() {
                    continue;
                }
                let diagnostic = if backend.is_none() {
                    Some("Backend authority unavailable")
                } else if model
                    .projects
                    .iter()
                    .filter(|row| row.id == project.id)
                    .count()
                    != 1
                {
                    Some("Ambiguous project identity")
                } else if children
                    .iter()
                    .any(|row| Some(&row.key.backend) != backend.as_ref())
                {
                    Some("Foreign or mixed Backend authority")
                } else if children.iter().any(|row| {
                    model
                        .workspaces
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
                        backend.as_ref(),
                        &project.id,
                    );
                }
                let virtual_id = backend
                    .as_ref()
                    .map(|backend| self.project_key(&project.id, backend));
                if diagnostic.is_none() {
                    shared.push(ProjectRow {
                        id: virtual_id.clone().expect("validated Backend"),
                        workspaces: children
                            .iter()
                            .map(|row| row.key.workspace.clone())
                            .collect(),
                    });
                }
                groups.push((
                    model.registry_service.clone(),
                    project,
                    children,
                    virtual_id,
                    diagnostic,
                ));
            }
        }

        // Reserved multi-host expansion: project registries from connected
        // secondary daemons alongside (or filtered from) the primary daemon.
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
            let daemon_backend = daemon.service.as_ref().map(|s| s.backend.clone());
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
                let virtual_id = daemon_backend
                    .as_ref()
                    .map(|b| self.project_key(&project.id, b));
                if diagnostic.is_none() {
                    shared.push(ProjectRow {
                        id: virtual_id.clone().expect("validated Backend"),
                        workspaces: children
                            .iter()
                            .map(|row| row.key.workspace.clone())
                            .collect(),
                    });
                }
                groups.push((
                    daemon.service.clone(),
                    project,
                    children,
                    virtual_id,
                    diagnostic,
                ));
            }
        }

        let selected = model
            .selected
            .as_ref()
            .filter(|key| {
                shared
                    .iter()
                    .any(|project| project.workspaces.contains(&key.workspace))
            })
            .map(|key| key.workspace.clone());
        // These policies belong exclusively to NavigationModel: ordering,
        // disclosure preservation/pruning and selected-parent revelation.
        self.navigation.hydrate(&shared, selected);
        self.projects.retain(|id, _| {
            model.projects.iter().any(|row| &row.id == id)
                || model
                    .daemons
                    .iter()
                    .any(|d| !d.primary && d.projects.iter().any(|row| &row.id == id))
        });
        let mut rows = Vec::new();
        for (service, project, children, virtual_id, diagnostic) in groups {
            let expanded = diagnostic.is_some()
                || virtual_id
                    .as_ref()
                    .is_some_and(|id| self.navigation.is_expanded(id));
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
                        &self.agents,
                        mode,
                        diagnostic.is_none(),
                        lights.get(&row.key).copied(),
                    )),
                    section_start: false,
                    expanded: false,
                    selected: diagnostic.is_none()
                        && self.navigation.is_active(&row.key.workspace)
                        && model.selected.as_ref() == Some(&row.key),
                }));
            }
        }
        // Keep malformed, unparented facts visible without inventing authority.
        if include_primary {
            let filter_backend = host_filter.and_then(|selection| selection.backend.as_ref());
            rows.extend(
                model
                    .workspaces
                    .iter()
                    .filter(|row| {
                        filter_backend.is_none_or(|b| &row.key.backend == b)
                            && !model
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
                        summary: Some(Summary::for_workspace(
                            model,
                            row,
                            &self.git,
                            &self.agents,
                            mode,
                            false,
                            None,
                        )),
                        section_start: false,
                        expanded: false,
                        selected: false,
                    }),
            );
        }
        let mut occurrences = HashMap::new();
        for row in &mut rows {
            // Request admission gates actions, not shared hydration/disclosure.
            // Optimistic UI selection advances request before worker publication.
            let occurrence = occurrences.entry(row.target.clone()).or_insert(0);
            row.occurrence = *occurrence;
            *occurrence += 1;
        }
        if mode == Mode::Activity {
            rows.sort_by_key(|row| super::summary::rank(row.status()));
            let mut previous = None;
            for row in &mut rows {
                let status = row.status();
                row.section_start = previous != Some(status);
                previous = Some(status);
            }
        }
        rows
    }

    pub(super) fn toggle(&mut self, project: &ProjectId) {
        if let Some(key) = self.projects.get(project) {
            self.navigation.toggle_project(key);
        }
    }
}

fn ordered_projects<'a>(
    projects: &'a [crate::nsh::window::model::ProjectRow],
    mode: Mode,
    store: Option<&crate::nsh::window::presentation_contract::ClientStore>,
    backend: Option<&BackendId>,
) -> Vec<&'a crate::nsh::window::model::ProjectRow> {
    let mut ordered: Vec<&crate::nsh::window::model::ProjectRow> = projects.iter().collect();
    if mode == Mode::Projects
        && let (Some(store), Some(backend)) = (store, backend)
    {
        use crate::nsh::window::presentation_contract::Selector;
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
    children: &mut Vec<&crate::nsh::window::model::WorkspaceRow>,
    store: Option<&crate::nsh::window::presentation_contract::ClientStore>,
    backend: Option<&BackendId>,
    project_id: &ProjectId,
) {
    if let (Some(store), Some(backend)) = (store, backend) {
        use crate::nsh::window::presentation_contract::{ProjectKey, Selector};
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
mod tests;

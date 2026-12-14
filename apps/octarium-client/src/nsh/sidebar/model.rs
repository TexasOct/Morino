//! Sidebar presentation adapter over `octarium_ui_workspace::navigator`.

use std::collections::HashMap;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_store::ClientStore;
use octarium_ui_surface::plugin::WorkspaceVcsSummary;
use octarium_ui_theme::style::StatusLight;
pub(in crate::nsh) use octarium_ui_workspace::navigator::NavigatorMode as Mode;
pub(in crate::nsh::sidebar) use octarium_ui_workspace::navigator::NavigatorTarget as Target;
use octarium_ui_workspace::{
    navigator::{ActivityLevel, NavigatorRow, WorkspaceNavigator},
    snapshot::Snapshot,
};

fn status_light(level: ActivityLevel) -> StatusLight {
    match level {
        ActivityLevel::Error => StatusLight::Error,
        ActivityLevel::Running => StatusLight::Running,
        ActivityLevel::Done => StatusLight::Done,
        ActivityLevel::Normal => StatusLight::Normal,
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
    pub(super) vcs: Option<WorkspaceVcsSummary>,
    pub(super) status: StatusLight,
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
    pub(super) vcs_summaries: Option<HashMap<WorkspaceKey, WorkspaceVcsSummary>>,
    pub(super) vcs_observed: Option<(WorkspaceKey, WorkspaceVcsSummary)>,
}

#[derive(Default)]
pub(in crate::nsh::sidebar) struct SidebarProjection {
    navigator: WorkspaceNavigator,
    vcs_service: Option<ServiceId>,
    vcs: HashMap<WorkspaceKey, WorkspaceVcsSummary>,
}

impl SidebarProjection {
    pub(in crate::nsh::sidebar) fn toggle(&mut self, project: &ProjectId) {
        self.navigator.toggle(project);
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
            vcs_summaries,
            vcs_observed,
        } = facts;
        if self.vcs_service != model.registry_service {
            self.vcs_service = model.registry_service.clone();
            self.vcs.clear();
        }
        if let Some((key, summary)) = vcs_observed {
            self.vcs.insert(key, summary);
        }
        if let Some(summaries) = vcs_summaries {
            for (key, summary) in summaries {
                self.vcs.entry(key).or_insert(summary);
            }
        }
        self.vcs.retain(|key, _| model.has_workspace(key));

        self.navigator
            .rows(model, mode, store, host_filter)
            .into_iter()
            .map(|row| self.present_row(row))
            .collect()
    }

    fn present_row(&self, row: NavigatorRow) -> Row {
        let NavigatorRow {
            service,
            request,
            target,
            occurrence,
            title,
            diagnostic,
            expanded,
            selected,
            summary,
            section_start,
        } = row;
        let workspace_key = match &target {
            Target::Workspace(_, key) => Some(key),
            Target::Project(_) | Target::NewWorkspace(_) => None,
        };
        let summary = summary.map(|summary| {
            let valid = diagnostic.is_none();
            let vcs = valid
                .then(|| workspace_key.and_then(|key| self.vcs.get(key).cloned()))
                .flatten();
            Summary {
                daemon: summary.daemon,
                host_index: summary.host_index,
                project: summary.project,
                project_title: summary.project_title,
                vcs,
                status: status_light(summary.status),
            }
        });
        Row {
            service,
            request,
            target,
            occurrence,
            title,
            diagnostic,
            expanded,
            selected,
            summary,
            section_start,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_workspace::snapshot::{ProjectRow, WorkspaceRow};

    use super::*;

    #[test]
    fn attaches_vcs_summary_for_valid_rows_and_prunes_on_service_change() {
        let backend = BackendId::parse("local").unwrap();
        let service_1 = ServiceId {
            backend: backend.clone(),
            epoch: 1,
        };
        let service_2 = ServiceId {
            backend: backend.clone(),
            epoch: 2,
        };
        let project = ProjectId::from_persisted_path(std::path::Path::new("/tmp/p")).unwrap();
        let ws = WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("ws-1").unwrap(),
        };

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(service_1);
        model.projects = vec![ProjectRow {
            id: project.clone(),
            title: "P".into(),
            archived: false,
            version: None,
        }];
        model.workspaces = vec![WorkspaceRow {
            key: ws.clone(),
            title: "WS".into(),
            project: "P".into(),
            project_id: project,
            checkout: None,
            naming: None,
        }];

        let mut projection = SidebarProjection::default();
        let summary = WorkspaceVcsSummary {
            branch: Some("main".into()),
            worktree: PathBuf::from("/tmp/p"),
            linked_worktree: false,
        };
        let rows = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: Some((ws.clone(), summary.clone())),
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(rows[1].summary.as_ref().unwrap().vcs, Some(summary));

        model.registry_service = Some(service_2);
        let cleared = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(cleared[1].summary.as_ref().unwrap().vcs, None);
    }
}

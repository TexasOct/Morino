//! Sidebar presentation adapter over `octarium_ui_workspace::navigator`.

use std::collections::HashMap;

use octarium_api::{BackendId, ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_i18n::message::MessageId;
use octarium_ui_core::store::ClientStore;
use octarium_ui_kit::style::StatusLight;
use octarium_ui_surface::{
    frame::{WorkspaceStatusRollup, activity::combine_status},
    plugin::WorkspaceVcsSummary,
};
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

fn activity_level(status: StatusLight) -> ActivityLevel {
    match status {
        StatusLight::Error => ActivityLevel::Error,
        StatusLight::Running => ActivityLevel::Running,
        StatusLight::Done => ActivityLevel::Done,
        StatusLight::Normal => ActivityLevel::Normal,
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
    pub(super) workspace_statuses: WorkspaceStatusRollup,
}

#[derive(Default)]
pub(in crate::nsh::sidebar) struct SidebarProjection {
    navigator: WorkspaceNavigator,
    vcs_services: HashMap<BackendId, ServiceId>,
    vcs: HashMap<WorkspaceKey, WorkspaceVcsSummary>,
}

impl SidebarProjection {
    pub(in crate::nsh::sidebar) fn toggle(
        &mut self,
        backend: Option<&BackendId>,
        project: &ProjectId,
    ) {
        self.navigator.toggle(backend, project);
    }

    pub(in crate::nsh::sidebar) fn expand(
        &mut self,
        backend: Option<&BackendId>,
        project: &ProjectId,
    ) {
        self.navigator.expand(backend, project);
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
            workspace_statuses,
        } = facts;
        let mut current_services: HashMap<BackendId, ServiceId> = HashMap::new();
        for daemon in &model.daemons {
            if let Some(service) = &daemon.service {
                current_services.insert(service.backend.clone(), service.clone());
            }
        }
        if let Some(service) = &model.registry_service {
            current_services
                .entry(service.backend.clone())
                .or_insert_with(|| service.clone());
        }
        for (backend, previous) in &self.vcs_services {
            if current_services.get(backend) != Some(previous) {
                self.vcs.retain(|key, _| &key.backend != backend);
            }
        }
        self.vcs_services = current_services;
        if let Some((key, summary)) = vcs_observed {
            self.vcs.insert(key, summary);
        }
        if let Some(summaries) = vcs_summaries {
            for (key, summary) in summaries {
                self.vcs.entry(key).or_insert(summary);
            }
        }
        self.vcs.retain(|key, _| model.has_workspace(key));

        let mut status_overrides: HashMap<WorkspaceKey, ActivityLevel> = HashMap::new();
        let active_override = workspace_statuses.active;
        for (key, bg_status) in workspace_statuses.background {
            if bg_status == StatusLight::Normal {
                continue;
            }
            let merged = if active_override
                .as_ref()
                .is_some_and(|(active_ws, _)| active_ws == &key)
            {
                bg_status
            } else {
                let daemon_status = status_light(ActivityLevel::for_workspace(model, &key));
                combine_status(bg_status, daemon_status)
            };
            status_overrides.insert(key, activity_level(merged));
        }
        if let Some((active_ws, active_status)) = active_override {
            let mut merged = active_status;
            if let Some(&bg_status) = status_overrides.get(&active_ws) {
                merged = combine_status(merged, status_light(bg_status));
            }
            if ActivityLevel::for_workspace(model, &active_ws) == ActivityLevel::Running {
                merged = combine_status(merged, StatusLight::Running);
            }
            status_overrides.insert(active_ws, activity_level(merged));
        }

        self.navigator
            .rows_with_statuses(
                model,
                mode,
                store,
                host_filter,
                (!status_overrides.is_empty()).then_some(&status_overrides),
            )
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
            Target::Project(_) => None,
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

    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_workspace::snapshot::{
        DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState, ProjectRow,
        WorkspaceRow,
    };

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
                workspace_statuses: WorkspaceStatusRollup::default(),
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
                workspace_statuses: WorkspaceStatusRollup::default(),
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(cleared[1].summary.as_ref().unwrap().vcs, None);
    }

    #[test]
    fn sidebar_rolls_up_active_tab_decay_background_done_and_member_activity_fallback() {
        use octarium_api::{
            BackendId,
            observe::summary::{Activity as MemberActivity, WorkspaceActivity},
        };
        use octarium_domain::workspace::WorkspaceId;
        use octarium_ui_workspace::snapshot::{ProjectRow, WorkspaceRow};
        use std::sync::Arc;

        let backend = BackendId::parse("local").unwrap();
        let project = ProjectId::from_persisted_path(std::path::Path::new("/tmp/p")).unwrap();
        let ws_active = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-active").unwrap(),
        };
        let ws_bg_done = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-bg-done").unwrap(),
        };
        let ws_bg_running = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("ws-bg-running").unwrap(),
        };

        let mut member_activity = HashMap::new();
        member_activity.insert(
            ws_active.clone(),
            WorkspaceActivity {
                activity: MemberActivity::Error,
                running: 0,
            },
        );
        member_activity.insert(
            ws_bg_running.clone(),
            WorkspaceActivity {
                activity: MemberActivity::Active,
                running: 1,
            },
        );

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(ServiceId { backend, epoch: 1 });
        model.selected = Some(ws_active.clone());
        model.member_activity = Arc::new(member_activity);
        model.projects = vec![ProjectRow {
            id: project.clone(),
            title: "P".into(),
            archived: false,
            version: None,
        }];
        model.workspaces = vec![
            WorkspaceRow {
                key: ws_active.clone(),
                title: "Active".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_bg_done.clone(),
                title: "BgDone".into(),
                project: "P".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_bg_running.clone(),
                title: "BgRun".into(),
                project: "P".into(),
                project_id: project,
                checkout: None,
                naming: None,
            },
        ];

        let mut projection = SidebarProjection::default();

        // 1. When active rollup is Normal (e.g. tab read), it clears stale daemon Error on active workspace;
        //    background Done merges with daemon Running cleanly and groups in Activity mode.
        let rows = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup {
                    active: Some((ws_active.clone(), StatusLight::Normal)),
                    background: HashMap::from([
                        (ws_bg_done.clone(), StatusLight::Done),
                        (ws_bg_running.clone(), StatusLight::Done),
                    ]),
                },
            },
            Mode::Activity,
            None,
            None,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "BgRun");
        assert_eq!(rows[0].status(), StatusLight::Running);
        assert!(rows[0].section_start);
        assert_eq!(rows[1].title, "BgDone");
        assert_eq!(rows[1].status(), StatusLight::Done);
        assert!(rows[1].section_start);
        assert_eq!(rows[2].title, "Active");
        assert_eq!(rows[2].status(), StatusLight::Normal);
        assert!(rows[2].section_start);

        // 2. When active rollup is None (no status tabs mounted), member_activity fallback applies.
        let fallback_rows = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup::default(),
            },
            Mode::Activity,
            None,
            None,
        );
        assert_eq!(fallback_rows[0].title, "Active");
        assert_eq!(fallback_rows[0].status(), StatusLight::Error);

        // 3. Active tab Normal does not erase background Done or daemon Running on the active workspace.
        let rows_with_active_bg = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup {
                    active: Some((ws_active.clone(), StatusLight::Normal)),
                    background: HashMap::from([(ws_active.clone(), StatusLight::Done)]),
                },
            },
            Mode::Activity,
            None,
            None,
        );
        let active_row = rows_with_active_bg
            .iter()
            .find(|row| row.title == "Active")
            .unwrap();
        assert_eq!(active_row.status(), StatusLight::Done);

        let mut running_model = model;
        running_model.member_activity = Arc::new(HashMap::from([(
            ws_active.clone(),
            WorkspaceActivity {
                activity: MemberActivity::Active,
                running: 1,
            },
        )]));
        let rows_with_active_running = projection.rows(
            &running_model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup {
                    active: Some((ws_active, StatusLight::Normal)),
                    background: HashMap::new(),
                },
            },
            Mode::Activity,
            None,
            None,
        );
        let active_row = rows_with_active_running
            .iter()
            .find(|row| row.title == "Active")
            .unwrap();
        assert_eq!(active_row.status(), StatusLight::Running);
    }

    #[test]
    fn switching_registry_service_between_hosts_preserves_vcs_cache_per_backend() {
        let local_backend = BackendId::parse("local").unwrap();
        let remote_backend = BackendId::parse("fedora").unwrap();
        let local_service = ServiceId {
            backend: local_backend.clone(),
            epoch: 1,
        };
        let remote_service_1 = ServiceId {
            backend: remote_backend.clone(),
            epoch: 1,
        };
        let remote_service_2 = ServiceId {
            backend: remote_backend.clone(),
            epoch: 2,
        };
        let p_local = ProjectId::from_persisted_path(std::path::Path::new("/tmp/local")).unwrap();
        let p_remote = ProjectId::from_persisted_path(std::path::Path::new("/tmp/remote")).unwrap();
        let ws_local = WorkspaceKey {
            backend: local_backend.clone(),
            workspace: WorkspaceId::parse("ws-local").unwrap(),
        };
        let ws_remote = WorkspaceKey {
            backend: remote_backend.clone(),
            workspace: WorkspaceId::parse("ws-remote").unwrap(),
        };
        let local_proj = ProjectRow {
            id: p_local.clone(),
            title: "Local".into(),
            archived: false,
            version: None,
        };
        let remote_proj = ProjectRow {
            id: p_remote.clone(),
            title: "Remote".into(),
            archived: false,
            version: None,
        };
        let local_ws = WorkspaceRow {
            key: ws_local.clone(),
            title: "LocalWs".into(),
            project: "Local".into(),
            project_id: p_local,
            checkout: None,
            naming: None,
        };
        let remote_ws = WorkspaceRow {
            key: ws_remote.clone(),
            title: "RemoteWs".into(),
            project: "Remote".into(),
            project_id: p_remote,
            checkout: None,
            naming: None,
        };

        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.registry_service = Some(local_service.clone());
        model.projects = vec![local_proj.clone()];
        model.workspaces = vec![local_ws.clone()];
        model.daemons = vec![
            DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: PathBuf::from("/tmp/local.sock"),
                },
                service: Some(local_service),
                hostname: None,
                verified_backend: Some(local_backend),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: vec![local_proj],
                workspaces: vec![local_ws],
            },
            DaemonRow {
                id: None,
                key: "fedora".into(),
                label: "fedora".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::Remote {
                    host: "192.168.31.160".into(),
                    port: 47879,
                },
                service: Some(remote_service_1),
                hostname: Some("fedora".into()),
                verified_backend: Some(remote_backend),
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: false,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: None,
                projects: vec![remote_proj.clone()],
                workspaces: vec![remote_ws.clone()],
            },
        ];

        let local_vcs = WorkspaceVcsSummary {
            branch: Some("main".into()),
            worktree: PathBuf::from("/tmp/local"),
            linked_worktree: false,
        };
        let remote_vcs = WorkspaceVcsSummary {
            branch: Some("feat".into()),
            worktree: PathBuf::from("/tmp/remote"),
            linked_worktree: false,
        };

        let mut projection = SidebarProjection::default();
        let rows = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: Some(HashMap::from([
                    (ws_local.clone(), local_vcs.clone()),
                    (ws_remote.clone(), remote_vcs.clone()),
                ])),
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup::default(),
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(
            rows[1].summary.as_ref().unwrap().vcs,
            Some(local_vcs.clone())
        );
        assert_eq!(rows[3].summary.as_ref().unwrap().vcs, Some(remote_vcs));

        // Promote remote to top-level without changing either backend's epoch.
        model.registry_service = model.daemons[1].service.clone();
        model.projects = vec![remote_proj];
        model.workspaces = vec![remote_ws];
        let switched = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup::default(),
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(
            switched[1].summary.as_ref().unwrap().vcs,
            Some(local_vcs.clone())
        );
        assert_eq!(
            switched[3]
                .summary
                .as_ref()
                .unwrap()
                .vcs
                .as_ref()
                .and_then(|v| v.branch.as_deref()),
            Some("feat")
        );

        // Bump remote's epoch: only remote's VCS cache clears.
        model.daemons[1].service = Some(remote_service_2.clone());
        model.registry_service = Some(remote_service_2);
        let bumped = projection.rows(
            &model,
            RowFacts {
                vcs_summaries: None,
                vcs_observed: None,
                workspace_statuses: WorkspaceStatusRollup::default(),
            },
            Mode::Projects,
            None,
            None,
        );
        assert_eq!(bumped[1].summary.as_ref().unwrap().vcs, Some(local_vcs));
        assert_eq!(bumped[3].summary.as_ref().unwrap().vcs, None);
    }
}

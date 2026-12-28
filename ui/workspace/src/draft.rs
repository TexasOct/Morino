//! Pure workspace draft origin projections and async settings receipt helpers.

use std::{path::Path, sync::mpsc::TryRecvError};

use morino_api::{ServiceId, snapshots::ProjectAgentSettings};
use morino_ui_core::runtime::draft::{DraftBranch, DraftOrigin};

use crate::{
    runtime::{DraftSettingsResult, DraftWorktreeReceipt},
    snapshot::Snapshot,
};

pub fn draft_origin(model: &Snapshot) -> Option<DraftOrigin> {
    let key = model.selected.as_ref()?;
    let (registry, workspace) = if model.daemons.is_empty() {
        let registry = model.registry_service.as_ref()?;
        if !model.matches_registry(model.request, registry) || key.backend != registry.backend {
            return None;
        }
        let workspace = model.workspaces.iter().find(|row| row.key == *key)?;
        (registry, workspace)
    } else {
        let daemon = model.daemon_for_backend(&key.backend)?;
        if !daemon.connected {
            return None;
        }
        let registry = daemon.service.as_ref()?;
        let workspace = daemon.workspaces.iter().find(|row| row.key == *key)?;
        (registry, workspace)
    };
    let project = &workspace.project_id;
    if !model
        .projects_for_backend(&key.backend)
        .iter()
        .any(|row| row.id == *project && !row.archived)
    {
        return None;
    }
    Some(DraftOrigin {
        workspace: Some(key.clone()),
        request: model.request,
        registry: registry.clone(),
        project: project.clone(),
        isolated: workspace.checkout.is_some(),
    })
}

pub fn poll_branch_receipt(
    receipt: &DraftWorktreeReceipt,
) -> Option<Result<Vec<DraftBranch>, String>> {
    match receipt.try_recv() {
        Ok(result) => Some(result.map(|rows| {
            rows.into_iter()
                .map(|row| DraftBranch {
                    name: row.name,
                    oid: row.oid,
                    current: row.current,
                })
                .collect()
        })),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("Branch lookup stopped".into())),
    }
}

pub fn poll_settings_receipt(
    receipt: &DraftSettingsResult,
    request: u64,
    service: &ServiceId,
    project: &Path,
    agent: &Option<String>,
) -> Option<Result<ProjectAgentSettings, String>> {
    let reply = receipt.try_lock().ok()?.take()?;
    Some(
        if &reply.service == service
            && reply.backend == service.backend
            && reply.project == project
            && reply.request == request
            && &reply.agent == agent
        {
            reply.result
        } else {
            Err("Project settings changed during discovery".into())
        },
    )
}

#[cfg(test)]
mod tests {
    use morino_api::{BackendId, ServiceId, WorkspaceKey};
    use morino_domain::workspace::{ProjectId, WorkspaceId};

    use super::*;
    use crate::snapshot::{ProjectRow, WorkspaceRow};

    #[test]
    fn draft_settings_use_the_registry_epoch_and_require_a_live_project() {
        let backend = BackendId::parse("local").unwrap();
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("test").unwrap(),
        };
        let project = ProjectId::from_persisted_path(Path::new("/project")).unwrap();
        let mut model = Snapshot::connecting(1);
        model.connected = true;
        model.service = Some(ServiceId {
            backend: backend.clone(),
            epoch: 7,
        });
        model.registry_service = Some(ServiceId { backend, epoch: 42 });
        model.registry_request = Some(1);
        model.selected = Some(key.clone());
        model.projects.push(ProjectRow {
            id: project.clone(),
            title: "Project".into(),
            archived: false,
            version: None,
        });
        model.workspaces.push(WorkspaceRow {
            key,
            title: "Workspace".into(),
            project: "Project".into(),
            project_id: project,
            checkout: None,
            naming: None,
        });
        assert_eq!(draft_origin(&model).unwrap().registry.epoch, 42);
        assert!(!draft_origin(&model).unwrap().isolated);
        model.workspaces[0].checkout = Some(Path::new("/worktrees/ws-1").to_path_buf());
        assert!(draft_origin(&model).unwrap().isolated);
        model.workspaces[0].checkout = None;
        model.registry_request = Some(2);
        assert!(draft_origin(&model).is_none());
        model.registry_request = Some(1);
        model.projects[0].archived = true;
        assert!(draft_origin(&model).is_none());
    }

    #[test]
    fn poll_branch_receipt_maps_worktree_branches_and_handles_disconnect() {
        use crate::registry::WorktreeBranch;
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(poll_branch_receipt(&rx).is_none());
        tx.send(Ok(vec![WorktreeBranch {
            name: "main".into(),
            oid: "0123456789abcdef".into(),
            current: true,
        }]))
        .unwrap();
        let branches = poll_branch_receipt(&rx).unwrap().unwrap();
        assert_eq!(
            branches,
            vec![DraftBranch {
                name: "main".into(),
                oid: "0123456789abcdef".into(),
                current: true,
            }]
        );
        drop(tx);
        assert!(poll_branch_receipt(&rx).unwrap().is_err());
    }

    #[test]
    fn draft_origin_resolves_selected_secondary_daemon_workspace() {
        let primary = BackendId::parse("primary").unwrap();
        let secondary = BackendId::parse("secondary").unwrap();
        let sec_service = ServiceId {
            backend: secondary.clone(),
            epoch: 9,
        };
        let key = WorkspaceKey {
            backend: secondary.clone(),
            workspace: WorkspaceId::parse("ws-sec").unwrap(),
        };
        let project = ProjectId::from_persisted_path(Path::new("/remote/proj")).unwrap();
        let mut model = Snapshot::connecting(2);
        model.connected = true;
        model.registry_service = Some(ServiceId {
            backend: primary.clone(),
            epoch: 1,
        });
        model.registry_request = Some(2);
        model.selected = Some(key.clone());
        model.daemons = vec![crate::snapshot::DaemonRow {
            id: None,
            key: "sec".into(),
            label: "Secondary".into(),
            primary: false,
            endpoint: crate::snapshot::DaemonEndpointSummary::Remote {
                host: "127.0.0.1".into(),
                port: 9000,
            },
            service: Some(sec_service.clone()),
            hostname: None,
            verified_backend: Some(secondary),
            connecting: false,
            connected: true,
            connect_supported: false,
            can_manage_host: false,
            can_manage_pairing: false,
            member_feed: crate::snapshot::MemberFeedState::Live,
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
            projects: vec![ProjectRow {
                id: project.clone(),
                title: "Remote".into(),
                archived: false,
                version: None,
            }],
            workspaces: vec![WorkspaceRow {
                key: key.clone(),
                title: "WS".into(),
                project: "Remote".into(),
                project_id: project.clone(),
                checkout: None,
                naming: None,
            }],
        }];
        let origin = draft_origin(&model).expect("secondary draft origin");
        assert_eq!(origin.registry, sec_service);
        assert_eq!(origin.workspace, Some(key));
        assert_eq!(origin.project, project);
    }
}

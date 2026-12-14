//! Pure pre-workspace draft host/origin projections and async receipt helpers.

use std::{
    path::Path,
    sync::mpsc::{Receiver, TryRecvError},
};

use octarium_api::{ServiceId, WorkspaceKey, snapshots::ProjectAgentSettings};
use octarium_domain::workspace::ProjectId;
use octarium_ui_core::runtime::draft::{DraftBranch, DraftHost, DraftOrigin, RegistrationHost};

use crate::{
    registry::WorktreeBranch,
    runtime::DraftSettingsResult,
    snapshot::{DaemonEndpointSummary, Snapshot},
};

pub fn draft_origin(model: &Snapshot) -> Option<DraftOrigin> {
    let registry = model.registry_service.as_ref()?;
    let key = model.selected.as_ref()?;
    if !model.matches_registry(model.request, registry) || key.backend != registry.backend {
        return None;
    }
    let project = &model
        .workspaces
        .iter()
        .find(|row| row.key == *key)?
        .project_id;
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
    })
}

pub fn draft_hosts(model: &Snapshot) -> Vec<DraftHost> {
    let mut hosts: Vec<DraftHost> = Vec::new();
    if !model.connected {
        return hosts;
    }
    let primary = model
        .registry_service
        .as_ref()
        .filter(|service| model.matches_registry(model.request, service));
    let connected = model.daemons.iter().filter(|host| host.connected);
    for registry in primary
        .into_iter()
        .chain(connected.clone().filter_map(|host| host.service.as_ref()))
    {
        if hosts
            .iter()
            .any(|host| host.registry.backend == registry.backend)
        {
            continue;
        }
        let daemon = connected
            .clone()
            .find(|host| host.service.as_ref() == Some(registry));
        let rows = if Some(registry) == primary {
            &model.projects
        } else if let Some(host) = daemon {
            &host.projects
        } else {
            continue;
        };
        let label = daemon
            .map(|host| host.hostname.clone().unwrap_or_else(|| host.label.clone()))
            .or_else(|| model.server_hostname.clone())
            .unwrap_or_else(|| registry.backend.as_str().to_owned());
        hosts.push(DraftHost {
            registration: daemon.map(|row| RegistrationHost {
                request: model.request,
                registry: registry.clone(),
                local: matches!(row.endpoint, DaemonEndpointSummary::Unix { .. }),
            }),
            label,
            registry: registry.clone(),
            projects: rows
                .iter()
                .filter(|row| !row.archived)
                .map(|row| {
                    (
                        row.title.clone(),
                        DraftOrigin {
                            workspace: None,
                            request: model.request,
                            registry: registry.clone(),
                            project: row.id.clone(),
                        },
                    )
                })
                .collect(),
        });
    }
    hosts
}

pub fn poll_branch_receipt(
    receipt: &Receiver<Result<Vec<WorktreeBranch>, String>>,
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
        Err(TryRecvError::Disconnected) => Some(Err("Branch discovery stopped".into())),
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

pub fn validate_created_workspace(
    origin: &DraftOrigin,
    key: &WorkspaceKey,
    parent: &ProjectId,
) -> Result<(), String> {
    if parent != &origin.project || key.backend != origin.registry.backend {
        return Err("Workspace creation returned another project".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{ProjectId, WorkspaceId};

    use super::*;
    use crate::snapshot::{DaemonEndpointSummary, DaemonRow, ProjectRow, WorkspaceRow};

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
        assert_eq!(draft_hosts(&model)[0].projects[0].1.registry.epoch, 42);
        model.registry_request = Some(2);
        assert!(draft_hosts(&model).is_empty());
        assert!(draft_origin(&model).is_none());
        model.registry_request = Some(1);
        model.projects[0].archived = true;
        assert!(draft_origin(&model).is_none());
    }

    #[test]
    fn local_draft_separates_identical_project_paths_by_live_host() {
        let mut model = Snapshot::connecting(15);
        model.connected = true;
        model.registry_request = Some(15);
        model.registry_service = Some(ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 12,
        });
        model.projects.push(ProjectRow {
            id: ProjectId::from_persisted_path(Path::new("/same")).unwrap(),
            title: "Same".into(),
            archived: false,
            version: None,
        });
        let remote = ServiceId {
            backend: BackendId::parse("remote").unwrap(),
            epoch: 55,
        };
        model.daemons.push(DaemonRow {
            id: None,
            key: "remote".into(),
            label: "Remote".into(),
            primary: false,
            endpoint: DaemonEndpointSummary::Remote {
                host: "remote".into(),
                port: 443,
            },
            service: Some(remote.clone()),
            hostname: None,
            verified_backend: None,
            connecting: false,
            connected: true,
            connect_supported: true,
            member_feed: Default::default(),
            link_health: None,
            reconnect: Default::default(),
            error: None,
            registry_version: None,
            projects: model.projects.clone(),
            workspaces: Vec::new(),
        });
        let hosts = draft_hosts(&model);
        assert_eq!(hosts.len(), 2);
        assert!(hosts[0].registration.is_none());
        let registration = hosts[1].registration.as_ref().unwrap();
        assert!(!registration.local);
        assert_eq!(registration.request, 15);
        assert_eq!(registration.registry, remote);
        let origin = &hosts[1].projects[0].1;
        assert_eq!(origin.registry, remote);
        assert_eq!(origin.request, 15);
        assert_eq!(origin.project, hosts[0].projects[0].1.project);
        model.daemons[0].projects[0].archived = true;
        assert!(draft_hosts(&model)[1].projects.is_empty());
        model.daemons[0].connected = false;
        assert_eq!(draft_hosts(&model).len(), 1);
        model.connected = false;
        assert!(draft_hosts(&model).is_empty());
    }
}

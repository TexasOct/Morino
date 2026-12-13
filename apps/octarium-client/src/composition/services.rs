//! Connection-scoped draft adapters and pure snapshot projections.

use std::rc::Rc;

use nsh_core::prelude::{Signal, computed};
use octarium_ui_surface::frame::FrameServices;

use crate::runtime::{Connection, Snapshot};

pub(crate) fn draft_origin(model: &Snapshot) -> Option<octarium_ui_sessions::surface::DraftOrigin> {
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
    Some(octarium_ui_sessions::surface::DraftOrigin {
        workspace: Some(key.clone()),
        request: model.request,
        registry: registry.clone(),
        project: project.clone(),
    })
}

pub(crate) fn draft_hosts(m: &Snapshot) -> Vec<octarium_ui_sessions::surface::DraftHost> {
    use octarium_ui_sessions::surface::{DraftHost, DraftOrigin};
    let mut hosts = Vec::new();
    if !m.connected {
        return hosts;
    }
    let primary = m
        .registry_service
        .as_ref()
        .filter(|s| m.matches_registry(m.request, s));
    let connected = m.daemons.iter().filter(|h| h.connected);
    for registry in primary
        .into_iter()
        .chain(connected.clone().filter_map(|h| h.service.as_ref()))
    {
        if hosts
            .iter()
            .any(|h: &DraftHost| h.registry.backend == registry.backend)
        {
            continue;
        }
        let daemon = connected
            .clone()
            .find(|h| h.service.as_ref() == Some(registry));
        let rows = if Some(registry) == primary {
            &m.projects
        } else if let Some(host) = daemon {
            &host.projects
        } else {
            continue;
        };
        let label = daemon
            .map(|h| h.hostname.clone().unwrap_or_else(|| h.label.clone()))
            .or_else(|| m.server_hostname.clone())
            .unwrap_or_else(|| registry.backend.as_str().to_owned());
        hosts.push(DraftHost {
            registration: daemon.map(|row| octarium_ui_sessions::surface::RegistrationHost {
                request: m.request,
                registry: registry.clone(),
                local: matches!(
                    row.endpoint,
                    octarium_ui_workspace::snapshot::DaemonEndpointSummary::Unix { .. }
                ),
            }),
            label,
            registry: registry.clone(),
            projects: rows
                .iter()
                .filter(|r| !r.archived)
                .map(|r| {
                    (
                        r.title.clone(),
                        DraftOrigin {
                            workspace: None,
                            request: m.request,
                            registry: registry.clone(),
                            project: r.id.clone(),
                        },
                    )
                })
                .collect(),
        });
    }
    hosts
}

/// Register request adapters after the connection owns the workspace worker.
pub(crate) fn install_connection_services(
    services: &FrameServices,
    connection: &Rc<Connection>,
    model: Signal<Snapshot>,
) {
    if let Some(workspace) = connection
        .feature::<crate::runtime::WorkspaceHandle>()
        .cloned()
    {
        use octarium_ui_sessions::surface::{DraftCatalog, DraftOrigin, SettingsQuery};
        // Registry commands use the control connection's epoch. Workspace
        // observation has its own epoch, even on the same daemon.
        let hosts = computed(move || model.with(draft_hosts));
        let local = octarium_ui_sessions::surface::LocalDraft::open(
            crate::persistence::preferences::client_directory(),
            hosts,
        );
        let link = Rc::downgrade(connection);
        local.install_delivery(move |submission| {
            let link = link.upgrade();
            Box::pin(async move {
                link.ok_or("Workspace connection stopped")?
                    .deliver_draft(submission)
                    .await
            })
        });
        services.services.register(local);
        let registration_link = Rc::downgrade(connection);
        services
            .services
            .register(Rc::new(octarium_ui_sessions::surface::DraftRegistration(
                Rc::new(move |host, path| {
                    if !hosts.with_untracked(|rows| {
                        rows.iter().any(|h| h.registration.as_ref() == Some(&host))
                    }) {
                        return Err("Project registry changed".into());
                    }
                    let receipt = registration_link
                        .upgrade()
                        .ok_or("Workspace connection stopped")?
                        .add_project(path, host.request, host.registry.clone())?;
                    let mut registration =
                        octarium_ui_workspace::registry::ProjectRegistration::new(receipt);
                    Ok(Box::new(move || {
                        hosts.with_untracked(|rows| {
                            let row = rows
                                .iter()
                                .find(|h| h.registration.as_ref() == Some(&host))
                                .ok_or("Project registry changed")?;
                            registration
                                .poll(|id| row.projects.iter().any(|(_, p)| &p.project == id))
                        })
                    }))
                }),
            )));
        let origin = computed(move || model.with(draft_origin));
        let branch_worker = workspace.clone();
        let branches = Rc::new(move |source: DraftOrigin| {
            use octarium_ui_sessions::surface::{BranchQuery, DraftBranch};
            use octarium_ui_workspace::registry::WorktreeSource;
            let receipt = branch_worker.draft_worktree(WorktreeSource {
                request: source.request,
                service: source.registry,
                project: source.project,
            })?;
            Ok(BranchQuery {
                poll: Box::new(move || match receipt.try_recv() {
                    Ok(result) => Some(result.map(|rows| {
                        rows.into_iter()
                            .map(|r| DraftBranch {
                                name: r.name,
                                oid: r.oid,
                                current: r.current,
                            })
                            .collect()
                    })),
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        Some(Err("Branch discovery stopped".into()))
                    }
                }),
            })
        });
        let discover = Rc::new(move |source: DraftOrigin, agent: Option<String>| {
            let service = source.registry;
            let path = source.project.as_path().to_path_buf();
            let receipt = workspace.discover_draft_settings(
                service.backend.clone(),
                service.clone(),
                source.request,
                path.clone(),
                agent.clone(),
            )?;
            Ok(SettingsQuery {
                poll: Box::new(move || {
                    let reply = receipt.try_lock().ok()?.take()?;
                    Some(
                        if reply.service == service
                            && reply.backend == service.backend
                            && reply.project == path
                            && reply.request == source.request
                            && reply.agent == agent
                        {
                            reply.result
                        } else {
                            Err("Project settings changed during discovery".into())
                        },
                    )
                }),
            })
        });
        services.services.register(Rc::new(DraftCatalog {
            origin,
            discover,
            branches,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{ProjectId, WorkspaceId};
    use octarium_ui_workspace::snapshot::{ProjectRow, WorkspaceRow};

    #[test]
    fn draft_settings_use_the_registry_epoch_and_require_a_live_project() {
        let backend = BackendId::parse("local").unwrap();
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("test").unwrap(),
        };
        let project = ProjectId::from_persisted_path(std::path::Path::new("/project")).unwrap();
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
        use octarium_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow};
        let mut m = Snapshot::connecting(15);
        m.connected = true;
        m.registry_request = Some(15);
        m.registry_service = Some(ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 12,
        });
        m.projects.push(ProjectRow {
            id: ProjectId::from_persisted_path(std::path::Path::new("/same")).unwrap(),
            title: "Same".into(),
            archived: false,
            version: None,
        });
        let remote = ServiceId {
            backend: BackendId::parse("remote").unwrap(),
            epoch: 55,
        };
        m.daemons.push(DaemonRow {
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
            projects: m.projects.clone(),
            workspaces: vec![],
        });
        let hosts = draft_hosts(&m);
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
        m.daemons[0].projects[0].archived = true;
        assert!(draft_hosts(&m)[1].projects.is_empty());
        m.daemons[0].connected = false;
        assert_eq!(draft_hosts(&m).len(), 1);
        m.connected = false;
        assert!(draft_hosts(&m).is_empty());
    }
}

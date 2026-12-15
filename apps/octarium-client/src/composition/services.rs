//! Connection-scoped draft adapters wired from `octarium_ui_workspace::draft`.

use std::rc::Rc;

use nsh_core::prelude::{Signal, computed};
use octarium_ui_surface::frame::FrameServices;
use octarium_ui_workspace::draft::{
    draft_hosts, draft_origin, poll_branch_receipt, poll_settings_receipt,
    validate_created_workspace,
};
use octarium_ui_workspace::snapshot::Snapshot;

use crate::runtime::Connection;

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
        let creator_workspace = workspace.clone();
        let creator_link = Rc::downgrade(connection);
        services.services.register(Rc::new(
            octarium_ui_sessions::surface::DraftWorkspaceCreator(Rc::new(move |creation| {
                let worker = creator_workspace.clone();
                let link = creator_link.clone();
                Box::pin(async move {
                    let origin = creation.origin;
                    let receipt = worker.create_workspace(
                        origin.request,
                        origin.registry.clone(),
                        origin.project.clone(),
                        creation.title,
                        creation.worktree_base,
                    )?;
                    let (key, parent) = loop {
                        let Some(connection) = link.upgrade() else {
                            return Err("Workspace connection stopped".into());
                        };
                        let resolved = match receipt.try_lock() {
                            Ok(mut slot) => slot.take(),
                            Err(std::sync::TryLockError::WouldBlock) => None,
                            Err(_) => return Err("Workspace creation stopped".into()),
                        };
                        if let Some(result) = resolved {
                            drop(connection);
                            break result?;
                        }
                        nsh_core::element::timer(std::time::Duration::from_millis(20)).await;
                    };
                    validate_created_workspace(&origin, &key, &parent)?;
                    let connection = link.upgrade().ok_or("Workspace connection stopped")?;
                    let select_request = connection.select_provisioned(
                        key.clone(),
                        origin.request,
                        origin.registry,
                        parent,
                    )?;
                    Ok((key, select_request))
                })
            })),
        ));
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
            use octarium_ui_sessions::surface::BranchQuery;
            use octarium_ui_workspace::registry::WorktreeSource;
            let receipt = branch_worker.draft_worktree(WorktreeSource {
                request: source.request,
                service: source.registry,
                project: source.project,
            })?;
            Ok(BranchQuery {
                poll: Box::new(move || poll_branch_receipt(&receipt)),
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
                    poll_settings_receipt(&receipt, source.request, &service, &path, &agent)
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

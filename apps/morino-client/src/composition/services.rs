//! Connection-scoped draft adapters wired from `morino_ui_workspace::draft`.

use std::{rc::Rc, sync::TryLockError, time::Duration};

use morino_ui_surface::frame::FrameServices;
use morino_ui_workspace::{
    draft::{draft_origin, poll_branch_receipt, poll_settings_receipt},
    registry::WorktreeSource,
    snapshot::Snapshot,
};
use nsh_core::prelude::{Signal, computed};

use crate::runtime::{Connection, WorkspaceHandle};

/// Register request adapters after the connection owns the workspace worker.
pub(crate) fn install_connection_services(
    services: &FrameServices,
    connection: &Rc<Connection>,
    model: Signal<Snapshot>,
) {
    if let Some(workspace) = connection.feature::<WorkspaceHandle>().cloned() {
        use morino_ui_sessions::surface::{
            BranchQuery, DraftCatalog, DraftOrigin, DraftWorktreeProvisioner, DraftWorktreeRequest,
            SettingsQuery,
        };
        // Registry commands use the control connection's epoch. Workspace
        // observation has its own epoch, even on the same daemon.
        let origin = computed(move || model.with(draft_origin));
        let branch_worker = workspace.clone();
        let branches = Rc::new(move |source: DraftOrigin| {
            let receipt = branch_worker.draft_worktree(WorktreeSource {
                request: source.request,
                service: source.registry,
                project: source.project,
            })?;
            Ok(BranchQuery {
                poll: Box::new(move || poll_branch_receipt(&receipt)),
            })
        });
        let discover_worker = workspace.clone();
        let discover = Rc::new(move |source: DraftOrigin, agent: Option<String>| {
            let service = source.registry;
            let path = source.project.as_path().to_path_buf();
            let receipt = discover_worker.discover_draft_settings(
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

        let creator_link = Rc::downgrade(connection);
        services
            .services
            .register(Rc::new(DraftWorktreeProvisioner(Rc::new(
                move |req: DraftWorktreeRequest| {
                    let worker = workspace.clone();
                    let link = creator_link.clone();
                    Box::pin(async move {
                        let origin = req.origin;
                        let receipt = worker.create_workspace_with_naming(
                            origin.request,
                            origin.registry.clone(),
                            origin.project.clone(),
                            req.title,
                            Some(req.worktree_base),
                            true,
                        )?;
                        if let Some(connection) = link.upgrade() {
                            connection.wake_worker();
                        }
                        let resolved = nsh_core::element::blocking(move || {
                            let deadline = std::time::Instant::now() + Duration::from_secs(15);
                            loop {
                                match receipt.try_lock() {
                                    Ok(mut slot) => {
                                        if let Some(result) = slot.take() {
                                            return Some(result);
                                        }
                                    }
                                    Err(TryLockError::WouldBlock) => {}
                                    Err(_) => return None,
                                }
                                if std::time::Instant::now() >= deadline {
                                    return None;
                                }
                                std::thread::sleep(Duration::from_millis(25));
                            }
                        })
                        .await
                        .ok()
                        .flatten();
                        let (key, parent) = resolved.ok_or_else(|| {
                            "Workspace creation timed out or stopped".to_owned()
                        })??;
                        if parent != origin.project || key.backend != origin.registry.backend {
                            return Err(
                                "Created workspace did not match the selected project".into()
                            );
                        }
                        let connection = link
                            .upgrade()
                            .ok_or_else(|| "Workspace connection stopped".to_owned())?;
                        let select_request = connection.select_provisioned(
                            key.clone(),
                            origin.request,
                            origin.registry,
                            parent,
                        )?;
                        connection.wake_worker();
                        Ok((key, select_request))
                    })
                },
            ))));
    }
}

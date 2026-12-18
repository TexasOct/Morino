//! Connection-scoped draft adapters wired from `octarium_ui_workspace::draft`.

use std::rc::Rc;

use nsh_core::prelude::{Signal, computed};
use octarium_ui_surface::frame::FrameServices;
use octarium_ui_workspace::draft::{draft_origin, poll_settings_receipt};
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
        let origin = computed(move || model.with(draft_origin));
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
        services
            .services
            .register(Rc::new(DraftCatalog { origin, discover }));
    }
}

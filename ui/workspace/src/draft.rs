//! Pure workspace draft origin projections and async settings receipt helpers.

use std::path::Path;

use octarium_api::{ServiceId, snapshots::ProjectAgentSettings};
use octarium_ui_core::runtime::draft::DraftOrigin;

use crate::{runtime::DraftSettingsResult, snapshot::Snapshot};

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
    use octarium_api::{BackendId, ServiceId, WorkspaceKey};
    use octarium_domain::workspace::{ProjectId, WorkspaceId};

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
        model.registry_request = Some(2);
        assert!(draft_origin(&model).is_none());
        model.registry_request = Some(1);
        model.projects[0].archived = true;
        assert!(draft_origin(&model).is_none());
    }
}

use std::{cell::RefCell, path::Path};

use super::*;

struct RecordingTransport {
    registered: RefCell<Vec<WorkspaceDefinition>>,
}

impl RegistryTransport for RecordingTransport {
    fn snapshot(&self, _service: &ServiceId) -> Result<RegistrySnapshot, String> {
        Err("unexpected snapshot".into())
    }
    fn validate_project(
        &self,
        _service: &ServiceId,
        _root: &Path,
    ) -> Result<ProjectMetadata, String> {
        Err("unexpected validate_project".into())
    }
    fn register_project(
        &self,
        _service: &ServiceId,
        _root: &Path,
        _metadata: ProjectMetadata,
    ) -> Result<ProjectMetadata, String> {
        Err("unexpected register_project".into())
    }
    fn register_workspace(
        &self,
        service: &ServiceId,
        definition: &WorkspaceDefinition,
        _worktree_base: Option<String>,
    ) -> Result<WorkspaceKey, String> {
        self.registered.borrow_mut().push(definition.clone());
        Ok(WorkspaceKey {
            backend: service.backend.clone(),
            workspace: definition.id.clone(),
        })
    }
    fn draft_settings(
        &self,
        _service: &ServiceId,
        _project: &Path,
        _agent: Option<String>,
    ) -> Result<ProjectAgentSettings, String> {
        Err("unexpected draft_settings".into())
    }
    fn project_branches(
        &self,
        _service: &ServiceId,
        _project: &ProjectId,
    ) -> Result<Vec<GitBranch>, String> {
        Err("unexpected project_branches".into())
    }
}

#[test]
fn draft_creation_keeps_default_title_and_assigns_unique_ids() {
    let service = ServiceId {
        backend: BackendId::parse("local").unwrap(),
        epoch: 1,
    };
    let project = ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap();
    let transport = RecordingTransport {
        registered: RefCell::new(Vec::new()),
    };

    let (first_key, _) = DraftCreation {
        service: &service,
        project: project.clone(),
        title: "New workspace",
        worktree_base: None,
    }
    .execute(
        true,
        [(&project, false)],
        [(&project, "New workspace")],
        |_| Ok(&transport),
    )
    .unwrap();

    let (second_key, _) = DraftCreation {
        service: &service,
        project: project.clone(),
        title: "New workspace",
        worktree_base: None,
    }
    .execute(
        true,
        [(&project, false)],
        [(&project, "New workspace"), (&project, "New workspace")],
        |_| Ok(&transport),
    )
    .unwrap();

    assert_ne!(first_key, second_key);
    let registered = transport.registered.borrow();
    assert_eq!(registered.len(), 2);
    assert_eq!(registered[0].name, "New workspace");
    assert_eq!(registered[1].name, "New workspace");
    assert_ne!(registered[0].id, registered[1].id);
}

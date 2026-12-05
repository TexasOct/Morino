use octarium_domain::workspace::{ProjectMetadata, WorkspaceDefinition, WorkspaceId};

use super::*;

fn project(path: &str, title: &str) -> ProjectMetadata {
    ProjectMetadata {
        id: ProjectId::from_persisted_path(std::path::Path::new(path)).unwrap(),
        display_name: title.into(),
        description: None,
    }
}

fn workspace(id: &str, project: &ProjectMetadata) -> WorkspaceDefinition {
    WorkspaceDefinition {
        id: WorkspaceId::parse(id).unwrap(),
        project_id: project.id.clone(),
        checkout: None,
        name: id.into(),
        session_ids: Vec::new(),
    }
}

fn registry(
    projects: Vec<ProjectMetadata>,
    workspaces: Vec<WorkspaceDefinition>,
) -> RegistrySnapshot {
    RegistrySnapshot {
        version: None,
        archived_projects: Default::default(),
        host_name: None,
        workspace_naming: workspaces
            .iter()
            .map(|row| {
                (
                    row.id.clone(),
                    octarium_domain::workspace::WorkspaceNaming::user(),
                )
            })
            .collect(),
        projects,
        workspaces,
    }
}

#[test]
fn registry_preserves_project_identity_order_empty_groups_and_exact_workspace_keys() {
    let first = project("/tmp/nav-first", "Same label");
    let second = project("/tmp/nav-second", "Same label");
    let empty = project("/tmp/nav-empty", "Empty");
    let registry = registry(
        vec![second.clone(), empty.clone(), first.clone()],
        vec![
            workspace("first-b", &first),
            workspace("second-a", &second),
            workspace("first-a", &first),
        ],
    );
    let backend = BackendId::parse("navigation-test").unwrap();
    let (projects, workspaces) = project_registry_rows(&backend, &registry);
    assert!(
        projects
            .iter()
            .map(|row| &row.id)
            .eq([&second.id, &empty.id, &first.id,])
    );
    assert_eq!(projects[0].title, projects[2].title);
    for (row, original) in workspaces.iter().zip(&registry.workspaces) {
        assert_eq!(row.project_id, original.project_id);
        assert_eq!(row.key.backend, backend);
        assert_eq!(row.key.workspace, original.id);
        assert_eq!(row.title, original.name);
        assert_eq!(row.project, "Same label");
    }
}

#[test]
fn registry_keeps_unlisted_parents_after_registered_projects_in_first_occurrence_order() {
    let registered = project("/tmp/nav-registered", "Registered");
    let unlisted_b = project("/tmp/nav-unlisted-b", "Ignored metadata");
    let unlisted_a = project("/tmp/nav-unlisted-a", "Ignored metadata");
    let (projects, workspaces) = project_registry_rows(
        &BackendId::parse("navigation-test").unwrap(),
        &registry(
            vec![registered.clone()],
            vec![
                workspace("b-1", &unlisted_b),
                workspace("a-1", &unlisted_a),
                workspace("b-2", &unlisted_b),
            ],
        ),
    );
    assert!(projects.iter().map(|row| &row.id).eq([
        &registered.id,
        &unlisted_b.id,
        &unlisted_a.id,
    ]));
    assert_eq!(projects[1].title, "/tmp/nav-unlisted-b");
    assert_eq!(workspaces[0].project, "/tmp/nav-unlisted-b");
    assert_eq!(projects.len(), 3);
}

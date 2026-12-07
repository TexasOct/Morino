//! Registry rows projected for the consuming client.
use octarium_api::{BackendId, WorkspaceKey, snapshots::RegistrySnapshot};
use octarium_domain::workspace::ProjectId;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub key: WorkspaceKey,
    pub title: String,
    pub project: String,
    pub project_id: ProjectId,
    pub checkout: Option<std::path::PathBuf>,
    pub naming: Option<octarium_domain::workspace::WorkspaceNaming>,
}

impl WorkspaceRow {
    pub fn root(&self) -> &std::path::Path {
        self.checkout
            .as_deref()
            .unwrap_or_else(|| self.project_id.as_path())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub id: ProjectId,
    pub title: String,
    pub archived: bool,
    pub version: Option<octarium_api::snapshots::RegistryVersion>,
}
pub fn project_registry_rows(
    backend: &BackendId,
    registry: &RegistrySnapshot,
) -> (Vec<ProjectRow>, Vec<WorkspaceRow>) {
    let mut projects: Vec<ProjectRow> = registry
        .projects
        .iter()
        .map(|project| ProjectRow {
            id: project.id.clone(),
            title: project.display_name.clone(),
            archived: registry.archived_projects.contains(&project.id),
            version: registry.version.clone(),
        })
        .collect();
    // Keep registry project order, including empty projects. An unlisted
    // parent still gets a group, in first-workspace order, without inventing
    // a label-based identity or hiding a registered workspace.
    for workspace in &registry.workspaces {
        if !projects
            .iter()
            .any(|project| project.id == workspace.project_id)
        {
            projects.push(ProjectRow {
                id: workspace.project_id.clone(),
                title: workspace.project_id.as_path().display().to_string(),
                archived: false,
                version: None,
            });
        }
    }
    let workspaces = registry
        .workspaces
        .iter()
        .map(|workspace| WorkspaceRow {
            key: WorkspaceKey {
                backend: backend.clone(),
                workspace: workspace.id.clone(),
            },
            title: workspace.name.clone(),
            naming: registry.workspace_naming.get(&workspace.id).cloned(),
            project_id: workspace.project_id.clone(),
            checkout: workspace.checkout.clone(),
            project: registry
                .projects
                .iter()
                .find(|project| project.id == workspace.project_id)
                .map(|project| project.display_name.clone())
                .unwrap_or_else(|| workspace.project_id.as_path().display().to_string()),
        })
        .collect();
    // Keep the active prefix contiguous for the draft picker, preserving order within each group.
    projects.sort_by_key(|row| row.archived);
    (projects, workspaces)
}

pub fn active_projects(projects: &[ProjectRow]) -> &[ProjectRow] {
    &projects[..projects.partition_point(|row| !row.archived)]
}

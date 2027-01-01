//! Workspace and project orchestration tools exposed via MCP.
use std::collections::HashMap;

use morino_api::{Command, CommandResult, WorkspaceKey, snapshots::RegistrySnapshot};
use morino_domain::workspace::{ProjectId, WorkspaceId};
use serde_json::{Value, json};

use super::{ToolError, optional_bool, optional_string, require_string, tokens::SessionToolGrant};
use crate::backend::{git::managed_worktree::ManagedWorktreeSpec, state::DaemonState};

pub(super) fn load_registry(state: &DaemonState) -> Result<RegistrySnapshot, ToolError> {
    let wire = state.registry_snapshot()?;
    wire.to_api().map_err(Into::into)
}

pub(super) fn resolve_project_id(
    snapshot: &RegistrySnapshot,
    grant: &SessionToolGrant,
    explicit: Option<&str>,
) -> Result<ProjectId, ToolError> {
    let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) else {
        return snapshot
            .workspaces
            .iter()
            .find(|workspace| workspace.id == grant.workspace.workspace)
            .map(|workspace| workspace.project_id.clone())
            .ok_or_else(|| ToolError::new("caller workspace is no longer registered"));
    };
    if let Some(project) = snapshot
        .projects
        .iter()
        .find(|project| project.id.as_path().to_string_lossy() == raw)
    {
        return Ok(project.id.clone());
    }
    let matches: Vec<_> = snapshot
        .projects
        .iter()
        .filter(|project| project.display_name == raw)
        .collect();
    match matches.as_slice() {
        [single] => Ok(single.id.clone()),
        [] => Err(ToolError::new(format!("unknown project: {raw}"))),
        _ => Err(ToolError::new(format!(
            "project display name '{raw}' is ambiguous; pass the full project_id path"
        ))),
    }
}

pub(super) fn resolve_workspace_key(
    state: &DaemonState,
    snapshot: &RegistrySnapshot,
    grant: &SessionToolGrant,
    explicit: Option<&str>,
) -> Result<WorkspaceKey, ToolError> {
    let Some(raw) = explicit.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(grant.workspace.clone());
    };
    let id = WorkspaceId::parse(raw)
        .map_err(|error| ToolError::new(format!("invalid workspace_id '{raw}': {error}")))?;
    if !snapshot
        .workspaces
        .iter()
        .any(|workspace| workspace.id == id)
    {
        return Err(ToolError::new(format!("unknown workspace: {raw}")));
    }
    Ok(WorkspaceKey {
        backend: state.backend_id(),
        workspace: id,
    })
}

pub(super) fn list_projects(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let include_archived = optional_bool(arguments, "include_archived")?.unwrap_or(false);
    let snapshot = load_registry(state)?;
    let current_project_id = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.id == grant.workspace.workspace)
        .map(|workspace| workspace.project_id.clone());
    let mut workspace_counts: HashMap<ProjectId, usize> = HashMap::new();
    for workspace in &snapshot.workspaces {
        *workspace_counts
            .entry(workspace.project_id.clone())
            .or_insert(0) += 1;
    }
    let projects: Vec<Value> = snapshot
        .projects
        .iter()
        .filter(|project| include_archived || !snapshot.archived_projects.contains(&project.id))
        .map(|project| {
            let archived = snapshot.archived_projects.contains(&project.id);
            let is_current = current_project_id.as_ref() == Some(&project.id);
            json!({
                "project_id": project.id.as_path().to_string_lossy(),
                "display_name": project.display_name,
                "description": project.description,
                "archived": archived,
                "workspace_count": workspace_counts.get(&project.id).copied().unwrap_or(0),
                "is_current_project": is_current,
            })
        })
        .collect();
    Ok(json!({
        "projects": projects,
        "current_project_id": current_project_id
            .as_ref()
            .map(|id| id.as_path().to_string_lossy().into_owned()),
    }))
}

pub(super) fn list_workspaces(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let project_filter = optional_string(arguments, "project_id")?;
    let include_archived = optional_bool(arguments, "include_archived")?.unwrap_or(false);
    let snapshot = load_registry(state)?;
    let filtered_project = match project_filter.as_deref() {
        Some(raw) => Some(resolve_project_id(&snapshot, grant, Some(raw))?),
        None => None,
    };
    let mut workspaces: Vec<Value> = snapshot
        .workspaces
        .iter()
        .filter(|workspace| {
            filtered_project
                .as_ref()
                .is_none_or(|project| &workspace.project_id == project)
        })
        .map(|workspace| {
            let auto_name_settled = snapshot
                .workspace_naming
                .get(&workspace.id)
                .map_or(true, |naming| naming.auto_name_settled);
            json!({
                "workspace_id": workspace.id.as_str(),
                "project_id": workspace.project_id.as_path().to_string_lossy(),
                "name": workspace.name,
                "root": workspace.root().to_string_lossy(),
                "checkout": workspace.checkout.as_deref().map(|path| path.to_string_lossy().into_owned()),
                "is_worktree": workspace.checkout.is_some(),
                "archived": false,
                "is_current_workspace": workspace.id == grant.workspace.workspace,
                "session_count": workspace.session_ids.len(),
                "auto_name_settled": auto_name_settled,
            })
        })
        .collect();

    if include_archived {
        let archived = state.workspace_archives();
        for wire in archived.workspaces {
            let Ok(workspace) = wire.to_api() else {
                continue;
            };
            if filtered_project
                .as_ref()
                .is_some_and(|project| &workspace.project_id != project)
            {
                continue;
            }
            workspaces.push(json!({
                "workspace_id": workspace.id.as_str(),
                "project_id": workspace.project_id.as_path().to_string_lossy(),
                "name": workspace.name,
                "root": workspace.root().to_string_lossy(),
                "checkout": workspace.checkout.as_deref().map(|path| path.to_string_lossy().into_owned()),
                "is_worktree": workspace.checkout.is_some(),
                "archived": true,
                "is_current_workspace": workspace.id == grant.workspace.workspace,
                "session_count": workspace.session_ids.len(),
                "auto_name_settled": true,
            }));
        }
    }

    Ok(json!({
        "workspaces": workspaces,
        "current_workspace_id": grant.workspace.workspace.as_str(),
    }))
}

pub(super) fn list_branches(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let explicit_project = optional_string(arguments, "project_id")?;
    let snapshot = load_registry(state)?;
    let project_id = resolve_project_id(&snapshot, grant, explicit_project.as_deref())?;
    let branches = state.project_branches(project_id.as_path())?;
    let rows: Vec<Value> = branches
        .into_iter()
        .map(|branch| {
            let short_name = branch
                .reference
                .strip_prefix("refs/heads/")
                .or_else(|| branch.reference.strip_prefix("refs/remotes/"))
                .unwrap_or(&branch.reference);
            json!({
                "name": short_name,
                "reference": branch.reference,
                "oid": branch.oid,
                "current": branch.current,
                "upstream": branch.upstream,
                "symbolic_target": branch.symbolic_target,
                "remote": branch.remote,
            })
        })
        .collect();
    Ok(json!({
        "project_id": project_id.as_path().to_string_lossy(),
        "branches": rows,
    }))
}

pub(super) fn create_workspace(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let explicit_project = optional_string(arguments, "project_id")?;
    let title = optional_string(arguments, "title")?;
    let worktree = optional_bool(arguments, "worktree")?;
    let branch = optional_string(arguments, "branch")?;
    let base = optional_string(arguments, "base")?;
    let create_branch = optional_bool(arguments, "create_branch")?;

    if worktree == Some(false) && (branch.is_some() || base.is_some() || create_branch.is_some()) {
        return Err(ToolError::new(
            "branch, base, and create_branch require worktree=true",
        ));
    }
    let use_worktree =
        worktree.unwrap_or_else(|| branch.is_some() || base.is_some() || create_branch.is_some());

    let snapshot = load_registry(state)?;
    let project_id = resolve_project_id(&snapshot, grant, explicit_project.as_deref())?;

    let spec = if !use_worktree {
        None
    } else if let Some(branch_name) = branch {
        match create_branch {
            Some(true) => Some(ManagedWorktreeSpec::NewBranch {
                branch: Some(branch_name),
                start_point: base,
            }),
            Some(false) => {
                if base.is_some() {
                    return Err(ToolError::new(
                        "base cannot be specified when create_branch=false",
                    ));
                }
                Some(ManagedWorktreeSpec::ExistingBranch {
                    branch: branch_name,
                })
            }
            None => {
                if base.is_some() {
                    Some(ManagedWorktreeSpec::NewBranch {
                        branch: Some(branch_name),
                        start_point: base,
                    })
                } else {
                    let local_exists = state
                        .project_branches(project_id.as_path())?
                        .into_iter()
                        .any(|entry| {
                            !entry.remote
                                && entry
                                    .reference
                                    .strip_prefix("refs/heads/")
                                    .unwrap_or(&entry.reference)
                                    == branch_name
                        });
                    if local_exists {
                        Some(ManagedWorktreeSpec::ExistingBranch {
                            branch: branch_name,
                        })
                    } else {
                        Some(ManagedWorktreeSpec::NewBranch {
                            branch: Some(branch_name),
                            start_point: None,
                        })
                    }
                }
            }
        }
    } else {
        Some(ManagedWorktreeSpec::NewBranch {
            branch: None,
            start_point: base,
        })
    };

    let created = state.create_workspace_managed(&project_id, title, spec)?;
    Ok(json!({
        "workspace_id": created.key.workspace.as_str(),
        "project_id": created.project_id.as_path().to_string_lossy(),
        "name": created.name,
        "root": created.root.to_string_lossy(),
        "checkout": created.checkout.as_deref().map(|path| path.to_string_lossy().into_owned()),
        "is_worktree": created.checkout.is_some(),
        "branch": created.branch,
        "placeholder_name": created.placeholder_name,
    }))
}

pub(super) fn rename_workspace(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let explicit_workspace = optional_string(arguments, "workspace_id")?;
    let name = require_string(arguments, "name")?;
    let snapshot = load_registry(state)?;
    let workspace = resolve_workspace_key(state, &snapshot, grant, explicit_workspace.as_deref())?;
    let expected_revision = snapshot
        .workspace_naming
        .get(&workspace.workspace)
        .map_or(0, |naming| naming.revision);
    match state.registry_command(Command::RenameWorkspace {
        workspace: workspace.clone(),
        expected_revision,
        name,
    })? {
        CommandResult::WorkspaceRenamed {
            workspace,
            name,
            revision,
            ..
        } => Ok(json!({
            "workspace_id": workspace.workspace.as_str(),
            "name": name,
            "revision": revision,
        })),
        other => Err(ToolError::new(format!(
            "unexpected rename workspace response: {other:?}"
        ))),
    }
}

pub(super) fn archive_workspace(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let workspace_id = require_string(arguments, "workspace_id")?;
    if workspace_id == grant.workspace.workspace.as_str() {
        return Err(ToolError::new("cannot archive the caller's own workspace"));
    }
    let id = WorkspaceId::parse(&workspace_id).map_err(|error| {
        ToolError::new(format!("invalid workspace_id '{workspace_id}': {error}"))
    })?;
    let target = WorkspaceKey {
        backend: state.backend_id(),
        workspace: id,
    };
    state.set_workspace_archived_internal(&target, true)?;
    Ok(json!({
        "workspace_id": target.workspace.as_str(),
        "archived": true,
    }))
}

//! Preselection naming uses durable authority without composing a workspace.
use std::path::PathBuf;

use morino_api::{
    BackendId, Command, CommandResult, identity::allocate_service_id, snapshots::RegistryVersion,
};
use morino_domain::workspace::{WorkspaceDefinition, WorkspaceId, WorkspaceNameProvenance};
use morino_host::{RuntimeDependencies, StartupConfig};
use morino_pi::agent::catalog::PiCatalog;
use morino_protocol::Epoch;
use morino_wire::{ids::WireServiceId, registry::WireSetWorkspaceArchived};

use super::*;
use crate::backend::host::Host;

fn fixture() -> (tempfile::TempDir, DaemonState, WorkspaceKey) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let dependencies = RuntimeDependencies::from_catalog(
        || panic!("preselection must not construct a runtime"),
        Arc::new(PiCatalog::with_model_reader(Arc::new(|_| {
            panic!("preselection must not read the SDK")
        }))),
    );
    fixture_with_dependencies(dir, root, dependencies)
}

pub(crate) fn fixture_with_dependencies(
    dir: tempfile::TempDir,
    root: PathBuf,
    dependencies: RuntimeDependencies,
) -> (tempfile::TempDir, DaemonState, WorkspaceKey) {
    let host = Host::open(
        StartupConfig {
            session_root_override: Some(dir.path().join("sessions")),
            data_dir: dir.path().to_path_buf(),
            runtime_history_dir: None,
            worktrees_dir: None,
        },
        Epoch(1),
        dependencies,
    )
    .unwrap();
    let (owner, info, capabilities) = host.into_parts();
    let service = allocate_service_id(owner.backend_id().clone()).unwrap();
    let state = DaemonState::new(owner, info, capabilities, service);
    let CommandResult::ProjectRegistered(project) = state
        .registry_command(Command::RegisterProject {
            root,
            display_name: "Project".into(),
            description: None,
        })
        .unwrap()
    else {
        panic!("expected registered project");
    };
    let CommandResult::WorkspaceRegistered(workspace) = state
        .registry_command(Command::RegisterWorkspace {
            definition: WorkspaceDefinition {
                id: WorkspaceId::parse("preselection-workspace").unwrap(),
                project_id: project.id,
                checkout: None,
                name: "Original".into(),
                session_ids: vec![],
            },
        })
        .unwrap()
    else {
        panic!("expected registered workspace");
    };
    (dir, state, workspace)
}

#[test]
fn a_queued_acquire_cannot_attach_after_its_origin_is_released() {
    let (_dir, state, key) = fixture();
    state.register_close_owner(1);
    state.release_origin(1);

    assert!(matches!(
        state.acquire(1, &key),
        WireWorkspacePoll::Failed { ticket: 0, error } if error.code == WireErrorCode::Closed
    ));
}

#[test]
fn archive_hides_and_refuses_acquisition_until_restored_without_composing() {
    let (_dir, state, key) = fixture();
    state.register_close_owner(1);
    let change = |version, archived| WireSetWorkspaceArchived {
        schema: morino_wire::WIRE_SCHEMA_VERSION,
        service: WireServiceId::from(&state.service),
        workspace: WireWorkspaceKey::from(&key),
        version,
        archived,
    };
    let before = state.registry_snapshot().unwrap();
    let initial = before.version.unwrap();
    state
        .set_workspace_archived(1, change(initial.clone(), true))
        .unwrap();
    assert!(
        state
            .registry_snapshot()
            .unwrap()
            .to_api()
            .unwrap()
            .workspaces
            .is_empty()
    );
    assert!(matches!(
        state.acquire(1, &key),
        WireWorkspacePoll::Failed { .. }
    ));
    let archives = state.workspace_archives();
    assert_eq!(archives.workspaces[0].to_api().unwrap().id, key.workspace);
    assert!(
        state
            .set_workspace_archived(1, change(initial, false))
            .is_err()
    );
    state
        .set_workspace_archived(1, change(archives.version, false))
        .unwrap();
    assert!(state.workspace_archives().workspaces.is_empty());
    assert_eq!(
        state
            .registry_snapshot()
            .unwrap()
            .to_api()
            .unwrap()
            .workspaces[0]
            .id,
        key.workspace
    );
}

#[test]
fn preselection_workspace_rename_publishes_exact_fences_without_runtime_composition() {
    let (_dir, state, workspace) = fixture();
    let before = state.registry_snapshot().unwrap().to_api().unwrap();
    let expected_revision = before.workspace_naming[&workspace.workspace].revision;
    let CommandResult::WorkspaceRenamed {
        workspace: renamed,
        name,
        naming,
        revision,
    } = state
        .registry_command(Command::RenameWorkspace {
            workspace: workspace.clone(),
            expected_revision,
            name: "Background workspace".into(),
        })
        .unwrap()
    else {
        panic!("expected the exact committed rename receipt");
    };
    assert_eq!(renamed, workspace);
    assert_eq!(name, "Background workspace");
    assert_eq!(naming.revision, expected_revision + 1);
    assert_eq!(naming.provenance, WorkspaceNameProvenance::User);
    assert!(naming.auto_name_settled);
    assert!(revision >= naming.revision);
    let after = state.registry_snapshot().unwrap().to_api().unwrap();
    assert_eq!(after.workspace_naming[&workspace.workspace], naming);
    assert_eq!(after.workspaces[0].name, name);
    assert_eq!(
        after.workspaces[0].project_id,
        before.workspaces[0].project_id
    );
    assert_eq!(
        after.workspaces[0].session_ids,
        before.workspaces[0].session_ids
    );
    assert!(state.workspaces.lock().unwrap().is_empty());
    assert!(state.tickets.lock().unwrap().is_empty());

    let error = state
        .registry_command(Command::RenameWorkspace {
            workspace,
            expected_revision,
            name: "Stale dialog".into(),
        })
        .unwrap_err();
    assert_eq!(error.code, WireErrorCode::StaleRevision);
    let unchanged = state.registry_snapshot().unwrap().to_api().unwrap();
    assert_eq!(unchanged.workspaces, after.workspaces);
    assert_eq!(unchanged.workspace_naming, after.workspace_naming);
}

#[test]
fn preselection_workspace_rename_refuses_foreign_backend_before_local_id_lookup() {
    let (_dir, state, workspace) = fixture();
    let before = state.registry_snapshot().unwrap().to_api().unwrap();
    let error = state
        .registry_command(Command::RenameWorkspace {
            workspace: WorkspaceKey {
                backend: BackendId::parse("foreign-daemon").unwrap(),
                workspace: workspace.workspace.clone(),
            },
            expected_revision: before.workspace_naming[&workspace.workspace].revision,
            name: "Must not apply".into(),
        })
        .unwrap_err();
    assert_eq!(error.code, WireErrorCode::WrongBackend);
    let after = state.registry_snapshot().unwrap().to_api().unwrap();
    assert_eq!(after.workspaces, before.workspaces);
    assert_eq!(after.workspace_naming, before.workspace_naming);
    assert!(state.workspaces.lock().unwrap().is_empty());
}

#[test]
fn host_settings_and_project_archive_require_exact_service_and_version() {
    use morino_wire::{
        catalog::WireRegistryVersion,
        ids::WirePath,
        registry::{WireSetHostName, WireSetProjectArchived},
    };

    let (_dir, state, _) = fixture();
    let snapshot = state.registry_snapshot().unwrap().to_api().unwrap();
    let project = snapshot.projects[0].id.clone();
    let version = snapshot.version.clone().unwrap();
    let wire_version = |version: &RegistryVersion| WireRegistryVersion {
        generation: version.generation.clone(),
        revision: version.revision,
    };
    let rename = |service: &ServiceId| {
        state.set_host_name(WireSetHostName {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            version: wire_version(&version),
            name: " Morino node ".into(),
        })
    };
    let archive = |service: &ServiceId, version, archived| {
        state.set_project_archived(WireSetProjectArchived {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            project: WirePath::from_path(project.as_path()).unwrap(),
            version: wire_version(version),
            archived,
        })
    };
    let mut stale = state.service.clone();
    stale.epoch = if stale.epoch == 1 { 2 } else { 1 };
    assert_eq!(
        rename(&stale).unwrap_err().code,
        WireErrorCode::StaleService
    );
    assert_eq!(
        archive(&stale, &version, true).unwrap_err().code,
        WireErrorCode::StaleService
    );
    let unchanged = state.registry_snapshot().unwrap().to_api().unwrap();
    assert_eq!(unchanged.version, snapshot.version);
    assert_eq!(unchanged.host_name, snapshot.host_name);
    assert_eq!(unchanged.archived_projects, snapshot.archived_projects);
    rename(&state.service).unwrap();
    assert_eq!(
        archive(&state.service, &version, true).unwrap_err().code,
        WireErrorCode::StaleRevision
    );
    let renamed = state.registry_snapshot().unwrap().to_api().unwrap();
    assert_eq!(renamed.host_name.as_deref(), Some("Morino node"));
    assert_eq!(renamed.projects, snapshot.projects);
    archive(&state.service, renamed.version.as_ref().unwrap(), true).unwrap();
    let archived = state.registry_snapshot().unwrap().to_api().unwrap();
    assert!(archived.archived_projects.contains(&project));
    assert_eq!(archived.workspaces, snapshot.workspaces);
    archive(&state.service, archived.version.as_ref().unwrap(), false).unwrap();
    let restored = state.registry_snapshot().unwrap().to_api().unwrap();
    assert!(restored.archived_projects.is_empty());
    assert_eq!(restored.workspaces, snapshot.workspaces);
}

#[test]
fn preselection_project_rename_is_name_only_and_fenced_by_registry_version() {
    let (_dir, state, workspace) = fixture();
    let initial = state.registry_snapshot().unwrap().to_api().unwrap();
    let mut project = initial.projects[0].clone();
    project.description = Some("Keep this description".into());
    state
        .registry_command(Command::UpdateProject {
            project: project.clone(),
        })
        .unwrap();
    let before = state.registry_snapshot().unwrap().to_api().unwrap();
    let version = before.version.as_ref().unwrap();
    let rename = |backend, generation: String, revision, name: &str| Command::RenameProject {
        backend,
        project: project.id.clone(),
        expected_generation: generation,
        expected_revision: revision,
        name: name.into(),
    };
    for (backend, generation, expected_error) in [
        (
            BackendId::parse("foreign-daemon").unwrap(),
            version.generation.clone(),
            WireErrorCode::WrongBackend,
        ),
        (
            workspace.backend.clone(),
            "retired-generation".into(),
            WireErrorCode::StaleService,
        ),
    ] {
        assert_eq!(
            state
                .registry_command(rename(backend, generation, version.revision, "Refused"))
                .unwrap_err()
                .code,
            expected_error
        );
    }
    let submit = |name| {
        state.registry_command(rename(
            workspace.backend.clone(),
            version.generation.clone(),
            version.revision,
            name,
        ))
    };
    let CommandResult::ProjectRenamed {
        backend,
        project: renamed,
        generation,
        revision,
        name,
    } = submit(" Renamed ").unwrap()
    else {
        panic!("expected a project rename receipt");
    };
    assert_eq!(backend, workspace.backend);
    assert_eq!(renamed, project.id);
    assert_eq!(generation, version.generation);
    assert_eq!(revision, version.revision + 1);
    assert_eq!(name, "Renamed");
    assert_eq!(
        submit("Stale dialog").unwrap_err().code,
        WireErrorCode::StaleRevision
    );
    let after = state.registry_snapshot().unwrap().to_api().unwrap();
    project.display_name = "Renamed".into();
    assert_eq!(after.projects, vec![project]);
    assert_eq!(after.workspaces, before.workspaces);
    assert_eq!(after.workspace_naming, before.workspace_naming);
    assert_eq!(after.version.unwrap().revision, version.revision + 1);
    assert!(state.workspaces.lock().unwrap().is_empty());
    assert!(state.tickets.lock().unwrap().is_empty());
}

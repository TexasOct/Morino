//! Isolated tests for the durable workspace registry adapter.

mod fresh_start;
mod naming;
mod provisioning;

use std::fs;

use octarium_api::BackendId;
use octarium_domain::{
    SessionId,
    workspace::{WorkspaceDefinition, WorkspaceId},
};
use tempfile::tempdir;

use super::{RegistryAccess, WorkspaceRegistryAdapter};
use crate::persistence::{DraftStore, SplitStorePaths, UiMetadataStore};

fn backend_id() -> BackendId {
    BackendId::parse("local-registry").unwrap()
}

#[test]
fn native_launch_authority_survives_unrelated_writes_but_not_membership_aba() {
    use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};

    use crate::persistence::SessionBinding;
    for recreate in [false, true] {
        let dir = tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let (adapter, paths) = open(dir.path(), "gen-native-launch");
        let mut workspace = register_project_with_workspace(&adapter, root, "Original", None);
        let id = SessionId::new("local-not-native");
        let (_, epoch) = adapter
            .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
            .unwrap();
        workspace = adapter
            .snapshot()
            .workspaces
            .into_iter()
            .find(|value| value.id == workspace.id)
            .unwrap();
        workspace.name = "Renamed while launching".into();
        let naming = adapter.workspace_naming(&workspace.id).unwrap();
        adapter
            .rename_workspace(&workspace.id, naming.revision, workspace.name.clone())
            .unwrap();
        let binding = SessionBinding::new(
            id.clone(),
            workspace.id.clone(),
            AgentKey::new("pi"),
            NativeSessionIdentity::new(
                SessionId::new("native-id"),
                NativeSessionRef::file(dir.path().join("native.jsonl")),
            ),
        );
        adapter
            .confirm_session_launch(binding.clone(), epoch)
            .unwrap();
        assert_eq!(adapter.session_binding(&id), Some(binding.clone()));
        let (_, old_epoch) = adapter
            .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
            .unwrap();
        workspace.session_ids.clear();
        adapter.update_workspace(workspace.clone()).unwrap();
        if recreate {
            adapter
                .bind_session_launch(&workspace.id, id.clone(), Some("pi"), "pi")
                .unwrap();
        }
        let before = fs::read(paths.backend_state_path("gen-native-launch")).unwrap();
        assert!(adapter.confirm_session_launch(binding, old_epoch).is_err());
        assert_eq!(
            fs::read(paths.backend_state_path("gen-native-launch")).unwrap(),
            before
        );
        assert!(adapter.session_binding(&id).is_none());
    }
}

#[test]
fn new_session_and_project_agent_share_one_durable_revision() {
    use crate::persistence::BackendStateV2;

    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-atomic-agent");
    let mut workspace = register_project_with_workspace(&adapter, root, "Project", None);
    adapter
        .set_project_agent(&workspace.project_id, "old".into(), "legacy")
        .unwrap();
    let bound = SessionId::new("bound-before-switch");
    adapter
        .bind_session_launch(&workspace.id, bound.clone(), Some("old"), "legacy")
        .unwrap();
    workspace = adapter
        .snapshot()
        .workspaces
        .into_iter()
        .find(|value| value.id == workspace.id)
        .unwrap();
    let legacy = SessionId::new("unbound-legacy-session");
    workspace.session_ids.push(legacy.clone());
    adapter.update_workspace(workspace.clone()).unwrap();
    let path = paths.backend_state_path("gen-atomic-agent");
    let before: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(!before.session_agents.contains_key(&legacy));
    let created = SessionId::new("atomic-new-session");
    let (agent, epoch) = adapter
        .bind_new_session_with_project_agent(&workspace.id, created.clone(), "chosen", "legacy")
        .unwrap();
    let committed: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(committed.revision, before.revision + 1);
    assert_eq!(agent, "chosen");
    assert_eq!(epoch, committed.revision);
    assert_eq!(committed.session_epochs[&created], epoch);
    assert_eq!(committed.project_agents[&workspace.project_id], "chosen");
    assert!(
        committed.workspaces[&workspace.id]
            .session_ids
            .contains(&created)
    );
    assert_eq!(committed.session_agents[&created], "chosen");
    assert_eq!(committed.session_agents[&bound], "old");
    assert_eq!(committed.session_agents[&legacy], "legacy");
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "gen-atomic-agent", backend_id()).unwrap();
    assert_eq!(
        reopened
            .session_agent(&workspace.id, &created, "legacy")
            .unwrap()
            .as_deref(),
        Some("chosen")
    );
    // Ordinary explicit creation never changes the project preference.
    reopened
        .bind_session_launch(
            &workspace.id,
            SessionId::new("ordinary"),
            Some("other"),
            "legacy",
        )
        .unwrap();
    let ordinary: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(ordinary.project_agents[&workspace.project_id], "chosen");
}

#[test]
fn atomic_project_agent_creation_rejects_without_partial_registry_changes() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-atomic-refusal");
    let workspace = register_project_with_workspace(&adapter, root, "Project", None);
    let existing = SessionId::new("existing");
    adapter
        .bind_session_launch(&workspace.id, existing.clone(), Some("old"), "legacy")
        .unwrap();
    let path = paths.backend_state_path("gen-atomic-refusal");
    let before = fs::read(&path).unwrap();
    for (scope, id, agent) in [
        (workspace.id.clone(), existing, "chosen"),
        (
            WorkspaceId::new(),
            SessionId::new("missing-workspace"),
            "chosen",
        ),
        (
            workspace.id.clone(),
            SessionId::new("invalid-agent"),
            "invalid agent",
        ),
    ] {
        assert!(
            adapter
                .bind_new_session_with_project_agent(&scope, id, agent, "legacy")
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn registry_revision_exhaustion_refuses_aba_before_any_durable_mutation() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-exhaustion");
    let mut definition = register_project_with_workspace(&adapter, root, "Original", None);
    let path = paths.backend_state_path("gen-exhaustion");
    let mut document: crate::persistence::BackendStateV2 =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    document.revision = u64::MAX - 1;
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    let original = definition.clone();
    definition.name = "Last admitted mutation".into();
    let naming = adapter.workspace_naming(&definition.id).unwrap();
    adapter
        .rename_workspace(&definition.id, naming.revision, definition.name.clone())
        .unwrap();
    let before = fs::read(&path).unwrap();
    let persisted: crate::persistence::BackendStateV2 = serde_json::from_slice(&before).unwrap();
    assert_eq!(persisted.revision, u64::MAX);
    assert_eq!(persisted.workspaces[&definition.id], definition);
    let naming = adapter.workspace_naming(&original.id).unwrap();
    let error = adapter
        .rename_workspace(&original.id, naming.revision, original.name)
        .unwrap_err();
    assert_eq!(error.code, octarium_api::ErrorCode::Rejected);
    assert!(error.detail.contains("RevisionExhausted"));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(adapter.snapshot().workspaces.contains(&definition));
}

fn open(root: &std::path::Path, generation: &str) -> (WorkspaceRegistryAdapter, SplitStorePaths) {
    let metadata = root.join("ui-metadata.json");
    let store = UiMetadataStore::new(&metadata);
    let drafts = DraftStore::for_metadata_path(&metadata);
    let adapter =
        WorkspaceRegistryAdapter::migrate_and_open(&store, &drafts, generation, backend_id())
            .unwrap();
    let paths = SplitStorePaths::new(root);
    (adapter, paths)
}

/// Registers a project and its first workspace: the two registry commands the
/// guided creation page issues once its first prompt names the workspace.
fn register_project_with_workspace(
    adapter: &WorkspaceRegistryAdapter,
    root: std::path::PathBuf,
    display_name: &str,
    description: Option<String>,
) -> WorkspaceDefinition {
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = adapter
        .register_project(root, display_name.into(), description)
        .unwrap()
    else {
        panic!("expected a registered project");
    };
    let definition = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project.id,
        checkout: None,
        name: "Default".into(),
        session_ids: vec![],
    };
    adapter.register_workspace(definition.clone()).unwrap();
    definition
}

fn captured_batch(adapter: &WorkspaceRegistryAdapter) -> super::CapturedRegistryRemoval {
    let authority = adapter.capture_release_authority().unwrap();
    super::CapturedRegistryRemoval {
        workspaces: authority.workspaces.keys().cloned().collect(),
        project: authority.projects.keys().next().cloned(),
        authority,
        deadline: std::time::Instant::now() + std::time::Duration::from_secs(2),
    }
}

#[test]
fn captured_registry_batch_second_member_aba_and_new_member_delete_nothing() {
    for mutation in ["second", "aba", "new-member", "incomplete"] {
        let dir = tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        let (adapter, paths) = open(dir.path(), "batch-stale");
        let first = register_project_with_workspace(&adapter, root, "Original", None);
        let second = WorkspaceDefinition {
            id: WorkspaceId::parse("batch-second").unwrap(),
            project_id: first.project_id.clone(),
            checkout: None,
            name: "Second".into(),
            session_ids: vec![],
        };
        adapter.register_workspace(second.clone()).unwrap();
        let mut batch = captured_batch(&adapter);
        match mutation {
            "second" | "aba" => {
                let naming = adapter.workspace_naming(&second.id).unwrap();
                adapter
                    .rename_workspace(&second.id, naming.revision, "Concurrent".into())
                    .unwrap();
                if mutation == "aba" {
                    adapter
                        .rename_workspace(&second.id, naming.revision + 1, second.name.clone())
                        .unwrap();
                }
            }
            "new-member" => {
                adapter
                    .register_workspace(WorkspaceDefinition {
                        id: WorkspaceId::parse("batch-new").unwrap(),
                        name: "New".into(),
                        ..second.clone()
                    })
                    .unwrap();
            }
            _ => {
                batch.workspaces = vec![first.id.clone()];
            }
        }
        let before = fs::read(paths.backend_state_path("batch-stale")).unwrap();
        let failure = adapter.remove_captured(batch).unwrap_err();
        assert!(!failure.effect_uncertain);
        assert_eq!(
            failure.error.code,
            if mutation == "incomplete" {
                octarium_api::ErrorCode::InvalidInput
            } else {
                octarium_api::ErrorCode::StaleRevision
            }
        );
        assert_eq!(
            fs::read(paths.backend_state_path("batch-stale")).unwrap(),
            before
        );
        assert!(adapter.snapshot().workspaces.contains(&first));
        assert!(adapter.snapshot().workspaces.contains(&second) || mutation == "second");
    }
}

#[test]
fn captured_registry_batch_client_success_one_revision_receipt_and_recreation() {
    use crate::persistence::{
        CapturedClientWorkspaceRemoval, ClientPreferenceCoordinator, ClientWorkspaceRemoval,
    };
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "batch-success");
    let first = register_project_with_workspace(&adapter, root, "Original", None);
    adapter
        .register_workspace(WorkspaceDefinition {
            id: WorkspaceId::parse("batch-second").unwrap(),
            project_id: first.project_id.clone(),
            checkout: None,
            name: "Second".into(),
            session_ids: vec![],
        })
        .unwrap();
    let batch = captured_batch(&adapter);
    let mut writer = ClientPreferenceCoordinator::new(
        crate::persistence::open_paired_client_store(paths.clone(), "batch-success"),
    );
    let mut ack = writer
        .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval::new(
            ClientWorkspaceRemoval {
                backend_id: backend_id(),
                workspaces: batch.workspaces.clone(),
                projects: vec![first.project_id.clone()],
            },
            batch.authority.clone(),
            batch.deadline,
        ))
        .unwrap();
    loop {
        if let Some(result) = ack.try_poll() {
            result.unwrap();
            break;
        }
        assert!(std::time::Instant::now() < batch.deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let receipt = adapter.remove_captured(batch.clone()).unwrap();
    assert_eq!(receipt.original_revision, batch.authority.revision);
    assert_eq!(receipt.revision, receipt.original_revision + 1);
    assert_eq!(receipt.removed.len(), 2);
    assert_eq!(receipt.project.as_ref().unwrap().id, first.project_id);
    assert_eq!(receipt.backend_id, backend_id());
    let current: crate::persistence::BackendStateV2 =
        serde_json::from_slice(&fs::read(paths.backend_state_path("batch-success")).unwrap())
            .unwrap();
    assert_eq!(current.revision, receipt.revision);
    assert!(current.workspaces.is_empty());
    assert!(current.projects.is_empty());
    adapter
        .with_removal_receipt(&receipt, || {
            assert!(matches!(
                adapter.try_snapshot().unwrap(),
                super::RegistryAccess::WouldBlock
            ));
        })
        .unwrap();
    crate::persistence::open_paired_client_store(paths.clone(), "batch-success")
        .load()
        .unwrap();
    let before = fs::read(paths.backend_state_path("batch-success")).unwrap();
    assert_eq!(
        adapter
            .remove_captured(batch.clone())
            .unwrap_err()
            .error
            .code,
        octarium_api::ErrorCode::StaleRevision
    );
    assert_eq!(
        fs::read(paths.backend_state_path("batch-success")).unwrap(),
        before
    );
    // A deferred old success cannot authorize deletion of a same-ID recreation.
    let default_b = register_project_with_workspace(
        &adapter,
        std::path::PathBuf::from(first.project_id.as_str()),
        "Replacement",
        None,
    );
    let replacement = WorkspaceDefinition {
        name: "Same-ID replacement".into(),
        ..first.clone()
    };
    adapter.register_workspace(replacement.clone()).unwrap();
    assert_eq!(replacement.id, first.id);
    writer
        .schedule_navigation(crate::persistence::ClientNavigation {
            backend_id: backend_id(),
            project_order: vec![first.project_id.clone()],
            workspace_order: vec![default_b.id.clone(), replacement.id.clone()],
            active_workspace: Some(octarium_api::WorkspaceKey {
                backend: backend_id(),
                workspace: replacement.id.clone(),
            }),
        })
        .unwrap();
    writer.flush(std::time::Duration::from_secs(2)).unwrap();
    let new_client = fs::read(paths.client_state_path("batch-success")).unwrap();
    let new_backend = fs::read(paths.backend_state_path("batch-success")).unwrap();
    let called = std::cell::Cell::new(false);
    assert_eq!(
        adapter
            .with_removal_receipt(&receipt, || called.set(true))
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::StaleRevision
    );
    assert!(!called.get());
    assert_eq!(
        adapter.remove_captured(batch).unwrap_err().error.code,
        octarium_api::ErrorCode::StaleRevision
    );
    assert!(adapter.snapshot().workspaces.contains(&replacement));
    assert!(adapter.snapshot().workspaces.contains(&default_b));
    assert_eq!(
        fs::read(paths.client_state_path("batch-success")).unwrap(),
        new_client
    );
    assert_eq!(
        fs::read(paths.backend_state_path("batch-success")).unwrap(),
        new_backend
    );
    writer.shutdown(std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn captured_registry_real_contention_refuses_before_write_without_queue() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "batch-busy");
    register_project_with_workspace(&adapter, root, "Original", None);
    let batch = captured_batch(&adapter);
    let before = fs::read(paths.backend_state_path("batch-busy")).unwrap();
    let guard = adapter.state.lock().unwrap();
    let failure = adapter.remove_captured(batch.clone()).unwrap_err();
    assert_eq!(failure.error.code, octarium_api::ErrorCode::Busy);
    assert!(!failure.effect_uncertain);
    drop(guard);
    let guard = crate::persistence::SPLIT_STORE_WRITE_LOCK.write().unwrap();
    let failure = adapter.remove_captured(batch).unwrap_err();
    assert_eq!(failure.error.code, octarium_api::ErrorCode::Busy);
    assert!(!failure.effect_uncertain);
    drop(guard);
    assert_eq!(
        fs::read(paths.backend_state_path("batch-busy")).unwrap(),
        before
    );
    assert_eq!(adapter.snapshot().workspaces.len(), 1);
}

#[test]
#[cfg(unix)]
fn captured_registry_real_write_failure_preserves_attempt_uncertainty() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "batch-write");
    register_project_with_workspace(&adapter, root, "Original", None);
    let batch = captured_batch(&adapter);
    let path = paths.backend_state_path("batch-write");
    let before = fs::read(&path).unwrap();
    let parent = path.parent().unwrap();
    let permissions = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o555)).unwrap();
    let failure = adapter.remove_captured(batch).unwrap_err();
    fs::set_permissions(parent, permissions).unwrap();
    assert_eq!(failure.error.code, octarium_api::ErrorCode::WriteFailed);
    assert!(failure.effect_uncertain);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(adapter.snapshot().workspaces.len(), 1);
}

#[test]
fn captured_registry_empty_project_and_original_deadline_are_exact() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "batch-empty");
    // Registration alone leaves a project without workspaces, which is exactly
    // the empty captured batch this test exercises.
    adapter
        .register_project(root, "Empty".into(), None)
        .unwrap();
    let batch = captured_batch(&adapter);
    let mut expired = batch.clone();
    expired.deadline = std::time::Instant::now();
    let before = fs::read(paths.backend_state_path("batch-empty")).unwrap();
    let error = adapter.remove_captured(expired).unwrap_err();
    assert_eq!(error.error.code, octarium_api::ErrorCode::DeadlineExceeded);
    assert!(!error.effect_uncertain);
    assert_eq!(
        fs::read(paths.backend_state_path("batch-empty")).unwrap(),
        before
    );
    let receipt = adapter.remove_captured(batch).unwrap();
    assert!(receipt.removed.is_empty());
    assert!(receipt.project.is_some());
    assert!(adapter.snapshot().projects.is_empty());
}

#[test]
fn captured_registry_refuses_client_reference_reintroduced_after_ack() {
    use crate::persistence::{ClientNavigation, ClientPreferenceCoordinator};
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "batch-client");
    register_project_with_workspace(&adapter, root, "Original", None);
    let batch = captured_batch(&adapter);
    let mut writer = ClientPreferenceCoordinator::new(
        crate::persistence::open_paired_client_store(paths.clone(), "batch-client"),
    );
    writer
        .schedule_navigation(ClientNavigation {
            backend_id: backend_id(),
            project_order: vec![],
            workspace_order: batch.workspaces.clone(),
            active_workspace: Some(octarium_api::WorkspaceKey {
                backend: backend_id(),
                workspace: batch.workspaces[0].clone(),
            }),
        })
        .unwrap();
    writer.flush(std::time::Duration::from_secs(2)).unwrap();
    let client = fs::read(paths.client_state_path("batch-client")).unwrap();
    let backend = fs::read(paths.backend_state_path("batch-client")).unwrap();
    let failure = adapter.remove_captured(batch).unwrap_err();
    assert_eq!(failure.error.code, octarium_api::ErrorCode::StaleRevision);
    assert!(!failure.effect_uncertain);
    assert_eq!(
        fs::read(paths.client_state_path("batch-client")).unwrap(),
        client
    );
    assert_eq!(
        fs::read(paths.backend_state_path("batch-client")).unwrap(),
        backend
    );
    writer.shutdown(std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn registry_mutation_persists_before_the_identity_is_returned() {
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("project");
    fs::create_dir_all(&project_root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-one");

    let result = adapter
        .register_project(project_root.clone(), "Project".into(), None)
        .unwrap();
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = result else {
        panic!("expected a registered project");
    };
    assert_eq!(project.display_name, "Project");

    // The registry document on disk already contains the project because the
    // mutation persists before it returns.
    let text = String::from_utf8(fs::read(paths.backend_state_path("gen-one")).unwrap()).unwrap();
    assert!(text.contains("Project"));
    assert_eq!(adapter.snapshot().projects.len(), 1);
}

#[test]
fn new_registry_entries_leave_existing_client_preferences_readable() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("new-project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-new-project");
    adapter
        .register_project(root, "New project".into(), None)
        .unwrap();
    crate::persistence::open_paired_client_store(paths, "gen-new-project")
        .load()
        .expect("backend additions must not invalidate existing client ordering");
}

#[test]
fn registry_mutations_and_flush_retain_client_added_session_membership() {
    use crate::persistence::{
        BackendStateV2, ClientPreferenceCoordinator, PairedCoordinatorExt as _,
        open_paired_client_store,
    };
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-membership");
    let definition = register_project_with_workspace(&adapter, root.clone(), "Project", None);
    let mut snapshot =
        octarium_client_store::dock::WorkspaceSnapshot::for_workspace(definition.id.clone(), &root);
    // Use a real coordinator/store membership patch, while the adapter retains
    // the registry snapshot from before this dormant session was admitted.
    let session = SessionId::new("retained-dormant");
    let mut writer =
        ClientPreferenceCoordinator::new(open_paired_client_store(paths.clone(), "gen-membership"));
    writer.set_snapshot_registry(adapter.clone());
    snapshot.workspace_root = root;
    writer
        .schedule_workspace_snapshot(snapshot, vec![session.clone()])
        .unwrap();
    writer.flush(std::time::Duration::from_secs(2)).unwrap();
    adapter.flush().unwrap();
    adapter
        .register_workspace(WorkspaceDefinition {
            id: WorkspaceId::parse("new-workset").unwrap(),
            project_id: definition.project_id,
            checkout: None,
            name: "Second".into(),
            session_ids: vec![],
        })
        .unwrap();
    let backend: BackendStateV2 =
        serde_json::from_slice(&fs::read(paths.backend_state_path("gen-membership")).unwrap())
            .unwrap();
    assert_eq!(backend.session_owner(&session), Some(&definition.id));
    assert!(
        backend
            .workspaces
            .contains_key(&WorkspaceId::parse("new-workset").unwrap())
    );
    open_paired_client_store(paths, "gen-membership")
        .load()
        .unwrap();
}

#[test]
fn registry_reload_reads_the_published_generation() {
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("project");
    fs::create_dir_all(&project_root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-one");
    register_project_with_workspace(&adapter, project_root.clone(), "Project", None);

    // Reopening the published generation reflects the persisted mutation.
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "gen-one", backend_id()).unwrap();
    assert_eq!(reopened.snapshot().projects.len(), 1);
    assert_eq!(reopened.snapshot().workspaces.len(), 1);
}

#[test]
fn a_rejected_mutation_leaves_the_durable_registry_unchanged() {
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("project");
    fs::create_dir_all(&project_root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-one");
    let definition =
        register_project_with_workspace(&adapter, project_root.clone(), "Project", None);
    let before = fs::read(paths.backend_state_path("gen-one")).unwrap();

    // Registering a project whose root is not absolute is rejected before any
    // persistence, so the on-disk document is byte-for-byte unchanged.
    let rejected = adapter.register_project(
        std::path::PathBuf::from("relative/path"),
        "Bad".into(),
        None,
    );
    assert!(rejected.is_err());
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        before
    );

    // Removing a project that still owns a workspace is also rejected.
    let project = definition.project_id.clone();
    assert!(adapter.remove_project(&project).is_err());
    assert_eq!(
        fs::read(paths.backend_state_path("gen-one")).unwrap(),
        before
    );
}

#[test]
fn workspace_archive_survives_reopen_and_restores_the_same_membership() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-one");
    let octarium_api::CommandResult::ProjectRegistered(project) = adapter
        .register_project(root, "Project".into(), None)
        .unwrap()
    else {
        panic!("expected project")
    };
    let workspace = WorkspaceId::parse("ws-archive").unwrap();
    adapter
        .register_workspace(WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project.id,
            checkout: None,
            name: "Saved".into(),
            session_ids: vec![],
        })
        .unwrap();
    let session = SessionId::new("sess-archive");
    adapter.assign_session(&workspace, session.clone()).unwrap();
    let RegistryAccess::Ready(inventory) = adapter.try_member_inventory(2).unwrap() else {
        panic!("expected inventory")
    };
    let member = &inventory.workspaces[0].members[0];
    assert_eq!(&member.session.session, &session);
    assert_eq!(
        Some(member.membership_epoch.get()),
        adapter.session_membership_epoch(&session).unwrap()
    );
    assert!(adapter.try_member_inventory(1).is_err());
    let before = adapter.snapshot();
    let version = before.version.unwrap();
    let definition = before.workspaces[0].clone();
    let naming = before.workspace_naming[&workspace].clone();
    adapter
        .set_workspace_archived(&workspace, &version.generation, version.revision, true)
        .unwrap();
    drop(adapter);

    let adapter = WorkspaceRegistryAdapter::open_published(paths, "gen-one", backend_id()).unwrap();
    let archive = adapter.archived_workspaces();
    assert_eq!(archive.2, vec![definition.clone()]);
    assert!(adapter.snapshot().workspaces.is_empty());
    assert!(adapter.snapshot().workspace_naming.is_empty());
    let RegistryAccess::Ready(inventory) = adapter.try_member_inventory(2).unwrap() else {
        panic!("expected inventory")
    };
    assert!(inventory.workspaces.is_empty());
    assert!(adapter.try_registered(&workspace).unwrap().is_none());
    assert_eq!(
        adapter
            .set_workspace_archived(&workspace, &version.generation, version.revision, false)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::StaleRevision
    );
    adapter
        .set_workspace_archived(&workspace, &archive.0, archive.1, false)
        .unwrap();
    let restored = adapter.snapshot();
    assert_eq!(restored.workspaces, vec![definition]);
    assert_eq!(restored.workspaces[0].session_ids, vec![session]);
    assert_eq!(restored.workspace_naming[&workspace], naming);
    assert!(adapter.archived_workspaces().2.is_empty());
}

#[test]
fn project_archive_survives_reopen_and_preserves_workspaces_and_sessions() {
    use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};

    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-one");
    let WorkspaceDefinition {
        project_id: project,
        id: workspace,
        ..
    } = register_project_with_workspace(&adapter, root, "Project", None);
    let session = SessionId::new("sess-project");
    adapter.assign_session(&workspace, session.clone()).unwrap();
    let before = adapter.snapshot();
    let version = before.version.as_ref().unwrap();
    let epoch = adapter.session_membership_epoch(&session).unwrap();
    adapter
        .set_project_archived(&project, &version.generation, version.revision, true)
        .unwrap();
    drop(adapter);

    let adapter = WorkspaceRegistryAdapter::open_published(paths, "gen-one", backend_id()).unwrap();
    let archived = adapter.snapshot();
    assert!(archived.archived_projects.contains(&project));
    assert_eq!(archived.projects, before.projects);
    assert_eq!(archived.workspaces, before.workspaces);
    assert_eq!(adapter.session_membership_epoch(&session).unwrap(), epoch);
    assert_eq!(
        adapter
            .set_project_archived(&project, &version.generation, version.revision, false)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::StaleRevision
    );
    assert_eq!(
        adapter
            .allocate_placeholder_workspace(&project)
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Rejected
    );
    assert_eq!(
        adapter
            .require_active_workspace_project(&workspace, project.as_path())
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Rejected
    );
    let discovered = SessionId::new("retained-native");
    assert_eq!(
        adapter
            .bind_session_launch(&workspace, discovered.clone(), Some("pi"), "pi")
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Rejected
    );
    let native = NativeSessionIdentity::new(
        SessionId::new("native-id"),
        NativeSessionRef::file(dir.path().join("native.jsonl")),
    );
    assert_eq!(
        adapter
            .admit_native_sessions(
                &workspace,
                vec![(discovered.clone(), AgentKey::new("pi"), native.clone())]
            )
            .unwrap(),
        vec![discovered.clone()]
    );
    assert_eq!(adapter.session_binding(&discovered).unwrap().native, native);
    let retained = adapter.snapshot();
    let version = retained.version.as_ref().unwrap();
    adapter
        .set_project_archived(&project, &version.generation, version.revision, false)
        .unwrap();
    let restored = adapter.snapshot();
    assert!(restored.archived_projects.is_empty());
    assert_eq!(restored.projects, before.projects);
    assert_eq!(restored.workspaces, retained.workspaces);
    adapter
        .require_active_workspace_project(&workspace, project.as_path())
        .unwrap();
    assert_eq!(
        adapter
            .require_active_workspace_project(&workspace, &dir.path().join("another-project"))
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::StaleService
    );
}

#[test]
fn workspace_registration_and_session_assignment_are_scoped() {
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("project");
    fs::create_dir_all(&project_root).unwrap();
    let (adapter, _paths) = open(dir.path(), "gen-one");
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = adapter
        .register_project(project_root, "Project".into(), None)
        .unwrap()
    else {
        panic!("expected a registered project");
    };

    let workspace = WorkspaceId::parse("ws-main").unwrap();
    let result = adapter
        .register_workspace(WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project.id.clone(),
            checkout: None,
            name: "Main".into(),
            session_ids: vec![],
        })
        .unwrap();
    let octarium_api::commands::CommandResult::WorkspaceRegistered(key) = result else {
        panic!("expected a registered workspace");
    };
    assert_eq!(key.backend, backend_id());
    assert_eq!(key.workspace, workspace);
    assert!(adapter.registered(&workspace).is_some());

    adapter
        .assign_session(&workspace, SessionId::new("sess-1"))
        .unwrap();
    let (definition, _) = adapter.registered(&workspace).unwrap();
    assert!(definition.session_ids.contains(&SessionId::new("sess-1")));
    // Assigning the same session to the same workspace is a duplicate owner.
    assert!(
        adapter
            .assign_session(&workspace, SessionId::new("sess-1"))
            .is_err()
    );
}

#[test]
fn cloned_registry_scopes_share_committed_records_and_rejected_mutations() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (authority, paths) = open(dir.path(), "gen-shared");
    let first = authority.clone();
    let second = authority.clone();
    let octarium_api::commands::CommandResult::ProjectRegistered(project) = first
        .register_project(root, "Shared project".into(), None)
        .unwrap()
    else {
        panic!("expected original project registration result");
    };
    assert_eq!(second.snapshot().projects, authority.snapshot().projects);
    let id = WorkspaceId::parse("shared-second").unwrap();
    let definition = WorkspaceDefinition {
        id: id.clone(),
        project_id: project.id,
        checkout: None,
        name: "Second scope".into(),
        session_ids: vec![],
    };
    let result = second.register_workspace(definition.clone()).unwrap();
    assert!(matches!(result,
        octarium_api::commands::CommandResult::WorkspaceRegistered(ref key)
            if key.workspace == id && key.backend == backend_id()));
    assert_eq!(first.registered(&id).unwrap().0, definition);
    let session = SessionId::new("shared-original-session");
    first.assign_session(&id, session.clone()).unwrap();
    assert_eq!(
        second.registered(&id).unwrap().0.session_ids,
        vec![session.clone()]
    );
    let before = fs::read(paths.backend_state_path("gen-shared")).unwrap();
    assert!(second.assign_session(&id, session.clone()).is_err());
    assert_eq!(
        fs::read(paths.backend_state_path("gen-shared")).unwrap(),
        before
    );
    assert_eq!(
        authority.registered(&id).unwrap().0.session_ids,
        vec![session]
    );
    drop(authority);
    first.flush().unwrap();
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "gen-shared", backend_id()).unwrap();
    assert_eq!(reopened.registered(&id), second.registered(&id));
}

#[test]
fn concurrent_registry_scopes_keep_both_original_mutation_results() {
    let dir = tempdir().unwrap();
    let roots = [dir.path().join("project-a"), dir.path().join("project-b")];
    for root in &roots {
        fs::create_dir(root).unwrap();
    }
    let (authority, paths) = open(dir.path(), "gen-concurrent");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let workers = roots.map(|root| {
        let scope = authority.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        std::thread::spawn(move || {
            barrier.wait();
            scope.register_project(root, "Concurrent project".into(), None)
        })
    });
    let projects = workers.map(|worker| {
        let octarium_api::commands::CommandResult::ProjectRegistered(project) =
            worker.join().unwrap().unwrap()
        else {
            panic!("expected original project registration result");
        };
        project
    });
    assert_ne!(projects[0].id, projects[1].id);
    // Each thread registered only the project row; the guided page owns the
    // first workspace, so seed one per project for the durability assertions.
    for project in &projects {
        authority
            .register_workspace(WorkspaceDefinition {
                id: WorkspaceId::new(),
                project_id: project.id.clone(),
                checkout: None,
                name: "Default".into(),
                session_ids: vec![],
            })
            .unwrap();
    }
    let snapshot = authority.snapshot();
    assert_eq!(snapshot.projects.len(), 2);
    assert_eq!(snapshot.workspaces.len(), 2);
    for project in &projects {
        assert!(snapshot.projects.contains(project));
    }
    let reopened =
        WorkspaceRegistryAdapter::open_published(paths, "gen-concurrent", backend_id()).unwrap();
    let durable = reopened.snapshot();
    assert_eq!(durable.projects.len(), 2);
    assert_eq!(durable.workspaces.len(), 2);
    for project in &projects {
        assert!(durable.projects.contains(project));
    }
}

#[test]
fn open_session_helpers_persist_and_bind_is_idempotent_when_already_open() {
    use crate::persistence::BackendStateV2;

    let dir = tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    let (adapter, paths) = open(dir.path(), "gen-open-sessions");
    let workspace = register_project_with_workspace(&adapter, root, "Project", None);
    let path = paths.backend_state_path("gen-open-sessions");

    let s1 = SessionId::new("s-open-1");
    let (_, epoch1) = adapter
        .bind_session_launch(&workspace.id, s1.clone(), Some("pi"), "pi")
        .unwrap();
    let after_bind: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        adapter.open_workspace_sessions(&workspace.id).unwrap(),
        vec![s1.clone()]
    );

    // Rehydrating an already-open session must not bump revision or rewrite disk.
    let (_, epoch2) = adapter
        .bind_session_launch(&workspace.id, s1.clone(), Some("pi"), "pi")
        .unwrap();
    let after_rebind: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(epoch2, epoch1);
    assert_eq!(after_rebind.revision, after_bind.revision);

    // Explicit close clears open_sessions while preserving workspace membership.
    assert!(adapter.mark_session_closed(&workspace.id, &s1).unwrap());
    let after_close: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(
        after_close.workspaces[&workspace.id]
            .session_ids
            .contains(&s1)
    );
    assert!(
        adapter
            .open_workspace_sessions(&workspace.id)
            .unwrap()
            .is_empty()
    );
    assert!(!adapter.mark_session_closed(&workspace.id, &s1).unwrap());
    let after_close_again: BackendStateV2 =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(after_close_again.revision, after_close.revision);

    // Explicit reopen restores open_sessions; repeat is a no-op.
    assert!(adapter.mark_session_open(&workspace.id, &s1).unwrap());
    assert_eq!(
        adapter.open_workspace_sessions(&workspace.id).unwrap(),
        vec![s1.clone()]
    );
    let after_open: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(!adapter.mark_session_open(&workspace.id, &s1).unwrap());
    let after_open_again: BackendStateV2 =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(after_open_again.revision, after_open.revision);

    // Creating a session with a project agent marks it open in the same revision.
    let s2 = SessionId::new("s-open-2");
    adapter
        .bind_new_session_with_project_agent(&workspace.id, s2.clone(), "pi", "pi")
        .unwrap();
    let after_create: BackendStateV2 = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(after_create.revision, after_open.revision + 1);
    assert_eq!(
        adapter.open_workspace_sessions(&workspace.id).unwrap(),
        vec![s1, s2]
    );
}
mod session_read_cursors;

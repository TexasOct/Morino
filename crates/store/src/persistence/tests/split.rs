//! Isolated tests for S2 shard persistence, activation, and scoped file drafts.

use std::{fs, path::Path};

use octarium_api::{BackendId, DraftScope, WorkspaceKey, identity::FileKey};
use octarium_domain::{
    SessionId,
    files::{DraftAdapterError, DraftSourceState, FileDraft, LineEnding},
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceFileId, WorkspaceId},
};
use serde_json::Value;
use tempfile::tempdir;

use crate::persistence::{
    BackendState, BackendStateError, GenerationDraftStore, MigrationError, SplitStorePaths,
    initialize_generation, load_activation, read_generation, read_generation_backend_state,
    valid_generation_name, valid_workspace_reference, write_generation_backend_state,
};

fn backend_id() -> BackendId {
    BackendId::parse("local-test-backend").unwrap()
}

fn seeded_state(root: &Path, generation: &str) -> (BackendState, WorkspaceId, ProjectId) {
    let project = ProjectId::from_persisted_path(&root.canonicalize().unwrap()).unwrap();
    let workspace = WorkspaceId::parse("ws-one").unwrap();
    let mut state = BackendState::new(generation.into(), backend_id());
    state
        .register_project(ProjectMetadata {
            id: project.clone(),
            display_name: "Project".into(),
            description: Some("notes".into()),
        })
        .unwrap();
    state
        .register_workspace(WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project.clone(),
            checkout: None,
            name: "Default".into(),
            session_ids: vec![SessionId::new("sess-1")],
        })
        .unwrap();
    state.validate().unwrap();
    (state, workspace, project)
}

#[test]
fn workspace_reference_names_are_bounded_and_control_free() {
    assert!(valid_workspace_reference("Default"));
    assert!(!valid_workspace_reference(""));
    assert!(!valid_workspace_reference(" with-padding "));
    assert!(!valid_workspace_reference("line\nbreak"));
    assert!(valid_generation_name("gen-one"));
    assert!(!valid_generation_name("../escape"));
}

#[test]
fn native_bindings_are_unique_immutable_owned_and_deleted_atomically() {
    use octarium_agent_protocol::{AgentKey, NativeSessionIdentity, NativeSessionRef};

    use crate::persistence::SessionBinding;

    let dir = tempdir().unwrap();
    let (mut state, workspace, _) = seeded_state(dir.path(), "gen-bindings");
    let first = SessionId::new("sess-1");
    let second = SessionId::new("local-second");
    state.assign_session(&workspace, second.clone()).unwrap();
    state
        .mutate(|candidate| {
            candidate.session_agents.insert(first.clone(), "pi".into());
            candidate.session_agents.insert(second.clone(), "pi".into());
            Ok(())
        })
        .unwrap();
    let native = NativeSessionIdentity::new(
        SessionId::new("native-not-local"),
        NativeSessionRef::file(dir.path().join("native.jsonl")),
    );
    let binding = SessionBinding::new(
        first.clone(),
        workspace.clone(),
        AgentKey::new("pi"),
        native.clone(),
    );
    state.bind_native(binding.clone()).unwrap();
    state.bind_native(binding.clone()).unwrap();
    let before = state.clone();
    assert_eq!(
        state.bind_native(SessionBinding::new(
            second.clone(),
            workspace.clone(),
            AgentKey::new("pi"),
            native,
        )),
        Err(BackendStateError::ConflictingSessionBinding)
    );
    assert_eq!(state, before);
    state.remove_workspace(&workspace).unwrap();
    assert!(state.session_bindings.is_empty());
}

#[test]
fn initialize_generation_is_idempotent_and_refuses_different_active_or_occupied_dirs() {
    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());

    // Pre-occupy the generation directory before activation.
    fs::create_dir_all(paths.generation_dir("gen-one")).unwrap();
    fs::write(paths.generation_dir("gen-one").join("occupied"), "x").unwrap();
    assert_eq!(
        initialize_generation(&paths, "gen-one", backend_id()).unwrap_err(),
        MigrationError::AlreadyActivated("gen-one".into())
    );
    assert!(load_activation(&paths).unwrap().is_none());
    fs::remove_dir_all(paths.generation_dir("gen-one")).unwrap();

    let first = initialize_generation(&paths, "gen-one", backend_id()).unwrap();
    assert_eq!(first.generation, "gen-one");
    assert!(paths.backend_registry_path("gen-one").exists());
    assert!(paths.backend_bindings_path("gen-one").exists());
    assert!(paths.backend_naming_path("gen-one").exists());

    let activation = load_activation(&paths).unwrap().unwrap();
    assert_eq!(activation.generation, "gen-one");
    assert_eq!(activation.backend_id, backend_id());
    let reread = read_generation(&paths, &activation).unwrap();
    assert_eq!(reread.backend_state, first.backend_state);

    let repeated = initialize_generation(&paths, "gen-one", backend_id()).unwrap();
    assert_eq!(repeated.backend_state, first.backend_state);

    let original_bytes = fs::read(paths.backend_registry_path("gen-one")).unwrap();
    let error = initialize_generation(&paths, "gen-two", backend_id()).unwrap_err();
    assert_eq!(error, MigrationError::AlreadyActivated("gen-one".into()));
    assert_eq!(
        fs::read(paths.backend_registry_path("gen-one")).unwrap(),
        original_bytes
    );
    assert!(!paths.generation_dir("gen-two").exists());
}

#[test]
fn backend_state_mutation_is_validated_before_it_replaces_the_document() {
    let dir = tempdir().unwrap();
    let (mut state, workspace, project) = seeded_state(dir.path(), "gen-one");
    let before = state.clone();

    assert_eq!(
        state.remove_project(&project),
        Err(BackendStateError::ProjectHasWorkspaces)
    );
    assert_eq!(state, before);

    state.remove_workspace(&workspace).unwrap();
    assert_eq!(state.revision, before.revision + 1);
}

#[test]
fn file_draft_adapter_enforces_scoped_keys() {
    use octarium_api::files::FilesClientPersistence;

    let dir = tempdir().unwrap();
    let paths = SplitStorePaths::new(dir.path());
    let workspace = WorkspaceId::parse("ws-one").unwrap();
    let session = SessionId::new("sess-one");
    let adapter = GenerationDraftStore::new(
        paths.clone(),
        "gen-one",
        DraftScope::for_session(backend_id(), workspace.clone(), session.clone()),
    );
    let key = FileKey {
        workspace: WorkspaceKey {
            backend: backend_id(),
            workspace: workspace.clone(),
        },
        file: WorkspaceFileId::new("src/lib.rs").unwrap(),
    };
    let draft = FileDraft {
        workspace_id: workspace.clone(),
        session_id: Some(session),
        file_id: key.file.clone(),
        revision: 1,
        text: "hello".into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Dirty,
    };
    adapter.store_file(&key, draft).unwrap();
    assert_eq!(adapter.load_file(&key).unwrap().unwrap().text, "hello");

    let mut foreign = key;
    foreign.workspace.workspace = WorkspaceId::parse("ws-other").unwrap();
    assert!(matches!(
        adapter.load_file(&foreign),
        Err(DraftAdapterError::WrongWorkspace)
    ));
}

#[test]
fn s2_backend_shards_round_trip_preserve_unknown_fields_and_reject_newer_or_partial_shards() {
    let dir = tempdir().unwrap();
    let (state, _, _) = seeded_state(dir.path(), "gen-shards");
    let paths = SplitStorePaths::new(dir.path());

    write_generation_backend_state(&paths, "gen-shards", &state).unwrap();
    assert!(paths.backend_registry_path("gen-shards").is_file());
    assert!(paths.backend_bindings_path("gen-shards").is_file());
    assert!(paths.backend_naming_path("gen-shards").is_file());

    let loaded = read_generation_backend_state(&paths, "gen-shards")
        .unwrap()
        .unwrap();
    assert_eq!(loaded, state);

    let mut reg_json: Value =
        serde_json::from_slice(&fs::read(paths.backend_registry_path("gen-shards")).unwrap())
            .unwrap();
    reg_json["futureExtension"] = serde_json::json!({ "keep": true });
    let reg_decoded =
        crate::persistence::decode_registry_shard(&serde_json::to_vec_pretty(&reg_json).unwrap())
            .unwrap();
    assert_eq!(
        serde_json::to_value(&reg_decoded).unwrap()["futureExtension"],
        serde_json::json!({ "keep": true })
    );

    reg_json["version"] = serde_json::json!(99);
    let newer_bytes = serde_json::to_vec_pretty(&reg_json).unwrap();
    fs::write(paths.backend_registry_path("gen-shards"), &newer_bytes).unwrap();
    assert!(matches!(
        read_generation_backend_state(&paths, "gen-shards"),
        Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(99)
        ))
    ));
    assert_eq!(
        fs::read(paths.backend_registry_path("gen-shards")).unwrap(),
        newer_bytes
    );

    fs::remove_file(paths.backend_naming_path("gen-shards")).unwrap();
    assert!(matches!(
        read_generation_backend_state(&paths, "gen-shards"),
        Err(MigrationError::BackendValidation(_)) | Err(MigrationError::SourceUnreadable(_))
    ));
}

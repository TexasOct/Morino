use octarium_api::{BackendId, WorkspaceKey, identity::FileKey};
use octarium_domain::SessionId;
use octarium_domain::files::DraftSourceState;

use super::*;
use crate::preferences::ClientPreferenceStore;
use octarium_domain::files::LineEnding;

#[test]
fn detached_client_drafts_restore_in_the_same_scoped_namespace_and_reject_foreign_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let backend = BackendId::parse("editor-store").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let session = SessionId::new("sess-1");
    let preferences = ClientPreferenceStore::remote(
        directory.path().join("client-state-v4.json"),
        backend.clone(),
        None,
        || {
            Ok(octarium_api::snapshots::RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                projects: vec![],
                workspaces: vec![],
                workspace_naming: Default::default(),
            })
        },
    )
    .unwrap();
    let file = WorkspaceFileId::new("deleted.rs").unwrap();
    let key = FileKey {
        workspace: workspace.clone(),
        file: file.clone(),
    };
    let draft = FileDraft {
        workspace_id: workspace.workspace.clone(),
        session_id: Some(session.clone()),
        file_id: file,
        revision: 7,
        text: "retained 中文".into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::CrLf,
        source_state: DraftSourceState::Deleted,
    };
    let adapter = preferences.file_drafts(DraftScope::for_session(
        backend.clone(),
        workspace.workspace.clone(),
        session.clone(),
    ));
    adapter.store_file(&key, draft).unwrap();
    let fresh_adapter = preferences.file_drafts(DraftScope::for_session(
        backend.clone(),
        workspace.workspace.clone(),
        session.clone(),
    ));
    let (restored, warnings) = fresh_adapter.load_workspace(&workspace).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].text, "retained 中文");
    assert_eq!(restored[0].session_id.as_ref(), Some(&session));
    // A second session in the same workspace is isolated from the first session.
    let other_session = preferences.file_drafts(DraftScope::for_session(
        backend,
        workspace.workspace.clone(),
        SessionId::new("sess-2"),
    ));
    assert!(other_session.load_file(&key).unwrap().is_none());

    let mut foreign = workspace;
    foreign.workspace = WorkspaceId::new();
    assert!(matches!(
        fresh_adapter.load_workspace(&foreign),
        Err(DraftAdapterError::WrongWorkspace)
    ));
    fresh_adapter.remove_file(&key, 6).unwrap();
    assert!(fresh_adapter.load_file(&key).unwrap().is_some());
    fresh_adapter.remove_file(&key, 7).unwrap();
    assert!(fresh_adapter.load_file(&key).unwrap().is_none());
}

#[test]
fn workspace_owned_draft_survives_a_fresh_editor_with_a_session() {
    let directory = tempfile::tempdir().unwrap();
    let backend = BackendId::parse("editor-store").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let key = FileKey {
        workspace: workspace.clone(),
        file: WorkspaceFileId::new("draft.rs").unwrap(),
    };
    let workspace_store = |workspace: &WorkspaceKey| {
        GenerationDraftStore::new(
            SplitStorePaths::new(directory.path()),
            "gen-1",
            DraftScope::new(workspace.backend.clone(), workspace.workspace.clone()),
        )
    };
    let adapter = workspace_store(&workspace);
    let mut draft = FileDraft {
        workspace_id: workspace.workspace.clone(),
        session_id: None,
        file_id: key.file.clone(),
        revision: 7,
        text: "unsaved".into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Dirty,
    };
    assert_eq!(adapter.store_file(&key, draft.clone()).unwrap(), 7);
    assert_eq!(
        workspace_store(&workspace)
            .load_file(&key)
            .unwrap()
            .unwrap()
            .text,
        "unsaved"
    );

    let foreign = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    assert!(
        workspace_store(&foreign)
            .load_workspace(&foreign)
            .unwrap()
            .0
            .is_empty()
    );
    assert!(matches!(
        workspace_store(&foreign).load_file(&key),
        Err(DraftAdapterError::WrongWorkspace)
    ));

    let session = SessionId::new("first-session");
    let reopened = GenerationDraftStore::new(
        SplitStorePaths::new(directory.path()),
        "gen-1",
        DraftScope::for_session(backend, workspace.workspace.clone(), session.clone()),
    );
    let (restored, warnings) = reopened.load_workspace(&workspace).unwrap();
    assert!(warnings.is_empty());
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].text, "unsaved");
    assert_eq!(restored[0].session_id, None);
    assert_eq!(reopened.load_file(&key).unwrap().unwrap().revision, 7);

    // The editor supplies its captured session when writing a recovered file;
    // that must not move the existing draft out of the workspace lane.
    draft.session_id = Some(session);
    draft.revision = 8;
    draft.text = "continued after first session".into();
    reopened.store_file(&key, draft).unwrap();
    reopened.remove_file(&key, 7).unwrap();
    let saved = adapter.load_file(&key).unwrap().unwrap();
    assert_eq!(saved.text, "continued after first session");
    assert_eq!(saved.session_id, None);
    reopened.remove_file(&key, 8).unwrap();
    assert!(adapter.load_file(&key).unwrap().is_none());
    assert!(reopened.load_file(&key).unwrap().is_none());
}

#[test]
fn legacy_workspace_drafts_migrate_to_active_session_or_stay_read_only_without_session() {
    let directory = tempfile::tempdir().unwrap();
    let paths = SplitStorePaths::new(directory.path());
    let backend = BackendId::parse("editor-store").unwrap();
    let workspace = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let file = WorkspaceFileId::new("legacy.rs").unwrap();
    let key = FileKey {
        workspace: workspace.clone(),
        file: file.clone(),
    };
    let legacy_draft = FileDraft {
        workspace_id: workspace.workspace.clone(),
        session_id: None,
        file_id: file.clone(),
        revision: 3,
        text: "legacy unsaved".into(),
        baseline_text: None,
        baseline_fingerprint: None,
        line_ending: LineEnding::Lf,
        source_state: DraftSourceState::Dirty,
    };

    // Write a legacy workspace-scoped record directly into `<workspace>/drafts.redb`.
    let legacy_adapter = GenerationDraftStore::new(
        paths.clone(),
        "gen-legacy",
        DraftScope::new(backend.clone(), workspace.workspace.clone()),
    );
    legacy_adapter.import_draft(&legacy_draft).unwrap();

    // Unattributed legacy rows still surface a read-only diagnostic. Store
    // and retirement for the same path change only the new workspace lane.
    let (read_only, warnings) = legacy_adapter.load_workspace(&workspace).unwrap();
    assert_eq!(read_only.len(), 1);
    assert_eq!(read_only[0].text, "legacy unsaved");
    assert!(warnings.iter().any(|w| w.contains("read-only")));
    let current = FileDraft {
        text: "new workspace edit".into(),
        revision: 4,
        ..legacy_draft
    };
    legacy_adapter.store_file(&key, current).unwrap();
    assert_eq!(
        legacy_adapter.load_file(&key).unwrap().unwrap().text,
        "new workspace edit"
    );
    legacy_adapter.remove_file(&key, 4).unwrap();
    assert_eq!(
        legacy_adapter.load_file(&key).unwrap().unwrap().text,
        "legacy unsaved"
    );

    // Binding a session attributes the legacy workspace drafts once, preserving legacy intact.
    let sess_1 = SessionId::new("sess-1");
    let s1_adapter = GenerationDraftStore::new(
        paths.clone(),
        "gen-legacy",
        DraftScope::for_session(backend.clone(), workspace.workspace.clone(), sess_1.clone()),
    );
    let (migrated, mig_warnings) = s1_adapter.load_workspace(&workspace).unwrap();
    assert!(mig_warnings.is_empty());
    assert_eq!(migrated.len(), 1);
    assert_eq!(migrated[0].text, "legacy unsaved");
    assert_eq!(migrated[0].session_id.as_ref(), Some(&sess_1));

    // A later second session does not re-claim already migrated legacy drafts.
    let s2_adapter = GenerationDraftStore::new(
        paths,
        "gen-legacy",
        DraftScope::for_session(
            backend,
            workspace.workspace.clone(),
            SessionId::new("sess-2"),
        ),
    );
    let (s2_loaded, _) = s2_adapter.load_workspace(&workspace).unwrap();
    assert!(s2_loaded.is_empty());
}

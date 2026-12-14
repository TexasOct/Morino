use std::sync::{Arc, Mutex};

use octarium_api::{BackendId, snapshots::RegistrySnapshot};
use octarium_domain::{
    SessionId,
    settings::appearance::{AppearancePreference, ThemePreset},
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};

use super::{
    super::{ClientPreferences, ClientStateUpdate},
    *,
};

mod file_tree;

fn backend() -> BackendId {
    BackendId::parse("detached-test").unwrap()
}
fn registry(root: &std::path::Path) -> RegistrySnapshot {
    let project = ProjectMetadata {
        id: ProjectId::from_persisted_path(root).unwrap(),
        display_name: "Daemon project".into(),
        description: None,
    };
    let workspace = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project.id.clone(),
        checkout: None,
        name: "Workspace".into(),
        session_ids: vec![SessionId::new("admitted")],
    };
    RegistrySnapshot {
        version: None,
        archived_projects: Default::default(),
        host_name: None,
        workspace_naming: std::collections::HashMap::from([(
            workspace.id.clone(),
            octarium_domain::workspace::WorkspaceNaming::user(),
        )]),
        workspaces: vec![workspace],
        projects: vec![project],
    }
}

#[test]
fn local_document_read_rejects_invalid_input_without_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let good = ClientStateV4::new(CLIENT_GENERATION.into(), backend());
    let mut cases = vec![b"corrupt".to_vec()];
    let mut future = good.clone();
    future.version += 1;
    cases.push(serde_json::to_vec(&future).unwrap());
    let mut foreign = good.clone();
    foreign.generation = "foreign-generation".into();
    cases.push(serde_json::to_vec(&foreign).unwrap());
    let mut invalid = good.clone();
    invalid.locale_override = Some("bad\nlocale".into());
    cases.push(serde_json::to_vec(&invalid).unwrap());
    let mut invalid = good.clone();
    invalid.fonts.unified = Some("bad\nfont".into());
    cases.push(serde_json::to_vec(&invalid).unwrap());
    let mut invalid = good.clone();
    invalid.syntax_themes.dark = Some("bad\ntheme".into());
    cases.push(serde_json::to_vec(&invalid).unwrap());
    let mut invalid = serde_json::to_value(&good).unwrap();
    invalid["materials"]["intensity"] = serde_json::json!(101);
    cases.push(serde_json::to_vec(&invalid).unwrap());
    cases.push(vec![b' '; crate::MAX_METADATA_BYTES + 1]);
    for bytes in cases {
        std::fs::write(&path, &bytes).unwrap();
        assert!(ClientPreferenceStore::read_local_document(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn local_projection_never_admits_unregistered_backend_references() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let mut document = ClientStateV4::new(CLIENT_GENERATION.into(), backend());
    document.appearance = AppearancePreference::Dark;
    document.active_workspace = Some(octarium_api::WorkspaceKey {
        backend: backend(),
        workspace: WorkspaceId::new(),
    });
    let bytes = serde_json::to_vec(&document).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(
        ClientPreferenceStore::read_local_document(&path).unwrap(),
        Some(document)
    );
    assert!(
        ClientPreferenceStore::remote(&path, backend(), None, || Ok(RegistrySnapshot {
            projects: vec![],
            workspaces: vec![],
            ..RegistrySnapshot::default()
        }))
        .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn project_removal_does_not_block_saving_detached_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let removed = registry(dir.path());
    let surviving_root = dir.path().join("surviving");
    std::fs::create_dir(&surviving_root).unwrap();
    let surviving = registry(&surviving_root);
    let mut both = surviving.clone();
    both.projects.extend(removed.projects.clone());
    both.workspaces.extend(removed.workspaces.clone());
    both.workspaces[1].session_ids.clear();
    let current = Arc::new(Mutex::new(both));
    let read = {
        let current = current.clone();
        move || Ok(current.lock().unwrap().clone())
    };
    let removed_key = octarium_api::WorkspaceKey {
        backend: backend(),
        workspace: removed.workspaces[0].id.clone(),
    };
    let surviving_key = octarium_api::WorkspaceKey {
        backend: backend(),
        workspace: surviving.workspaces[0].id.clone(),
    };
    let mut document = ClientStateV4::new(CLIENT_GENERATION.into(), backend());
    document.active_workspace = Some(removed_key.clone());
    document.backends[0].project_order = vec![
        removed.projects[0].id.clone(),
        surviving.projects[0].id.clone(),
    ];
    document.backends[0].workspace_order = vec![
        removed_key.workspace.clone(),
        surviving_key.workspace.clone(),
    ];
    let store = ClientPreferenceStore::remote_with_full_registry(
        &path,
        backend(),
        Some(document),
        read.clone(),
    )
    .unwrap();
    *current.lock().unwrap() = surviving.clone();

    let stale = std::fs::read(&path).unwrap();
    let rejected = store.apply_update(&ClientStateUpdate {
        active_workspace: Some(removed_key),
        ..Default::default()
    });
    assert!(matches!(
        rejected,
        Err(ClientPreferenceError::Client(
            crate::state::ClientStateError::UnknownActiveWorkspace
        ))
    ));
    assert_eq!(std::fs::read(&path).unwrap(), stale);

    let mut writer = crate::coordinator::ClientPreferenceCoordinator::new(store);
    writer
        .schedule_active_workspace(surviving_key.clone())
        .unwrap();
    writer.flush(std::time::Duration::from_secs(2)).unwrap();
    let saved = ClientPreferenceStore::read_local_document(&path)
        .unwrap()
        .unwrap();
    assert_eq!(saved.active_workspace, Some(surviving_key.clone()));
    assert_eq!(
        saved.backends[0].project_order,
        [surviving.projects[0].id.clone()]
    );
    assert_eq!(saved.backends[0].workspace_order, [surviving_key.workspace]);

    // The same stale file can also be left by a previous process.
    drop(writer);
    std::fs::write(&path, stale).unwrap();
    let reopened =
        ClientPreferenceStore::remote_with_full_registry(&path, backend(), None, read).unwrap();
    let repaired = reopened.load_document().unwrap();
    assert!(repaired.active_workspace.is_none());
    assert_eq!(repaired.backends, saved.backends);
    assert_eq!(
        ClientPreferenceStore::read_local_document(&path).unwrap(),
        Some(repaired)
    );
}

#[test]
fn detached_preferences_and_layout_do_not_open_or_write_backend_storage() {
    let dir = tempfile::tempdir().unwrap();
    let daemon_path = dir.path().join("backend-state-v1.json");
    std::fs::write(&daemon_path, b"not a client-readable backend document").unwrap();
    // This root deliberately does not exist. Layout validation must not open
    // the workspace filesystem in the client process.
    let rows = registry(&dir.path().join("daemon-only-project"));
    let row = rows.workspaces[0].clone();
    let path = dir.path().join("client").join("state.json");
    let source = rows.clone();
    let store =
        ClientPreferenceStore::remote(&path, backend(), None, move || Ok(source.clone())).unwrap();
    let preference = ClientPreferences::new(
        AppearancePreference::Dark,
        ThemePreset::Amber,
        Some("en-US".into()),
    );
    store.apply(&preference).unwrap();
    let snapshot =
        crate::dock::WorkspaceSnapshot::for_workspace(row.id.clone(), row.project_id.as_path());
    let mut update = ClientStateUpdate::default();
    update.snapshots.insert(
        row.id.clone(),
        (snapshot.clone(), row.session_ids.clone(), None),
    );
    store.apply_update(&update).unwrap();
    let actual = store.load_document().unwrap();
    assert_eq!(actual.appearance, preference.appearance);
    assert_eq!(actual.backends[0].snapshots[&row.id], snapshot);
    assert_eq!(
        std::fs::read(&daemon_path).unwrap(),
        b"not a client-readable backend document"
    );
    assert!(!dir.path().join("activation-v1.json").exists());
    assert!(!dir.path().join("generations").exists());
    let retained = rows.clone();
    let reopened =
        ClientPreferenceStore::remote(&path, backend(), None, move || Ok(retained.clone()))
            .unwrap();
    assert_eq!(reopened.load_document().unwrap(), actual);
}

#[test]
fn detached_snapshot_cannot_admit_session_membership() {
    let dir = tempfile::tempdir().unwrap();
    let rows = registry(dir.path());
    let row = rows.workspaces[0].clone();
    let store =
        ClientPreferenceStore::remote(dir.path().join("client.json"), backend(), None, move || {
            Ok(rows.clone())
        })
        .unwrap();
    let before = std::fs::read(store.client_state_path()).unwrap();
    let mut update = ClientStateUpdate::default();
    update.snapshots.insert(
        row.id.clone(),
        (
            crate::dock::WorkspaceSnapshot::for_workspace(row.id, row.project_id.as_path()),
            vec![SessionId::new("unadmitted")],
            None,
        ),
    );
    let error = store.apply_update(&update).unwrap_err();
    assert!(
        error.to_string().contains("must be admitted by the daemon"),
        "{error}"
    );
    assert_eq!(std::fs::read(store.client_state_path()).unwrap(), before);
}

#[test]
fn detached_registry_failure_preserves_the_client_document() {
    let dir = tempfile::tempdir().unwrap();
    let online = Arc::new(Mutex::new(true));
    let state = online.clone();
    let store =
        ClientPreferenceStore::remote(dir.path().join("client.json"), backend(), None, move || {
            if *state.lock().unwrap() {
                Ok(RegistrySnapshot::default())
            } else {
                Err("daemon disconnected".into())
            }
        })
        .unwrap();
    let before = std::fs::read(store.client_state_path()).unwrap();
    *online.lock().unwrap() = false;
    assert!(
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Light,
                ThemePreset::Amber,
                None
            ))
            .is_err()
    );
    assert_eq!(std::fs::read(store.client_state_path()).unwrap(), before);
}

#[test]
fn detached_corrupt_document_is_not_replaced_with_defaults_or_migration_seed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client.json");
    std::fs::write(&path, b"corrupt client preferences").unwrap();
    assert!(
        ClientPreferenceStore::remote(
            &path,
            backend(),
            Some(ClientStateV4::new("seed".into(), backend())),
            || Ok(RegistrySnapshot::default())
        )
        .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt client preferences");
}

#[test]
fn detached_language_preferences_resolve_and_revalidate_only_at_the_daemon() {
    use octarium_domain::workspace::WorkspaceFileId;
    let directory = tempfile::tempdir().unwrap();
    let rows = registry(&directory.path().join("not-mounted-in-client"));
    let workspace = rows.workspaces[0].id.clone();
    let row_workspace = workspace.clone();
    let online = Arc::new(Mutex::new(true));
    let resolver_online = online.clone();
    let store = ClientPreferenceStore::remote(
        directory.path().join("client.json"),
        backend(),
        None,
        move || Ok(rows.clone()),
    )
    .unwrap()
    .with_file_identity(move |workspace, candidate| {
        assert_eq!(workspace, &row_workspace);
        if !*resolver_online.lock().unwrap() {
            return Err("daemon unavailable".into());
        }
        assert_eq!(candidate, &WorkspaceFileId::new("remote.txt").unwrap());
        Ok(candidate.clone())
    });
    let patch = store
        .remote_file_language_patch(&workspace, "remote.txt", Some("rust".into()))
        .unwrap();
    store.apply_file_language_patch(patch.clone()).unwrap();
    assert!(!directory.path().join("not-mounted-in-client").exists());
    let before = std::fs::read(store.client_state_path()).unwrap();
    *online.lock().unwrap() = false;
    assert!(store.apply_file_language_patch(patch).is_err());
    assert_eq!(std::fs::read(store.client_state_path()).unwrap(), before);
    assert!(
        store
            .remote_file_language_patch(&workspace, "../escape", None)
            .is_err()
    );
}

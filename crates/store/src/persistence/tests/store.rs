use super::*;

#[test]
fn version_three_round_trips_without_runtime_or_unsaved_state() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let mut state = state_for(directory.path());
    state.locale_override = Some("en-US".into());

    store.save(&state).unwrap();
    assert_eq!(store.load().unwrap(), state);
    let encoded = fs::read_to_string(path).unwrap();
    for forbidden in [
        "unsaved",
        "undo",
        "runtimeState",
        "request",
        "draft",
        "error",
    ] {
        assert!(
            !encoded.contains(forbidden),
            "serialized forbidden field {forbidden}"
        );
    }
    assert!(!directory.path().join("session.jsonl").exists());
}

#[cfg(unix)]
#[test]
fn existing_temporary_symlink_is_not_followed_or_removed() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().unwrap();
    let destination = directory.path().join("metadata.json");
    let outside = directory.path().join("outside.txt");
    let collision = directory.path().join("collision.tmp");
    let replacement = directory.path().join("replacement.tmp");
    fs::write(&outside, "leave intact").unwrap();
    symlink(&outside, &collision).unwrap();
    let mut candidates = [collision.clone(), replacement.clone()].into_iter();

    super::super::base::atomic::write_atomic_with_names(&destination, b"new metadata", || {
        candidates.next().unwrap()
    })
    .unwrap();

    assert_eq!(fs::read_to_string(&outside).unwrap(), "leave intact");
    assert!(
        fs::symlink_metadata(&collision)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&destination).unwrap(), "new metadata");
    assert!(!replacement.exists());
}

#[test]
fn legacy_corrupt_and_unsupported_files_recover_without_selecting_a_workspace() {
    for (contents, expected) in [
        (r#"{"version":1,"workspaces":{}}"#, RecoveryKind::Legacy),
        (r#"{"version":2,"workspaces":{}}"#, RecoveryKind::Legacy),
        ("not json", RecoveryKind::Corrupt),
        (r#"{"version":99}"#, RecoveryKind::Unsupported),
    ] {
        let directory = tempdir().unwrap();
        let path = directory.path().join("metadata.json");
        let resolver = FakeResolver::new(directory.path());
        fs::write(&path, contents).unwrap();

        let loaded = UiMetadataStore::new(&path).load_workspace_or_recover(&resolver);

        let diagnostic = loaded.diagnostic.unwrap();
        assert_eq!(loaded.metadata, UiStateV3::default());
        assert!(loaded.metadata_changed);
        assert_eq!(loaded.metadata.active_workspace, None);
        assert!(loaded.metadata.workspaces.is_empty());
        assert_eq!(diagnostic.kind, expected);
        assert!(diagnostic.quarantined_path.unwrap().exists());
        assert!(!path.exists());
    }
}

#[test]
fn oversized_metadata_recovers_without_selecting_a_workspace() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let resolver = FakeResolver::new(directory.path());
    fs::write(&path, vec![b' '; MAX_METADATA_BYTES + 1]).unwrap();

    let loaded = UiMetadataStore::new(&path).load_workspace_or_recover(&resolver);

    assert_eq!(loaded.metadata, UiStateV3::default());
    assert!(loaded.metadata_changed);
    assert_eq!(loaded.metadata.active_workspace, None);
    assert!(loaded.metadata.workspaces.is_empty());
    assert_eq!(loaded.diagnostic.unwrap().kind, RecoveryKind::Corrupt);
    assert!(!path.exists());
}

/// A quarantine that preserved the original document must leave writes
/// enabled, otherwise the recovered default could never be persisted and
/// the shell would keep reporting a save failure for every later change.
#[test]
fn successful_quarantine_keeps_writes_enabled_for_the_recovered_default() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    fs::write(&path, r#"{"version":1,"workspaces":{}}"#).unwrap();
    let store = UiMetadataStore::new(&path);

    let (metadata, diagnostic) = store.load_or_recover();

    assert_eq!(metadata, UiStateV3::default());
    let diagnostic = diagnostic.unwrap();
    assert_eq!(diagnostic.kind, RecoveryKind::Legacy);
    assert!(diagnostic.quarantined_path.unwrap().exists());
    assert!(!path.exists());

    // The worker holds a clone, so the permission flag must travel with it.
    store
        .clone()
        .save(&UiStateV3::default())
        .expect("a successful quarantine must not disable writes");
    assert_eq!(
        UiMetadataStore::new(&path).load().unwrap(),
        UiStateV3::default()
    );
}

/// A quarantine that could not preserve the original document must refuse
/// every later write, so a corrupt file is never silently replaced.
#[cfg(unix)]
#[test]
fn failed_quarantine_disables_writes_and_keeps_the_original_document() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let original = r#"{"version":1,"workspaces":{}}"#;
    fs::write(&path, original).unwrap();
    let mut permissions = fs::metadata(directory.path()).unwrap().permissions();
    permissions.set_mode(0o500);
    fs::set_permissions(directory.path(), permissions).unwrap();
    if fs::write(directory.path().join("probe"), b"x").is_ok() {
        // The host cannot enforce the restriction (for example, a root test
        // user), so the failing rename cannot be produced here.
        let mut permissions = fs::metadata(directory.path()).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(directory.path(), permissions).unwrap();
        return;
    }

    let store = UiMetadataStore::new(&path);
    let (metadata, diagnostic) = store.load_or_recover();

    assert_eq!(metadata, UiStateV3::default());
    let diagnostic = diagnostic.unwrap();
    assert!(diagnostic.quarantined_path.is_none());
    assert!(
        diagnostic.message.contains("writes are disabled"),
        "unexpected diagnostic: {}",
        diagnostic.message
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let error = store
        .clone()
        .save(&UiStateV3::default())
        .expect_err("writes must stay disabled after a failed quarantine");
    assert!(
        error.to_string().contains("writes are disabled"),
        "unexpected error: {error}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    // Restore write access so the temporary directory can still be removed.
    let mut permissions = fs::metadata(directory.path()).unwrap().permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(directory.path(), permissions).unwrap();
}

#[test]
fn invalid_restored_paths_quarantine_and_reset_to_no_workspace() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let mut state = state_for(directory.path());
    let resolver = FakeResolver::for_state(&state);
    state.appearance = AppearancePreference::Dark;
    state.theme_preset = ThemePreset::Rose;
    state.locale_override = Some("en-US".into());
    state
        .snapshots
        .get_mut(&resolver.workspace_identity().unwrap())
        .unwrap()
        .expanded_paths
        .push(WorkspaceFileId::new("escape/missing").unwrap());
    store.save(&state).unwrap();
    let original = fs::read(&path).unwrap();

    let loaded = store.load_workspace_or_recover(&resolver);

    assert!(loaded.metadata_changed);
    assert_eq!(loaded.metadata.appearance, AppearancePreference::System);
    assert_eq!(loaded.metadata.theme_preset, ThemePreset::Blue);
    assert_eq!(loaded.metadata.locale_override, None);
    assert_eq!(loaded.metadata.active_workspace, None);
    assert!(loaded.metadata.workspaces.is_empty());
    let diagnostic = loaded.diagnostic.unwrap();
    assert_eq!(diagnostic.kind, RecoveryKind::InvalidRestore);
    assert_eq!(
        fs::read(diagnostic.quarantined_path.unwrap()).unwrap(),
        original
    );
    assert!(!path.exists());
}

#[test]
fn valid_none_selection_survives_load_without_implicit_mounting() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let resolver = FakeResolver::new(directory.path());
    let mut state = UiStateV3 {
        appearance: AppearancePreference::Dark,
        theme_preset: ThemePreset::Rose,
        locale_override: Some("en-US".into()),
        ..UiStateV3::default()
    };
    let workspace_id = add_workspace(&mut state, directory.path());
    assert_eq!(state.active_workspace, None);
    store.save(&state).unwrap();

    let loaded = store.load_workspace_or_recover(&resolver);

    assert!(loaded.diagnostic.is_none());
    assert!(!loaded.metadata_changed);
    assert_eq!(loaded.metadata, state);
    assert_eq!(loaded.metadata.active_workspace, None);
    assert_eq!(loaded.metadata.workspaces.len(), 1);
    assert!(loaded.metadata.workspaces.contains_key(&workspace_id));
}

#[test]
fn valid_none_selection_does_not_materialize_the_process_directory() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let resolver = FakeResolver::new(directory.path());
    store.save(&UiStateV3::default()).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("\"activeWorkspace\": null")
    );

    let loaded = store.load_workspace_or_recover(&resolver);

    assert!(loaded.diagnostic.is_none());
    assert!(!loaded.metadata_changed);
    assert_eq!(loaded.metadata.active_workspace, None);
    assert!(loaded.metadata.workspaces.is_empty());
    let entries: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, vec![std::ffi::OsString::from("metadata.json")]);
}

#[test]
fn transactional_restore_skips_the_factory_for_none() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    store.save(&UiStateV3::default()).unwrap();

    let outcome = store.load_workspace_with(|_, _| -> Result<FakeResolver, String> {
        panic!("an unselected document must not construct a resolver")
    });

    assert!(matches!(
        outcome.selected,
        SelectedWorkspaceRestore::Unselected
    ));
    assert_eq!(outcome.load.metadata, UiStateV3::default());
    assert!(outcome.load.diagnostic.is_none());
    assert!(!outcome.load.metadata_changed);
}

#[test]
fn transactional_restore_constructs_and_validates_selected_b_not_startup_a() {
    let directory = tempdir().unwrap();
    let root_a = directory.path().join("a");
    let root_b = directory.path().join("b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let mut state = UiStateV3::default();
    let workspace_a = add_workspace(&mut state, &root_a);
    let workspace_b = add_workspace(&mut state, &root_b);
    state.active_workspace = Some(workspace_b.clone());
    store.save(&state).unwrap();
    let calls = Rc::new(Cell::new(0));

    let outcome = store.load_workspace_with({
        let calls = calls.clone();
        let workspace_a = workspace_a.clone();
        let selected_b = workspace_b.clone();
        let root_b = root_b.clone();
        move |workset, project| -> Result<FakeResolver, String> {
            let requested = &workset.id;
            assert_eq!(project.id.as_path(), root_b.canonicalize().unwrap());
            calls.set(calls.get() + 1);
            assert_eq!(requested, &selected_b);
            assert_ne!(requested, &workspace_a, "startup A must not be selected");
            Ok(FakeResolver::for_workspace(&root_b, requested.clone()))
        }
    });

    assert_eq!(calls.get(), 1);
    let SelectedWorkspaceRestore::Restored { resolver, snapshot } = outcome.selected else {
        panic!("selected workspace B should restore");
    };
    assert_eq!(resolver.workspace_identity().unwrap(), workspace_b);
    assert_eq!(snapshot.snapshot().workspace_id, workspace_b);
    assert_eq!(outcome.load.metadata, state);
    assert!(outcome.load.diagnostic.is_none());
    assert!(path.exists());
}

#[test]
fn mismatched_resolver_is_explicit_and_does_not_validate_startup_a() {
    let directory = tempdir().unwrap();
    let root_a = directory.path().join("a");
    let root_b = directory.path().join("b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let mut state = UiStateV3::default();
    let workspace_a = add_workspace(&mut state, &root_a);
    let workspace_b = add_workspace(&mut state, &root_b);
    state
        .snapshots
        .get_mut(&workspace_a)
        .unwrap()
        .expanded_paths
        .push(WorkspaceFileId::new("escape/missing").unwrap());
    state.active_workspace = Some(workspace_b.clone());
    store.save(&state).unwrap();

    let outcome = store.load_workspace_with(|workset, _| {
        let requested = &workset.id;
        assert_eq!(requested, &workspace_b);
        Ok::<_, String>(FakeResolver::for_workspace(&root_a, workspace_a.clone()))
    });

    assert!(matches!(
        outcome.selected,
        SelectedWorkspaceRestore::ResolverMismatch {
            selected_workspace,
            resolver_workspace,
        } if selected_workspace == workspace_b && resolver_workspace == workspace_a
    ));
    assert_eq!(outcome.load.metadata, state);
    assert!(outcome.load.diagnostic.is_none());
    assert!(!outcome.load.metadata_changed);
    assert!(
        path.exists(),
        "resolver mismatch must not quarantine metadata"
    );
}

#[test]
fn unavailable_selected_b_remains_structurally_loaded_without_fallback() {
    let directory = tempdir().unwrap();
    let root_b = directory.path().join("b");
    fs::create_dir_all(&root_b).unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let state = state_for(&root_b);
    let workspace_b = state.active_workspace.clone().unwrap();
    store.save(&state).unwrap();
    fs::remove_dir(&root_b).unwrap();

    let outcome = store.load_workspace_with(|workset, _| -> Result<FakeResolver, String> {
        let requested = &workset.id;
        assert_eq!(requested, &workspace_b);
        Err("root is temporarily unavailable".into())
    });

    assert!(matches!(
        outcome.selected,
        SelectedWorkspaceRestore::Unavailable {
            workspace_id,
            ref error,
        } if workspace_id == workspace_b && error == "root is temporarily unavailable"
    ));
    assert_eq!(outcome.load.metadata, state);
    assert!(outcome.load.diagnostic.is_none());
    assert!(!outcome.load.metadata_changed);
    assert!(path.exists(), "an unavailable root must not be quarantined");
}

#[test]
fn invalid_available_selected_b_quarantines_the_whole_document() {
    let directory = tempdir().unwrap();
    let root_a = directory.path().join("a");
    let root_b = directory.path().join("b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let mut state = UiStateV3::default();
    add_workspace(&mut state, &root_a);
    let workspace_b = add_workspace(&mut state, &root_b);
    state.active_workspace = Some(workspace_b.clone());
    state
        .snapshots
        .get_mut(&workspace_b)
        .unwrap()
        .expanded_paths
        .push(WorkspaceFileId::new("escape/missing").unwrap());
    store.save(&state).unwrap();
    let original = fs::read(&path).unwrap();

    let outcome = store.load_workspace_with(|workset, _| {
        let requested = &workset.id;
        assert_eq!(requested, &workspace_b);
        Ok::<_, String>(FakeResolver::for_workspace(&root_b, workspace_b.clone()))
    });

    assert!(matches!(
        outcome.selected,
        SelectedWorkspaceRestore::InvalidRestore
    ));
    assert_eq!(outcome.load.metadata, UiStateV3::default());
    assert!(outcome.load.metadata_changed);
    let diagnostic = outcome.load.diagnostic.unwrap();
    assert_eq!(diagnostic.kind, RecoveryKind::InvalidRestore);
    assert_eq!(
        fs::read(diagnostic.quarantined_path.unwrap()).unwrap(),
        original
    );
    assert!(!path.exists());
}

#[test]
fn selected_workspace_restore_preserves_layout_and_selection() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("metadata.json");
    let store = UiMetadataStore::new(&path);
    let state = laid_out_state_for(directory.path());
    let resolver = FakeResolver::for_state(&state);
    store.save(&state).unwrap();

    let loaded = store.load_workspace_or_recover(&resolver);

    assert!(loaded.diagnostic.is_none());
    assert!(!loaded.metadata_changed);
    assert_eq!(loaded.metadata, state);
    let workspace_id = resolver.workspace_identity().unwrap();
    assert_eq!(loaded.metadata.active_workspace, Some(workspace_id.clone()));
    let snapshot = loaded.metadata.snapshots.get(&workspace_id).unwrap();
    assert_eq!(snapshot.navigator_mode, NavigatorMode::Files);
    assert_eq!(snapshot.navigator_width, 360.0);
    assert!(!snapshot.navigator_visible);
    assert_eq!(
        snapshot.expanded_paths,
        vec![WorkspaceFileId::new("src").unwrap()]
    );
    let validated =
        WorkspaceSnapshotAdapter::validate_for_restore(snapshot, &resolver, |_| true).unwrap();
    assert_eq!(validated.tabs().len(), 2);
    let PanelSnapshotInfo::Tabs { active_index } =
        &validated.snapshot().dock.center.children[0].info
    else {
        panic!("expected a restored tab group");
    };
    assert_eq!(*active_index, 1);
}

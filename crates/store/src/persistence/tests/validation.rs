use octarium_domain::workspace::WorkspaceId;

use super::*;

#[test]
fn same_project_worksets_keep_independent_snapshots_and_closed_session_owners() {
    let directory = tempdir().unwrap();
    let project_id = ProjectId::from_canonical_root(directory.path()).unwrap();
    let mut state = UiStateV3::default();
    let first = add_workspace(&mut state, directory.path());
    let second = state
        .create_workspace(&project_id, "Review".into())
        .unwrap();
    let session = SessionId::new("one-owner");
    state.assign_session(&first, session.clone()).unwrap();
    assert_eq!(state.session_owner(&session), Some(&first));
    assert_eq!(state.snapshots[&first].dock, state.snapshots[&second].dock);
    let mut open_snapshot = state.snapshots[&first].clone();
    open_snapshot.dock.center.children = vec![PanelSnapshot {
        panel_name: TAB_PANEL_NAME.into(),
        children: vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
            session.clone(),
        ))],
        info: PanelSnapshotInfo::Tabs { active_index: 0 },
    }];
    open_snapshot.dock.center.info = PanelSnapshotInfo::Stack {
        sizes: vec![400.0],
        axis: 0,
    };
    state.update_snapshot(open_snapshot.clone()).unwrap();
    open_snapshot.dock = octarium_client_store::dock::empty_dock_state();
    state.update_snapshot(open_snapshot).unwrap();
    assert_eq!(state.session_owner(&session), Some(&first));
    let mut second_snapshot = state.snapshots[&second].clone();
    second_snapshot.files_panel_visible = true;
    second_snapshot.files_panel_width = 410.0;
    second_snapshot.expanded_paths = vec![WorkspaceFileId::new("src").unwrap()];
    state.update_snapshot(second_snapshot).unwrap();
    assert!(!state.snapshots[&first].files_panel_visible);
    assert!(state.snapshots[&first].expanded_paths.is_empty());
    assert_eq!(state.snapshots[&second].files_panel_width, 410.0);
    assert_eq!(
        state.assign_session(&second, session.clone()),
        Err(MetadataValidationError::DuplicateSessionOwner)
    );

    let store = UiMetadataStore::new(directory.path().join("state.json"));
    store.save(&state).unwrap();
    let restored = store.load().unwrap();
    assert_eq!(restored, state);
    assert_eq!(restored.session_owner(&session), Some(&first));
    assert!(
        restored.snapshots[&first].dock.center.children.is_empty(),
        "closed tab cannot release session ownership"
    );
}

#[test]
fn mutation_failure_is_atomic_and_foreign_session_tabs_are_rejected() {
    let directory = tempdir().unwrap();
    let mut state = state_for(directory.path());
    let project = state.project_order[0].clone();
    let first = state.active_workspace.clone().unwrap();
    let second = state.create_workspace(&project, "Other".into()).unwrap();
    let session = SessionId::new("owned");
    state.assign_session(&first, session.clone()).unwrap();
    let original = state.clone();
    assert_eq!(
        state.assign_session(&second, session.clone()),
        Err(MetadataValidationError::DuplicateSessionOwner)
    );
    assert_eq!(
        state.remove_project(&project),
        Err(MetadataValidationError::ProjectHasWorkspaces)
    );
    assert_eq!(state, original);

    // Duplicate display names within the same project are allowed; identity is WorkspaceId.
    let third = state.create_workspace(&project, "Default".into()).unwrap();
    assert_ne!(third, first);
    assert_ne!(third, second);
    state.rename_workspace(&second, "Default".into()).unwrap();
    assert_eq!(state.workspaces[&first].name, "Default");
    assert_eq!(state.workspaces[&second].name, "Default");
    assert_eq!(state.workspaces[&third].name, "Default");
    let before_foreign_tab = state.clone();

    let mut snapshot = state.snapshots[&second].clone();
    snapshot.dock.center.children = vec![PanelSnapshot {
        panel_name: TAB_PANEL_NAME.into(),
        children: vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
            session,
        ))],
        info: PanelSnapshotInfo::Tabs { active_index: 0 },
    }];
    snapshot.dock.center.info = PanelSnapshotInfo::Stack {
        sizes: vec![400.0],
        axis: 0,
    };
    assert_eq!(
        state.update_snapshot(snapshot),
        Err(MetadataValidationError::ForeignSessionTab)
    );
    assert_eq!(state, before_foreign_tab);
}

#[test]
fn removing_project_cascades_only_registry_definitions_and_snapshots() {
    let directory = tempdir().unwrap();
    let other = tempdir().unwrap();
    let mut state = state_for(directory.path());
    let project = state.project_order[0].clone();
    let first = state.active_workspace.clone().unwrap();
    let second = state.create_workspace(&project, "Second".into()).unwrap();
    let retained = add_workspace(&mut state, other.path());
    let session = SessionId::new("persisted-pi-session");
    state.assign_session(&first, session.clone()).unwrap();
    std::fs::write(directory.path().join("keep.txt"), "untouched").unwrap();
    state.remove_project_with_workspaces(&project).unwrap();
    assert!(!state.projects.contains_key(&project));
    assert!(!state.project_order.contains(&project));
    for id in [&first, &second] {
        assert!(!state.workspaces.contains_key(id));
        assert!(!state.snapshots.contains_key(id));
        assert!(!state.workspace_order.contains(id));
    }
    assert_eq!(state.active_workspace, None);
    assert!(state.workspaces.contains_key(&retained));
    assert!(state.snapshots.contains_key(&retained));
    assert_eq!(state.session_owner(&session), None);
    assert_eq!(
        std::fs::read_to_string(directory.path().join("keep.txt")).unwrap(),
        "untouched"
    );
    let unchanged = state.clone();
    assert_eq!(
        state.remove_project_with_workspaces(&project),
        Err(MetadataValidationError::InvalidProject)
    );
    assert_eq!(state, unchanged);
}

#[test]
fn root_mirror_unavailable_root_alias_dedupe_and_removal_are_safe() {
    let directory = tempdir().unwrap();
    let project_id = ProjectId::from_canonical_root(directory.path()).unwrap();
    let mut state = UiStateV3::default();
    let first = add_workspace(&mut state, directory.path());
    let original = state.clone();
    let alias = ProjectId::from_canonical_root(&directory.path().join(".")).unwrap();
    assert_eq!(
        state.register_project(ProjectMetadata {
            id: alias,
            display_name: "ignored".into(),
            description: None
        }),
        Ok(())
    );
    assert_eq!(state, original);
    let mut snapshot = state.snapshots[&first].clone();
    snapshot.workspace_root = directory.path().join("foreign");
    assert_eq!(
        state.update_snapshot(snapshot),
        Err(MetadataValidationError::WorkspaceKeyMismatch)
    );
    assert_eq!(state, original);

    state.select_workspace(Some(first.clone())).unwrap();
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&state).unwrap();
    let saved = state.clone();
    let outcome = store.load_workspace_with(|_, project| -> Result<FakeResolver, String> {
        assert_eq!(project.id, project_id);
        Err("offline".into())
    });
    assert!(matches!(
        outcome.selected,
        SelectedWorkspaceRestore::Unavailable { .. }
    ));
    assert_eq!(outcome.load.metadata, saved);
    state.remove_workspace(&first).unwrap();
    state.remove_project(&project_id).unwrap();
    assert!(
        directory.path().join("metadata.json").exists(),
        "registry removal never deletes project contents"
    );
}

#[test]
fn registry_bounds_order_and_reference_validation_are_transactional() {
    let directory = tempdir().unwrap();
    let mut state = state_for(directory.path());
    let project = state.project_order[0].clone();
    let workspace = state.workspace_order[0].clone();
    let original = state.clone();
    assert!(state.update_project(&project, " ".into(), None).is_err());
    assert!(
        state
            .update_project(
                &project,
                "Valid".into(),
                Some("x".repeat(MAX_DESCRIPTION_BYTES + 1))
            )
            .is_err()
    );
    assert!(
        state
            .create_workspace(&project, "x".repeat(MAX_NAME_BYTES + 1))
            .is_err()
    );
    assert!(state.select_workspace(Some(WorkspaceId::new())).is_err());
    assert_eq!(state, original);
    state
        .update_project(&project, "  Renamed  ".into(), Some("notes".into()))
        .unwrap();
    state
        .rename_workspace(&workspace, "  Working  ".into())
        .unwrap();
    assert_eq!(state.projects[&project].display_name, "Renamed");
    assert_eq!(state.workspaces[&workspace].name, "Working");
    assert_eq!(state.workspaces[&workspace].project_id, project);
    for index in 1..MAX_WORKSPACES {
        state
            .create_workspace(&project, format!("Workset {index}"))
            .unwrap();
    }
    let at_capacity = state.clone();
    assert_eq!(
        state.create_workspace(&project, "Extra".into()),
        Err(MetadataValidationError::TooManyWorkspaces)
    );
    assert_eq!(state, at_capacity);
    let other = tempdir().unwrap();
    // Workspace capacity no longer blocks a project row: the guided page owns
    // each project's first workspace.
    for index in 1..MAX_PROJECTS {
        state
            .register_project(ProjectMetadata {
                id: ProjectId::from_persisted_path(std::path::Path::new(&format!(
                    "/synthetic-project-{index}"
                )))
                .unwrap(),
                display_name: format!("Other {index}"),
                description: None,
            })
            .unwrap();
    }
    let at_project_capacity = state.clone();
    assert_eq!(
        state.register_project(ProjectMetadata {
            id: ProjectId::from_canonical_root(other.path()).unwrap(),
            display_name: "Other".into(),
            description: None
        }),
        Err(MetadataValidationError::TooManyWorkspaces)
    );
    assert_eq!(state, at_project_capacity);

    let mut corrupt = original.clone();
    corrupt.project_order.push(project.clone());
    assert_eq!(
        corrupt.validate(),
        Err(MetadataValidationError::InvalidOrder)
    );
    let mut corrupt = original.clone();
    corrupt.workspace_order.clear();
    assert_eq!(
        corrupt.validate(),
        Err(MetadataValidationError::InvalidOrder)
    );
    let mut corrupt = original.clone();
    corrupt.snapshots.remove(&workspace);
    assert_eq!(
        corrupt.validate(),
        Err(MetadataValidationError::SnapshotMismatch)
    );
    let mut corrupt = original;
    let other_id = corrupt.create_workspace(&project, "Other".into()).unwrap();
    corrupt
        .assign_session(&workspace, SessionId::new("duplicate"))
        .unwrap();
    corrupt
        .workspaces
        .get_mut(&other_id)
        .unwrap()
        .session_ids
        .push(SessionId::new("duplicate"));
    assert_eq!(
        corrupt.validate(),
        Err(MetadataValidationError::DuplicateSessionOwner)
    );
}

#[cfg(unix)]
#[test]
fn symlink_project_alias_registration_preserves_metadata_and_order() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("project");
    let alias = directory.path().join("alias");
    fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let mut state = UiStateV3::default();
    let first = add_workspace(&mut state, &root);
    let old = state.clone();
    assert_eq!(
        state.register_project(ProjectMetadata {
            id: ProjectId::from_canonical_root(&alias).unwrap(),
            display_name: "ignored".into(),
            description: Some("ignored".into())
        }),
        Ok(())
    );
    assert_eq!(state, old);
    state.remove_workspace(&first).unwrap();
    let replacement = add_workspace(&mut state, &alias);
    assert_ne!(replacement, first);
    assert_eq!(state.projects, old.projects);
    assert_eq!(state.workspace_order, vec![replacement]);
}

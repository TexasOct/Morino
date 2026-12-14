use std::time::Duration;

use octarium_domain::{
    SessionId,
    settings::appearance::{AppearancePreference, ThemePreset},
    workspace::{ProjectId, ProjectMetadata, WorkspacePanelPayload},
};

use super::ClientPreferences;
use crate::{
    persistence::{
        BackendStateV2, ClientPreferenceCoordinator, ClientStateV4, DraftStore, MigrationRequest,
        PairedCoordinatorExt as _, UiMetadataStore, UiStateV3, migrate, open_paired_client_store,
        paths_for_metadata_store,
    },
    workspaces::dock::{
        PanelSnapshot, PanelSnapshotInfo, WorkspaceSnapshot, encode_panel_snapshot,
    },
};

#[test]
fn workspace_and_preference_patches_coalesce_in_either_order() {
    for preferences_last in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(directory.path()).unwrap();
        let service = crate::files::WorkspaceService::new(&root).unwrap();
        let mut metadata = UiStateV3::default();
        let project = ProjectMetadata {
            id: ProjectId::from_persisted_path(&root).unwrap(),
            display_name: "Fixture".into(),
            description: None,
        };
        let project_id = project.id.clone();
        metadata.register_project(project).unwrap();
        let id = metadata
            .create_workspace(&project_id, "Default".into())
            .unwrap();
        let second = metadata
            .create_workspace(
                &metadata.workspaces[&id].project_id.clone(),
                "Second".into(),
            )
            .unwrap();
        let mut first_snapshot = WorkspaceSnapshot::empty(&service).unwrap();
        first_snapshot.workspace_id = id.clone();
        metadata.update_snapshot(first_snapshot.clone()).unwrap();
        let store = UiMetadataStore::new(root.join("state.json"));
        store.save(&metadata).unwrap();
        let paths = paths_for_metadata_store(&store);
        let generation = "gen-snapshot-test";
        migrate(MigrationRequest {
            metadata_store: &store,
            draft_store: &DraftStore::for_metadata_path(store.path()),
            paths: paths.clone(),
            generation: generation.into(),
            backend_id: octarium_api::BackendId::parse("local-snapshot-test").unwrap(),
        })
        .unwrap();
        let rollback = std::fs::read(store.path()).unwrap();
        let mut coordinator = ClientPreferenceCoordinator::with_debounce(
            open_paired_client_store(paths.clone(), generation),
            Duration::from_secs(30),
        );
        let registry = crate::workspaces::WorkspaceRegistryAdapter::open_published(
            paths.clone(),
            generation,
            octarium_api::BackendId::parse("local-snapshot-test").unwrap(),
        )
        .unwrap();
        coordinator.set_snapshot_registry(registry);
        let preferences = ClientPreferences::new(
            AppearancePreference::Light,
            ThemePreset::Amber,
            Some("en-US".into()),
        );
        if !preferences_last {
            coordinator.schedule(preferences.clone()).unwrap();
        }
        let session = SessionId::new("new-dormant");
        first_snapshot.dock.center.children = vec![PanelSnapshot {
            panel_name: "TabPanel".into(),
            children: vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                session.clone(),
            ))],
            info: PanelSnapshotInfo::Tabs { active_index: 0 },
        }];
        first_snapshot.dock.center.info = PanelSnapshotInfo::Stack {
            sizes: vec![600.],
            axis: 0,
        };
        coordinator
            .schedule_workspace_snapshot(first_snapshot.clone(), vec![session.clone()])
            .unwrap();
        let mut second_snapshot = first_snapshot.clone();
        second_snapshot.workspace_id = second.clone();
        second_snapshot.dock = crate::workspaces::dock::empty_dock_state();
        coordinator
            .schedule_workspace_snapshot(second_snapshot.clone(), vec![])
            .unwrap();
        if preferences_last {
            coordinator.schedule(preferences.clone()).unwrap();
        }
        coordinator.flush(Duration::from_secs(2)).unwrap();
        let client: ClientStateV4 =
            serde_json::from_slice(&std::fs::read(paths.client_state_path(generation)).unwrap())
                .unwrap();
        assert_eq!(client.backends[0].snapshots[&id], first_snapshot);
        assert_eq!(client.backends[0].snapshots[&second], second_snapshot);
        assert_eq!(
            open_paired_client_store(paths.clone(), generation)
                .load()
                .unwrap(),
            preferences
        );
        let backend: BackendStateV2 =
            serde_json::from_slice(&std::fs::read(paths.backend_state_path(generation)).unwrap())
                .unwrap();
        assert_eq!(backend.session_owner(&session), Some(&id));
        client.validate_against_registry(&backend).unwrap();
        // A later close replaces only this workspace, dropping its saved
        // session state while retaining history membership and preferences.
        first_snapshot.dock = crate::workspaces::dock::empty_dock_state();
        coordinator
            .schedule_workspace_snapshot(first_snapshot.clone(), vec![session])
            .unwrap();
        coordinator.flush(Duration::from_secs(2)).unwrap();
        let client: ClientStateV4 =
            serde_json::from_slice(&std::fs::read(paths.client_state_path(generation)).unwrap())
                .unwrap();
        assert_eq!(client.backends[0].snapshots[&id], first_snapshot);
        assert_eq!(client.backends[0].snapshots[&second], second_snapshot);
        assert_eq!(std::fs::read(store.path()).unwrap(), rollback);
        let backend_bytes = std::fs::read(paths.backend_state_path(generation)).unwrap();
        let client_bytes = std::fs::read(paths.client_state_path(generation)).unwrap();
        let mut invalid = first_snapshot;
        invalid.dock.version = Some(99);
        coordinator
            .schedule_workspace_snapshot(invalid, vec![SessionId::new("must-not-be-added")])
            .unwrap();
        assert!(coordinator.flush(Duration::from_secs(2)).is_err());
        assert_eq!(
            std::fs::read(paths.backend_state_path(generation)).unwrap(),
            backend_bytes
        );
        assert_eq!(
            std::fs::read(paths.client_state_path(generation)).unwrap(),
            client_bytes
        );
    }
}

#[test]
fn stale_snapshot_cannot_resurrect_or_overwrite_a_new_membership_incarnation() {
    for recreate in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let metadata = UiMetadataStore::new(root.join("state.json"));
        let backend_id = octarium_api::BackendId::parse("snapshot-fence").unwrap();
        let registry = crate::workspaces::WorkspaceRegistryAdapter::migrate_and_open(
            &metadata,
            &DraftStore::for_metadata_path(metadata.path()),
            "snapshot-fence",
            backend_id,
        )
        .unwrap();
        let octarium_api::CommandResult::ProjectRegistered(project) = registry
            .register_project(root.clone(), "Project".into(), None)
            .unwrap()
        else {
            panic!("project")
        };
        let workspace = octarium_domain::workspace::WorkspaceDefinition {
            id: octarium_domain::workspace::WorkspaceId::new(),
            project_id: project.id,
            checkout: None,
            name: "Workspace".into(),
            session_ids: vec![],
        };
        registry.register_workspace(workspace.clone()).unwrap();
        let session = SessionId::new("retained-local");
        registry
            .bind_session_agent(&workspace.id, session.clone(), Some("pi"), "pi")
            .unwrap();
        let captured = registry.capture_current_authority().unwrap();
        registry.update_workspace(workspace.clone()).unwrap();
        if recreate {
            registry
                .bind_session_agent(&workspace.id, session.clone(), Some("pi"), "pi")
                .unwrap();
        }
        let paths = paths_for_metadata_store(&metadata);
        let store = open_paired_client_store(paths.clone(), "snapshot-fence");
        let service = crate::files::WorkspaceService::new(&root).unwrap();
        let mut snapshot = WorkspaceSnapshot::empty(&service).unwrap();
        snapshot.workspace_id = workspace.id.clone();
        let mut update = super::ClientStateUpdate::default();
        update.snapshots.insert(
            workspace.id.clone(),
            (snapshot, vec![session.clone()], Some(captured)),
        );
        let backend = std::fs::read(paths.backend_state_path("snapshot-fence")).unwrap();
        let client = std::fs::read(paths.client_state_path("snapshot-fence")).unwrap();
        assert!(store.apply_update(&update).is_err());
        assert_eq!(
            std::fs::read(paths.backend_state_path("snapshot-fence")).unwrap(),
            backend
        );
        assert_eq!(
            std::fs::read(paths.client_state_path("snapshot-fence")).unwrap(),
            client
        );
    }
}

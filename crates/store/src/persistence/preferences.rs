//! Client-owned preference document and its paired local/remote projection.
//! Core client-side types are re-exported at the persistence boundary.

use std::{path::Path, sync::Arc};

use octarium_client_store::preferences::{
    ClientPreferenceError, ClientPreferenceStore, FileLanguagePatch, PairedBackendAccess,
};
use octarium_domain::{
    SessionId,
    settings::syntax::FileLanguageOverrides,
    workspace::{WorkspaceFileId, WorkspaceId},
};

use crate::persistence::{
    BackendStateV2, ClientStateError, MigrationError, SplitStorePaths, load_activation,
    read_generation_backend_state, write_generation_backend_state,
};

#[derive(Clone, Debug)]
struct LocalPairedBackend {
    paths: SplitStorePaths,
    generation: String,
}

fn migration_to_pref_error(error: MigrationError) -> ClientPreferenceError {
    match error {
        MigrationError::Io(detail) => ClientPreferenceError::Io(detail),
        MigrationError::Encoding(detail) => ClientPreferenceError::Encoding(detail),
        other => ClientPreferenceError::Encoding(other.to_string()),
    }
}

fn read_active_backend_state(
    paths: &SplitStorePaths,
    generation: &str,
) -> Result<BackendStateV2, ClientPreferenceError> {
    let backend = read_generation_backend_state(paths, generation)
        .map_err(migration_to_pref_error)?
        .ok_or(ClientPreferenceError::NotActivated)?;
    if backend.generation != generation {
        return Err(ClientPreferenceError::Encoding(
            "addressed backend generation mismatch".into(),
        ));
    }
    backend
        .validate()
        .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
    let activation = load_activation(paths)
        .map_err(migration_to_pref_error)?
        .ok_or(ClientPreferenceError::NotActivated)?;
    if activation
        != crate::persistence::ActivationV1::new(generation.to_owned(), backend.backend_id.clone())
    {
        return Err(ClientPreferenceError::Encoding(
            "addressed generation is no longer active".into(),
        ));
    }
    Ok(backend)
}

impl PairedBackendAccess for LocalPairedBackend {
    fn read_backend(
        &self,
    ) -> Result<octarium_client_store::RegistryProjection, ClientPreferenceError> {
        Ok(read_active_backend_state(&self.paths, &self.generation)?.to_registry_projection())
    }

    fn read_for_removal(
        &self,
        expected: &octarium_api::commands::CapturedRegistryAuthority,
    ) -> Result<octarium_client_store::RegistryProjection, String> {
        let activation = load_activation(&self.paths)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "No active generation".to_owned())?;
        if activation.generation != expected.generation
            || activation.backend_id != expected.backend_id
        {
            return Err("Original client registry generation changed".into());
        }
        let backend = self.read_backend().map_err(|e| e.to_string())?;
        if backend.backend_id != expected.backend_id
            || backend.generation != expected.generation
            || backend.revision != expected.revision
            || backend.projects != expected.projects
            || backend.workspaces != expected.workspaces
        {
            return Err("Original client removal registry authority changed".into());
        }
        Ok(backend)
    }

    fn resolve_file_identity(
        &self,
        workspace: &WorkspaceId,
        root: &Path,
        file_id: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, ClientPreferenceError> {
        let service = crate::files::WorkspaceService::for_workspace(root, workspace.clone())
            .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
        if service.root() != root || service.workspace_id().as_ref() != Ok(workspace) {
            return Err(ClientStateError::WorkspaceKeyMismatch.into());
        }
        service
            .editor_file_id(file_id)
            .map_err(|error| ClientPreferenceError::Encoding(format!("{error:?}")))
    }

    fn publish_session_assignments(
        &self,
        assignments: &[(WorkspaceId, SessionId)],
        previous_client: &crate::persistence::ClientStateV4,
    ) -> Result<(), ClientPreferenceError> {
        let mut backend = read_active_backend_state(&self.paths, &self.generation)?;
        for (workspace, session) in assignments {
            backend
                .assign_session(workspace, session.clone())
                .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
        }
        previous_client.validate_against_registry(&backend)?;
        write_generation_backend_state(&self.paths, &self.generation, &backend)
            .map_err(migration_to_pref_error)
    }
}

/// Construct a paired `ClientPreferenceStore` bound to an activated split-store generation.
pub fn open_paired_client_store(
    paths: SplitStorePaths,
    generation: impl Into<String>,
) -> ClientPreferenceStore {
    let generation = generation.into();
    ClientPreferenceStore::with_paired(
        paths.clone(),
        generation.clone(),
        Arc::new(LocalPairedBackend { paths, generation }),
    )
}

/// Perform on a background executor, using the mounted workspace service.
/// `None` removes the override, returning the file to automatic detection.
pub fn file_language_patch(
    store: &ClientPreferenceStore,
    workspace: &WorkspaceId,
    service: &crate::files::WorkspaceService,
    path: impl AsRef<Path>,
    language_id: Option<String>,
) -> Result<FileLanguagePatch, ClientPreferenceError> {
    if store.is_remote() {
        return Err(ClientPreferenceError::Encoding(
            "detached file language preferences require daemon identity resolution".into(),
        ));
    }
    let (_, backend) = store.read_validated_pair()?;
    let definition = backend
        .workspaces
        .get(workspace)
        .ok_or(ClientStateError::FileLanguageWithoutWorkspace)?;
    if definition.root() != service.root() || service.workspace_id().as_ref() != Ok(workspace) {
        return Err(ClientStateError::WorkspaceKeyMismatch.into());
    }
    let path = path.as_ref();
    let candidate = if path.is_absolute() {
        WorkspaceFileId::from_absolute_path(path)
    } else {
        WorkspaceFileId::new(path)
    }
    .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
    let file_id = service
        .editor_file_id(&candidate)
        .map_err(|error| ClientPreferenceError::Encoding(format!("{error:?}")))?;
    let mut checked = FileLanguageOverrides::default();
    checked
        .set(file_id.clone(), language_id.clone())
        .map_err(ClientPreferenceError::Encoding)?;
    Ok(FileLanguagePatch::from_validated(
        workspace.clone(),
        file_id,
        backend.workspaces[workspace].project_id.clone(),
        language_id,
    ))
}

#[cfg(any(test, feature = "test-support"))]
pub trait PairedCoordinatorExt {
    fn set_snapshot_registry(&mut self, registry: crate::workspaces::WorkspaceRegistryAdapter);
}

#[cfg(any(test, feature = "test-support"))]
impl PairedCoordinatorExt for crate::persistence::ClientPreferenceCoordinator {
    fn set_snapshot_registry(&mut self, registry: crate::workspaces::WorkspaceRegistryAdapter) {
        self.set_snapshot_fence(Arc::new(registry));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use octarium_client_store::{
        dock::{
            PanelSnapshot, PanelSnapshotInfo, WorkspaceSnapshot, empty_dock_state,
            encode_panel_snapshot,
        },
        preferences::ClientPreferences,
    };
    use octarium_domain::{
        SessionId,
        settings::appearance::{AppearancePreference, ThemePreset},
        workspace::{ProjectId, ProjectMetadata, WorkspacePanelPayload},
    };

    use crate::persistence::{
        BackendStateV2, ClientPreferenceCoordinator, ClientStateUpdate, ClientStateV4, DraftStore,
        MigrationRequest, PairedCoordinatorExt as _, UiMetadataStore, UiStateV3, migrate,
        open_paired_client_store, paths_for_metadata_store,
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
            second_snapshot.dock = empty_dock_state();
            coordinator
                .schedule_workspace_snapshot(second_snapshot.clone(), vec![])
                .unwrap();
            if preferences_last {
                coordinator.schedule(preferences.clone()).unwrap();
            }
            coordinator.flush(Duration::from_secs(2)).unwrap();
            let client: ClientStateV4 = serde_json::from_slice(
                &std::fs::read(paths.client_state_path(generation)).unwrap(),
            )
            .unwrap();
            assert_eq!(client.backends[0].snapshots[&id], first_snapshot);
            assert_eq!(client.backends[0].snapshots[&second], second_snapshot);
            assert_eq!(
                open_paired_client_store(paths.clone(), generation)
                    .load()
                    .unwrap(),
                preferences
            );
            let backend: BackendStateV2 = serde_json::from_slice(
                &std::fs::read(paths.backend_state_path(generation)).unwrap(),
            )
            .unwrap();
            assert_eq!(backend.session_owner(&session), Some(&id));
            client.validate_against_registry(&backend).unwrap();
            // A later close replaces only this workspace, dropping its saved
            // session state while retaining history membership and preferences.
            first_snapshot.dock = empty_dock_state();
            coordinator
                .schedule_workspace_snapshot(first_snapshot.clone(), vec![session])
                .unwrap();
            coordinator.flush(Duration::from_secs(2)).unwrap();
            let client: ClientStateV4 = serde_json::from_slice(
                &std::fs::read(paths.client_state_path(generation)).unwrap(),
            )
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
            let mut update = ClientStateUpdate::default();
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
}

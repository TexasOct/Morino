//! Detached client state. Backend definitions are read through an injected
//! daemon port, projected solely for validation, and never persisted here.
use std::{path::PathBuf, sync::Arc};

use octarium_api::{BackendId, snapshots::RegistrySnapshot};

use super::{ClientPreferenceError, ClientPreferenceStore, ClientStateV4, RegistryProjection};

const CLIENT_GENERATION: &str = "remote-client-v1";

#[derive(Clone, Debug)]
pub(super) struct LocalClientStore {
    pub(super) path: PathBuf,
    pub(super) backend: BackendId,
}

#[derive(Clone)]
pub(super) struct RemoteClientStore {
    pub(super) path: PathBuf,
    backend: BackendId,
    pub(super) full_registry: bool,
    registry: Arc<dyn Fn() -> Result<RegistrySnapshot, String> + Send + Sync>,
    pub(super) removal_authority: Option<
        Arc<
            dyn Fn() -> Result<octarium_api::commands::CapturedRegistryAuthority, String>
                + Send
                + Sync,
        >,
    >,
    pub(super) file_identity: Option<Arc<RemoteFileIdentity>>,
}
type RemoteFileIdentity = dyn Fn(
        &octarium_domain::workspace::WorkspaceId,
        &octarium_domain::workspace::WorkspaceFileId,
    ) -> Result<octarium_domain::workspace::WorkspaceFileId, String>
    + Send
    + Sync;
impl std::fmt::Debug for RemoteClientStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteClientStore")
            .field("path", &self.path)
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}
impl RemoteClientStore {
    pub(super) fn registry_projection(
        &self,
        generation: &str,
    ) -> Result<RegistryProjection, ClientPreferenceError> {
        let registry = (self.registry)().map_err(ClientPreferenceError::Io)?;
        let project_count = registry.projects.len();
        let workspace_count = registry.workspaces.len();
        let mut projection = RegistryProjection::new(generation.into(), self.backend.clone());
        projection.projects = registry
            .projects
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        projection.workspaces = registry
            .workspaces
            .into_iter()
            .map(|w| (w.id.clone(), w))
            .collect();
        if projection.projects.len() != project_count
            || projection.workspaces.len() != workspace_count
        {
            return Err(ClientPreferenceError::Encoding(
                "duplicate daemon registry identity".into(),
            ));
        }
        projection
            .validate()
            .map_err(ClientPreferenceError::Encoding)?;
        Ok(projection)
    }
}
impl ClientPreferenceStore {
    /// Bounded, read-only bootstrap of an existing detached client document.
    /// Missing means no local preferences yet; this never imports or writes.
    /// Only client-global fields may be applied from this projection. Backend
    /// references remain untrusted until the online store validates them.
    pub fn read_local_document(
        path: &std::path::Path,
    ) -> Result<Option<ClientStateV4>, ClientPreferenceError> {
        let state = match super::read_document::<ClientStateV4>(path) {
            Ok(state) => state,
            Err(ClientPreferenceError::NotActivated) => return Ok(None),
            Err(error) => return Err(error),
        };
        if state.generation != CLIENT_GENERATION {
            return Err(ClientPreferenceError::Encoding(
                "detached client generation mismatch".into(),
            ));
        }
        state.validate_local()?;
        Ok(Some(state))
    }

    /// Open an independently owned client document. `path` must be in the
    /// application's client namespace, not a daemon generation directory.
    /// `seed` is a one-time migration input; an existing document is never
    /// overwritten on decode, registry or connection failure.
    ///
    /// The callback must read the captured daemon/backend, not whichever
    /// workspace happens to be selected when the writer runs. Session
    /// membership must already have been admitted by that daemon.
    pub fn remote(
        path: impl Into<PathBuf>,
        backend: BackendId,
        seed: Option<ClientStateV4>,
        registry: impl Fn() -> Result<RegistrySnapshot, String> + Send + Sync + 'static,
    ) -> Result<Self, ClientPreferenceError> {
        Self::open_remote(path.into(), backend, seed, registry, false)
    }

    /// Open using the full registry of this backend, including archived entries.
    /// Only this view can prove that a reference in an existing document was removed.
    pub fn remote_with_full_registry(
        path: impl Into<PathBuf>,
        backend: BackendId,
        seed: Option<ClientStateV4>,
        registry: impl Fn() -> Result<RegistrySnapshot, String> + Send + Sync + 'static,
    ) -> Result<Self, ClientPreferenceError> {
        Self::open_remote(path.into(), backend, seed, registry, true)
    }

    fn open_remote(
        path: PathBuf,
        backend: BackendId,
        seed: Option<ClientStateV4>,
        registry: impl Fn() -> Result<RegistrySnapshot, String> + Send + Sync + 'static,
        full_registry: bool,
    ) -> Result<Self, ClientPreferenceError> {
        let source = RemoteClientStore {
            path: path.clone(),
            backend: backend.clone(),
            full_registry,
            registry: Arc::new(registry),
            removal_authority: None,
            file_identity: None,
        };
        let projection = source.registry_projection(CLIENT_GENERATION)?;
        let _write = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| ClientPreferenceError::Io("split-state write lock is poisoned".into()))?;
        let mut state = if path
            .try_exists()
            .map_err(|e| ClientPreferenceError::Io(e.to_string()))?
        {
            super::read_document::<ClientStateV4>(&path)?
        } else {
            let mut state =
                seed.unwrap_or_else(|| ClientStateV4::new(CLIENT_GENERATION.into(), backend));
            state.generation = CLIENT_GENERATION.into();
            state.validate_against_registry(&projection)?;
            super::write_client_state_atomic(&path, &state)?;
            state
        };
        if state.generation != CLIENT_GENERATION {
            return Err(ClientPreferenceError::Encoding(
                "detached client generation mismatch".into(),
            ));
        }
        let repaired = full_registry && state.prune_missing_registry_references(&projection)?;
        state.validate_against_registry(&projection)?;
        if repaired {
            super::write_client_state_atomic(&path, &state)?;
        }
        Ok(Self {
            paths: super::SplitStorePaths::new(
                path.parent().unwrap_or_else(|| std::path::Path::new(".")),
            ),
            generation: CLIENT_GENERATION.into(),
            remote: Some(source),
            local: None,
            paired: None,
        })
    }

    /// Open a device-local client preference document without requiring a
    /// daemon registry (used on mobile clients that only attach to paired
    /// remote hosts). Existing corrupt or wrong-generation files are refused
    /// rather than overwritten.
    pub fn device_local(path: impl Into<PathBuf>) -> Result<Self, ClientPreferenceError> {
        let path = path.into();
        let backend = BackendId::parse("local").expect("local backend");
        let _write = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| ClientPreferenceError::Io("split-state write lock is poisoned".into()))?;
        if path
            .try_exists()
            .map_err(|e| ClientPreferenceError::Io(e.to_string()))?
        {
            let state: ClientStateV4 = super::read_document(&path)?;
            if state.generation != CLIENT_GENERATION {
                return Err(ClientPreferenceError::Encoding(
                    "detached client generation mismatch".into(),
                ));
            }
            state.validate_local()?;
        }
        Ok(Self {
            paths: super::SplitStorePaths::new(
                path.parent().unwrap_or_else(|| std::path::Path::new(".")),
            ),
            generation: CLIENT_GENERATION.into(),
            remote: None,
            local: Some(LocalClientStore { path, backend }),
            paired: None,
        })
    }

    pub(super) fn read_device_local(
        &self,
        local: &LocalClientStore,
    ) -> Result<ClientStateV4, ClientPreferenceError> {
        let state = match super::read_document::<ClientStateV4>(&local.path) {
            Ok(state) => state,
            Err(ClientPreferenceError::NotActivated) => {
                let mut state = ClientStateV4::new(CLIENT_GENERATION.into(), local.backend.clone());
                state.backends.clear();
                return Ok(state);
            }
            Err(error) => return Err(error),
        };
        if state.generation != CLIENT_GENERATION {
            return Err(ClientPreferenceError::Encoding(
                "detached client generation mismatch".into(),
            ));
        }
        state.validate_local()?;
        Ok(state)
    }

    /// Supply authoritative revision readback for captured client removals.
    /// The callback must address the same daemon as the registry callback.
    pub fn with_removal_authority(
        mut self,
        authority: impl Fn() -> Result<octarium_api::commands::CapturedRegistryAuthority, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        if let Some(remote) = &mut self.remote {
            remote.removal_authority = Some(Arc::new(authority));
        }
        self
    }

    /// Resolve file identities through the same captured daemon. The callback
    /// runs on the persistence worker and must not inspect the client filesystem.
    pub fn with_file_identity(
        mut self,
        resolve: impl Fn(
            &octarium_domain::workspace::WorkspaceId,
            &octarium_domain::workspace::WorkspaceFileId,
        ) -> Result<octarium_domain::workspace::WorkspaceFileId, String>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        if let Some(remote) = &mut self.remote {
            remote.file_identity = Some(Arc::new(resolve));
        }
        self
    }
    /// Persist only the device-local file-tree preferences when no daemon
    /// preference store is attached (e.g. mobile connecting to paired hosts).
    pub fn save_local_file_tree(
        path: &std::path::Path,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) -> Result<(), ClientPreferenceError> {
        let _write = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| ClientPreferenceError::Io("split-state write lock is poisoned".into()))?;
        let mut state = match super::read_document::<ClientStateV4>(path) {
            Ok(state) => state,
            Err(ClientPreferenceError::NotActivated) => ClientStateV4::new(
                CLIENT_GENERATION.into(),
                BackendId::parse("local").expect("local backend"),
            ),
            Err(error) => return Err(error),
        };
        if state.generation != CLIENT_GENERATION {
            return Err(ClientPreferenceError::Encoding(
                "detached client generation mismatch".into(),
            ));
        }
        state.validate_local()?;
        state.file_tree = preferences;
        super::write_client_state_atomic(path, &state)
    }

    /// Full client-only readback for startup. Registry definitions are not
    /// embedded in this document and must be obtained from the daemon.
    pub fn load_document(&self) -> Result<ClientStateV4, ClientPreferenceError> {
        self.read_validated_client()
    }
}

#[cfg(test)]
mod tests {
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

    mod file_tree {
        use std::time::Duration;

        use octarium_domain::settings::file_tree::{
            FileTreePreferences, FileTreeSortDirection as Direction, FileTreeSortField as Field,
        };

        use super::*;
        use crate::coordinator::ClientPreferenceCoordinator;

        fn preferences() -> FileTreePreferences {
            FileTreePreferences {
                field: Field::Modified,
                direction: Direction::Descending,
                show_hidden: false,
            }
        }

        #[test]
        fn missing_legacy_field_defaults_but_invalid_values_are_never_overwritten() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("client.json");
            let store = ClientPreferenceStore::remote(&path, backend(), None, || {
                Ok(RegistrySnapshot::default())
            })
            .unwrap();
            let original = store.load_document().unwrap();
            let mut json = serde_json::to_value(&original).unwrap();
            assert!(json.as_object_mut().unwrap().remove("fileTree").is_some());
            std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
            assert_eq!(
                store.load_file_tree().unwrap(),
                FileTreePreferences::default()
            );
            store.apply_file_tree(preferences()).unwrap();
            let mut expected = original;
            expected.file_tree = preferences();
            assert_eq!(store.load_document().unwrap(), expected);
            for invalid in [
                serde_json::Value::Null,
                serde_json::json!({"field":"mime","direction":"ascending","showHidden":true}),
                serde_json::json!({"field":"name","direction":"ascending","showHidden":true,"unknown":1}),
            ] {
                let mut json = serde_json::to_value(&expected).unwrap();
                json["fileTree"] = invalid;
                let bytes = serde_json::to_vec(&json).unwrap();
                std::fs::write(&path, &bytes).unwrap();
                assert!(store.load_file_tree().is_err());
                assert!(
                    store
                        .apply_file_tree(FileTreePreferences::default())
                        .is_err()
                );
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }

        #[test]
        fn file_tree_and_other_client_patches_coalesce_without_touching_backend_or_layout() {
            for file_tree_last in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("client.json");
                let rows = registry(&dir.path().join("daemon-only-project"));
                let row = rows.workspaces[0].clone();
                let source = rows.clone();
                let store = ClientPreferenceStore::remote(&path, backend(), None, move || {
                    Ok(source.clone())
                })
                .unwrap();
                let mut before = store.load_document().unwrap();
                before.fonts.ui = Some("Preserved UI".into());
                before.syntax_themes.light = Some("preserved-light".into());
                std::fs::write(&path, serde_json::to_vec(&before).unwrap()).unwrap();
                let mut writer = ClientPreferenceCoordinator::with_debounce(
                    store.clone(),
                    Duration::from_secs(30),
                );
                let materials = octarium_domain::settings::material::MaterialPreferences {
                    enabled: false,
                    intensity: octarium_domain::settings::material::MaterialIntensity::new(88)
                        .unwrap(),
                };
                if !file_tree_last {
                    writer.schedule_file_tree(preferences()).unwrap();
                }
                writer.schedule_materials(materials).unwrap();
                let appearance = ClientPreferences::new(
                    AppearancePreference::Dark,
                    ThemePreset::Amber,
                    Some("zh-CN".into()),
                );
                writer.schedule(appearance.clone()).unwrap();
                let snapshot = crate::dock::WorkspaceSnapshot::for_workspace(
                    row.id.clone(),
                    row.project_id.as_path(),
                );
                writer
                    .schedule_workspace_snapshot(snapshot.clone(), row.session_ids.clone())
                    .unwrap();
                if file_tree_last {
                    writer.schedule_file_tree(preferences()).unwrap();
                }
                writer.flush(Duration::from_secs(3)).unwrap();
                before.file_tree = preferences();
                before.materials = materials;
                before.appearance = appearance.appearance;
                before.theme_preset = appearance.theme_preset;
                before.locale_override = appearance.locale_override;
                before.backends[0]
                    .snapshots
                    .insert(row.id.clone(), snapshot);
                assert_eq!(store.load_document().unwrap(), before);
                let source = rows.clone();
                let reopened = ClientPreferenceStore::remote(&path, backend(), None, move || {
                    Ok(source.clone())
                })
                .unwrap();
                assert_eq!(reopened.load_file_tree().unwrap(), preferences());
                assert_eq!(reopened.load_document().unwrap().materials, materials);
                assert!(!dir.path().join("backend-state-v1.json").exists());
                assert!(!dir.path().join("activation-v1.json").exists());
                assert!(!dir.path().join("daemon-only-project").exists());
            }
        }

        #[test]
        fn offline_registry_refuses_file_tree_write_without_replacing_the_document() {
            let dir = tempfile::tempdir().unwrap();
            let online = Arc::new(Mutex::new(true));
            let state = online.clone();
            let store = ClientPreferenceStore::remote(
                dir.path().join("client.json"),
                backend(),
                None,
                move || {
                    if *state.lock().unwrap() {
                        Ok(RegistrySnapshot::default())
                    } else {
                        Err("daemon disconnected".into())
                    }
                },
            )
            .unwrap();
            let before = std::fs::read(store.client_state_path()).unwrap();
            *online.lock().unwrap() = false;
            assert!(store.apply_file_tree(preferences()).is_err());
            assert_eq!(std::fs::read(store.client_state_path()).unwrap(), before);
        }
    }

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
            ClientPreferenceStore::remote(&path, backend(), None, move || Ok(source.clone()))
                .unwrap();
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
        let store = ClientPreferenceStore::remote(
            dir.path().join("client.json"),
            backend(),
            None,
            move || Ok(rows.clone()),
        )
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
        let store = ClientPreferenceStore::remote(
            dir.path().join("client.json"),
            backend(),
            None,
            move || {
                if *state.lock().unwrap() {
                    Ok(RegistrySnapshot::default())
                } else {
                    Err("daemon disconnected".into())
                }
            },
        )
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

    #[test]
    fn device_local_persists_all_global_preferences_across_cold_reopen() {
        use octarium_domain::settings::{
            file_tree::{
                FileTreePreferences, FileTreeSortDirection as Direction, FileTreeSortField as Field,
            },
            fonts::FontPreferences,
            material::{MaterialIntensity, MaterialPreferences},
            syntax::SyntaxThemePatch,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let store = ClientPreferenceStore::device_local(&path).unwrap();
        assert_eq!(store.load_document().unwrap().locale_override, None);

        let prefs = ClientPreferences::new(
            AppearancePreference::Dark,
            ThemePreset::Amber,
            Some("zh-CN".into()),
        );
        let fonts = FontPreferences {
            ui: Some("SF Pro".into()),
            ..Default::default()
        };
        let materials = MaterialPreferences {
            enabled: false,
            intensity: MaterialIntensity::new(64).unwrap(),
        };
        let file_tree = FileTreePreferences {
            field: Field::Modified,
            direction: Direction::Descending,
            show_hidden: false,
        };
        store.apply(&prefs).unwrap();
        store.apply_fonts(fonts.clone()).unwrap();
        store.apply_materials(materials).unwrap();
        store
            .apply_syntax_theme_patch(SyntaxThemePatch::Dark(Some("midnight".into())))
            .unwrap();
        store.apply_file_tree(file_tree).unwrap();
        drop(store);

        let loaded = ClientPreferenceStore::read_local_document(&path)
            .unwrap()
            .unwrap();
        assert_eq!(loaded.appearance, AppearancePreference::Dark);
        assert_eq!(loaded.theme_preset, ThemePreset::Amber);
        assert_eq!(loaded.locale_override.as_deref(), Some("zh-CN"));
        assert_eq!(loaded.fonts, fonts);
        assert_eq!(loaded.materials, materials);
        assert_eq!(loaded.syntax_themes.dark.as_deref(), Some("midnight"));
        assert_eq!(loaded.file_tree, file_tree);

        let reopened = ClientPreferenceStore::device_local(&path).unwrap();
        assert_eq!(reopened.load_document().unwrap(), loaded);
    }

    #[test]
    fn device_local_preserves_existing_backends_and_rejects_backend_scoped_updates_and_corrupt_files()
     {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let existing_backend = backend();
        let mut seed = ClientStateV4::new(CLIENT_GENERATION.into(), existing_backend.clone());
        seed.locale_override = Some("en-US".into());
        super::super::write_client_state_atomic(&path, &seed).unwrap();

        let store = ClientPreferenceStore::device_local(&path).unwrap();
        store
            .apply(&ClientPreferences::new(
                AppearancePreference::Dark,
                ThemePreset::Blue,
                Some("zh-CN".into()),
            ))
            .unwrap();
        let updated = store.load_document().unwrap();
        assert_eq!(updated.backends, seed.backends);
        assert_eq!(updated.locale_override.as_deref(), Some("zh-CN"));

        let before = std::fs::read(&path).unwrap();
        assert!(
            store
                .apply_update(&ClientStateUpdate {
                    navigation: Some(super::super::ClientNavigation {
                        backend_id: existing_backend,
                        project_order: Vec::new(),
                        workspace_order: Vec::new(),
                        active_workspace: None,
                    }),
                    ..Default::default()
                })
                .is_err()
        );
        assert!(
            store
                .apply(&ClientPreferences::new(
                    AppearancePreference::Light,
                    ThemePreset::Blue,
                    Some("bad\nlocale".into()),
                ))
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);

        let mut wrong_gen = updated;
        wrong_gen.generation = "wrong-gen".into();
        let wrong_bytes = serde_json::to_vec(&wrong_gen).unwrap();
        std::fs::write(&path, &wrong_bytes).unwrap();
        assert!(ClientPreferenceStore::device_local(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), wrong_bytes);

        std::fs::write(&path, b"corrupt").unwrap();
        assert!(ClientPreferenceStore::device_local(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
    }
}

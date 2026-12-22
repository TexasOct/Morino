//! App-owned preference bootstrap and document decoding. Call only on a worker:
//! remote import, registry validation and file identity resolution can block.
//! IPC owns remote adaptation; this module chooses the local store and seed policy.
use std::path::Path;

use octarium_api::BackendId;
use octarium_client_store::{ClientPreferenceStore, ClientStateV4};

use crate::ClientControl;

pub(crate) fn client_directory() -> std::path::PathBuf {
    octarium_paths::UserPaths::discover().client().to_path_buf()
}

/// Read-only local settings bootstrap. No daemon identity, registry or live
/// workspace authority is needed for these client-global fields.
pub fn load_local_preferences(
    directory: &Path,
) -> Result<octarium_ui_settings::SettingsPreferences, String> {
    let document =
        ClientPreferenceStore::read_local_document(&directory.join("client-state-v4.json"))
            .map_err(|error| error.to_string())?;
    Ok(document.map_or_else(Default::default, |document| {
        octarium_ui_settings::SettingsPreferences {
            appearance: document.appearance,
            theme_preset: document.theme_preset,
            locale_override: document.locale_override,
            fonts: document.fonts,
            shortcuts: document.shortcuts,
            materials: document.materials,
            syntax: document.syntax_themes,
        }
    }))
}

/// The opener Settings runs on the shared blocking executor: connect
/// this profile, resolve its Backend and open the one remote preference store.
/// Settings never connects by itself; it only receives this.
pub fn open_profile_preferences(
    profile: crate::management::LocalProfile,
    directory: std::path::PathBuf,
) -> impl FnMut() -> Result<ClientPreferenceStore, String> + Send + 'static {
    move || {
        let control =
            ClientControl::connect_profile(profile.clone(), "morino-ui", env!("CARGO_PKG_VERSION"))
                .map_err(|e| e.to_string())?;
        let backend = control
            .daemon_service_id()
            .map_err(|e| e.to_string())?
            .backend;
        open_remote_preferences(&control, &directory, backend)
    }
}

/// Open a device-local preference store for clients without a local daemon
/// (e.g. iOS/Android connecting only to paired remote hosts).
pub fn open_device_local_preferences(
    directory: std::path::PathBuf,
) -> impl FnMut() -> Result<ClientPreferenceStore, String> + Send + 'static {
    let path = directory.join("client-state-v4.json");
    move || ClientPreferenceStore::device_local(&path).map_err(|e| e.to_string())
}

pub fn open_remote_preferences(
    control: &ClientControl,
    directory: &Path,
    backend_id: BackendId,
) -> Result<ClientPreferenceStore, String> {
    let document_path = directory.join("client-state-v4.json");
    build_remote_preference_store(control, document_path, backend_id, None)
}

pub(crate) fn open_remote_preferences_for_workspace(
    control: &ClientControl,
    directory: &Path,
    workspace: &std::sync::Arc<crate::RemoteWorkspace>,
) -> Result<ClientPreferenceStore, String> {
    let document_path = directory.join("client-state-v4.json");
    build_remote_preference_store(
        control,
        document_path,
        workspace.key().backend.clone(),
        Some(std::sync::Arc::downgrade(workspace)),
    )
}

#[derive(Clone, Copy, Default)]
pub struct ClientDraftPersistenceHost;

impl octarium_ui_files::runtime::DraftPersistenceHost<crate::RemoteWorkspace>
    for ClientDraftPersistenceHost
{
    type Control = ClientControl;
    type Seed = ClientStateV4;

    fn fetch_seed(
        &self,
        _control: Self::Control,
        _client_directory: std::path::PathBuf,
        _backend: BackendId,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<ClientStateV4>, String>> + Send>,
    > {
        Box::pin(async { Ok(None) })
    }

    fn open_drafts(
        &self,
        control: &Self::Control,
        client_directory: &Path,
        workspace: &std::sync::Arc<crate::RemoteWorkspace>,
        _seed: Option<ClientStateV4>,
        draft_scope: octarium_api::DraftScope,
    ) -> Result<std::sync::Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
        let store = open_remote_preferences_for_workspace(control, client_directory, workspace)?;
        Ok(std::sync::Arc::new(store.file_drafts(draft_scope)))
    }
}

pub struct LocalFileTreePreferences(pub octarium_ui_settings::preferences::LocalStateHandle);

impl octarium_ui_files::runtime::FileTreePreferencesStore for LocalFileTreePreferences {
    fn file_tree(&self) -> Option<octarium_domain::settings::file_tree::FileTreePreferences> {
        self.0.file_tree()
    }

    fn error(&self) -> Option<String> {
        self.0.error()
    }

    fn save_file_tree(
        &self,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) -> Result<(), String> {
        self.0.save_file_tree(preferences)
    }

    fn retry_open(&self) {
        self.0.retry_open();
    }
}

/// Device-local file-tree preferences for clients without a local daemon
/// preference store (e.g. iOS connecting to paired remote hosts).
pub struct DeviceFileTreePreferences {
    path: std::path::PathBuf,
    state: std::sync::Mutex<octarium_domain::settings::file_tree::FileTreePreferences>,
}

impl DeviceFileTreePreferences {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("client-state-v4.json");
        let initial = ClientPreferenceStore::read_local_document(&path)
            .ok()
            .flatten()
            .map(|document| document.file_tree)
            .unwrap_or_default();
        Self {
            path,
            state: std::sync::Mutex::new(initial),
        }
    }
}

impl octarium_ui_files::runtime::FileTreePreferencesStore for DeviceFileTreePreferences {
    fn file_tree(&self) -> Option<octarium_domain::settings::file_tree::FileTreePreferences> {
        Some(*self.state.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn error(&self) -> Option<String> {
        None
    }

    fn save_file_tree(
        &self,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) -> Result<(), String> {
        ClientPreferenceStore::save_local_file_tree(&self.path, preferences)
            .map_err(|e| e.to_string())?;
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = preferences;
        Ok(())
    }
}

fn build_remote_preference_store(
    control: &ClientControl,
    document_path: std::path::PathBuf,
    backend_id: BackendId,
    observation: Option<std::sync::Weak<crate::RemoteWorkspace>>,
) -> Result<ClientPreferenceStore, String> {
    let registry_control = control.clone();
    let authority_control = control.clone();
    let file_control = control.clone();
    let file_backend = backend_id.clone();
    let validation_backend = backend_id.clone();
    let pinned = observation.is_some();
    let store =
        ClientPreferenceStore::remote_with_full_registry(document_path, backend_id, move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                match registry_control.preference_registry(&validation_backend, pinned) {
                    Ok(snapshot) => return Ok(snapshot),
                    Err(crate::RemoteError::Operation(error))
                        if error.code == octarium_api::ErrorCode::Busy
                            && std::time::Instant::now() < deadline =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
        })
        .map_err(|e| e.to_string())?
        .with_removal_authority(move || {
            authority_control
                .registry_authority()
                .map_err(|e| e.to_string())
        })
        .with_file_identity(octarium_ui_files::editor::source::register_file_identity(
            file_backend,
            move |key| {
                let workspace = if let Some(observation) = &observation {
                    observation
                        .upgrade()
                        .filter(|observation| observation.invalidation().is_none())
                        .ok_or_else(|| "The file workspace observation is unavailable".to_owned())?
                } else {
                    std::sync::Arc::new(
                        file_control
                            .open_workspace_key(key.clone())
                            .map_err(|e| e.to_string())?,
                    )
                };
                Ok(octarium_ui_files::editor::source::CapturedSource::new(
                    workspace.requests().clone(),
                    workspace.key().clone(),
                )
                .retain_workspace(workspace))
            },
        ));
    Ok(store)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_bootstrap_projects_every_global_setting_without_backend_validation_or_writes() {
        use octarium_domain::{
            settings::{
                appearance::{AppearancePreference, ThemePreset},
                material::MaterialIntensity,
            },
            workspace::WorkspaceId,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        assert_eq!(
            load_local_preferences(dir.path()).unwrap(),
            Default::default()
        );
        assert!(!path.exists(), "offline defaults are never written");
        let backend = BackendId::parse("settings-import").unwrap();
        let mut document = ClientStateV4::new("remote-client-v1".into(), backend.clone());
        document.appearance = AppearancePreference::Dark;
        document.theme_preset = ThemePreset::Amber;
        document.locale_override = Some("zh-CN".into());
        document.fonts.unified = Some("Custom Unified".into());
        document.fonts.ui = Some("Custom UI".into());
        document.fonts.file = Some("Custom File".into());
        document.fonts.terminal = Some("Custom Terminal".into());
        document.materials.enabled = false;
        document.materials.intensity = MaterialIntensity::new(35).unwrap();
        document.syntax_themes.light = Some("local-light".into());
        document.syntax_themes.dark = Some("local-dark".into());
        // A retained reference cannot be checked without this backend. It must
        // neither block global settings nor become live workspace authority.
        document.active_workspace = Some(octarium_api::WorkspaceKey {
            backend,
            workspace: WorkspaceId::new(),
        });
        let bytes = serde_json::to_vec(&document).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let loaded = load_local_preferences(dir.path()).unwrap();
        assert_eq!(loaded.appearance, document.appearance);
        assert_eq!(loaded.theme_preset, document.theme_preset);
        assert_eq!(loaded.locale_override, document.locale_override);
        assert_eq!(loaded.fonts, document.fonts);
        assert_eq!(loaded.materials, document.materials);
        assert_eq!(loaded.syntax, document.syntax_themes);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn detached_store_rejects_corrupt_generation_and_registry_without_partial_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client-state-v4.json");
        let backend = BackendId::parse("settings-import").unwrap();
        let registry = || {
            Ok(octarium_api::snapshots::RegistrySnapshot {
                version: None,
                archived_projects: Default::default(),
                host_name: None,
                projects: vec![],
                workspaces: vec![],
                workspace_naming: Default::default(),
            })
        };
        let store = ClientPreferenceStore::remote(&path, backend.clone(), registry).unwrap();
        let mut document = store.load_document().unwrap();
        document.generation = "wrong-generation".into();
        let wrong = serde_json::to_vec(&document).unwrap();
        std::fs::write(&path, &wrong).unwrap();
        assert!(ClientPreferenceStore::remote(&path, backend.clone(), registry).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), wrong);
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(ClientPreferenceStore::remote(&path, backend, registry).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
    }

    use std::{os::unix::net::UnixListener, thread, time::Duration};

    use octarium_protocol::{
        ChannelId, Epoch, FrameKind, Limits, OperationRequest, OperationResult, Outcome,
        ServerIdentity, WireSchemaRange, decode_payload, deserialize, encode,
    };
    use octarium_transport::{Transport, UnixTransport, accept_with};
    use octarium_wire::{
        catalog::{WireBootstrap, WireCapabilities},
        ids::WireServiceId,
    };

    use crate::ipc::fixtures::ScriptedControl;
    #[test]
    fn public_bootstrap_initializes_once_only_when_missing_and_preserves_existing_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("client-state-v4.json");
        let backend = BackendId::parse("settings-import").unwrap();
        let peer = ScriptedControl::empty();
        let store =
            open_remote_preferences(&peer.control, directory.path(), backend.clone()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let reopened =
            open_remote_preferences(&peer.control, directory.path(), backend.clone()).unwrap();
        assert_eq!(
            reopened.load_document().unwrap(),
            store.load_document().unwrap()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::write(&path, b"corrupt existing bytes").unwrap();
        assert!(open_remote_preferences(&peer.control, directory.path(), backend).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt existing bytes");
    }

    #[test]
    fn captured_registry_callback_refuses_foreign_replacement_backend_without_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("settings-import").unwrap();
        let peer = ScriptedControl::empty();
        let store = open_remote_preferences(&peer.control, directory.path(), backend).unwrap();
        let path = directory.path().join("client-state-v4.json");
        let before = std::fs::read(&path).unwrap();
        // Replace only the fixture's endpoint: the store's cloned callback still
        // carries the original ClientControl and must reject a foreign handshake.
        peer.control
            .client()
            .disconnect("force captured callback reconnect");
        let socket = peer.socket.clone();
        std::fs::remove_file(&socket).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let replacement = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (session, mut lane) = accept_with(
                UnixTransport::from_stream(stream),
                ServerIdentity {
                    backend_id: "foreign".into(),
                    epoch: Epoch(9),
                    hostname: None,
                },
                Limits::default(),
                WireSchemaRange::new(
                    octarium_wire::MIN_WIRE_SCHEMA_VERSION,
                    octarium_wire::WIRE_SCHEMA_VERSION,
                ),
                |hello| hello.check(),
            )
            .unwrap();
            let frame = lane.receive().unwrap();
            let (_, bytes) = decode_payload(&frame, &session.limits).unwrap();
            let request: OperationRequest = deserialize(bytes).unwrap();
            assert_eq!(
                request.name.as_str(),
                octarium_wire::catalog::OPERATION_BOOTSTRAP
            );
            let result = OperationResult {
                id: request.id,
                outcome: Outcome::Completed {
                    body: serde_json::to_value(WireBootstrap {
                        schema: octarium_wire::WIRE_SCHEMA_VERSION,
                        service: WireServiceId {
                            backend: octarium_wire::ids::WireBackendId {
                                value: "foreign".into(),
                            },
                            epoch: 9,
                        },
                        capabilities: WireCapabilities::catalog(),
                        can_manage_host: true,
                        can_manage_pairing: true,
                    })
                    .unwrap(),
                },
            };
            lane.send(
                &encode(
                    FrameKind::Result,
                    ChannelId::CONTROL,
                    &result,
                    &session.limits,
                )
                .unwrap(),
            )
            .unwrap();
            // No registry request is allowed onto the foreign backend.
            assert!(lane.receive_timeout(Duration::from_millis(100)).is_err());
        });
        assert!(
            store
                .apply(&octarium_client_store::ClientPreferences::new(
                    octarium_domain::settings::appearance::AppearancePreference::Dark,
                    octarium_domain::settings::appearance::ThemePreset::Amber,
                    None
                ))
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        replacement.join().unwrap();
    }

    #[test]
    fn public_bootstrap_invalid_captured_registry_preserves_valid_existing_document() {
        let directory = tempfile::tempdir().unwrap();
        let backend = BackendId::parse("settings-import").unwrap();
        let path = directory.path().join("client-state-v4.json");
        let document = ClientStateV4::new("remote-client-v1".into(), backend.clone());
        let before = serde_json::to_vec(&document).unwrap();
        std::fs::write(&path, &before).unwrap();
        let peer = ScriptedControl::new(
            serde_json::json!({"projects": [{"id": "relative-forged-project", "display_name": "Invalid", "description": null}], "workspaces": [], "workspace_naming": {}}),
        );
        assert!(open_remote_preferences(&peer.control, directory.path(), backend).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn device_file_tree_preferences_hydrate_immediately_and_update() {
        use octarium_domain::settings::file_tree::FileTreePreferences;
        use octarium_ui_files::runtime::FileTreePreferencesStore;

        let directory = tempfile::tempdir().unwrap();
        let store = DeviceFileTreePreferences::load(directory.path());
        assert_eq!(store.file_tree(), Some(FileTreePreferences::default()));
        assert_eq!(store.error(), None);

        let mut updated = FileTreePreferences::default();
        updated.show_hidden = !updated.show_hidden;
        store.save_file_tree(updated).unwrap();
        assert_eq!(store.file_tree(), Some(updated));
        let reloaded = DeviceFileTreePreferences::load(directory.path());
        assert_eq!(reloaded.file_tree(), Some(updated));
    }

    #[test]
    fn device_local_preferences_persist_locale_and_appearance_after_flush_and_reopen() {
        use octarium_domain::settings::{
            appearance::AppearancePreference,
            locale::{LocalePreference, SupportedLocale},
        };
        use octarium_ui_settings::{
            preferences::{Preferences, Update},
            selection::Selection,
        };

        let directory = tempfile::tempdir().unwrap();
        let local_dir = directory.path().to_path_buf();
        let open_dir = directory.path().to_path_buf();
        let worker = Preferences::start_with_local_retry_on(
            crate::async_runtime::runtime(),
            move || load_local_preferences(&local_dir),
            open_device_local_preferences(open_dir),
        )
        .unwrap();

        let next = |worker: &Preferences| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                if let Some(update) = worker.take_next() {
                    return update;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for preference update"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };

        assert!(matches!(next(&worker), Update::LocalLoaded(Ok(_))));
        worker.activate();
        let mut selection = Selection::default();
        selection.apply(next(&worker), Some(&worker));
        assert!(selection.loaded);

        selection.select_locale(
            LocalePreference::Explicit(SupportedLocale::ZhCn),
            Some(&worker),
        );
        selection.select(AppearancePreference::Dark, Some(&worker));
        worker
            .local_state()
            .flush_blocking(std::time::Duration::from_secs(2))
            .unwrap();
        drop(worker);

        let reloaded = load_local_preferences(directory.path()).unwrap();
        assert_eq!(reloaded.locale_override.as_deref(), Some("zh-CN"));
        assert_eq!(reloaded.appearance, AppearancePreference::Dark);
    }
}

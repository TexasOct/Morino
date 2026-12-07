//! App-owned preference bootstrap and document decoding. Call only on a worker:
//! remote import, registry validation and file identity resolution can block.
//! IPC owns remote adaptation; this module chooses the local store and seed policy.
use std::path::Path;

use octarium_api::BackendId;
use octarium_store::persistence::{ClientPreferenceStore, ClientStateV4};

use crate::ClientControl;

pub(crate) fn client_directory() -> std::path::PathBuf {
    octarium_paths::UserPaths::discover().client().to_path_buf()
}

/// Read-only local settings bootstrap. No daemon identity, registry or live
/// workspace authority is needed for these client-global fields.
pub(crate) fn load_local_preferences(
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
pub(crate) fn open_profile_preferences(
    profile: crate::management::LocalProfile,
    directory: std::path::PathBuf,
) -> impl FnMut() -> Result<ClientPreferenceStore, String> + Send + 'static {
    move || {
        let control = ClientControl::connect_profile(
            profile.clone(),
            "octarium-ui",
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|e| e.to_string())?;
        let backend = control
            .daemon_service_id()
            .map_err(|e| e.to_string())?
            .backend;
        open_remote_preferences(&control, &directory, backend)
    }
}

pub(crate) fn open_remote_preferences(
    control: &ClientControl,
    directory: &Path,
    backend_id: BackendId,
) -> Result<ClientPreferenceStore, String> {
    let document_path = directory.join("client-state-v4.json");
    let seed = if document_path.try_exists().map_err(|e| e.to_string())? {
        None
    } else {
        let bytes = control
            .client_import(&backend_id)
            .map_err(|e| e.to_string())?;
        Some(decode_import(&bytes)?)
    };
    build_remote_preference_store(control, document_path, backend_id, seed, None)
}

pub(crate) async fn fetch_remote_preference_seed_async(
    control: &ClientControl,
    directory: &Path,
    backend_id: &BackendId,
) -> Result<Option<ClientStateV4>, String> {
    let document_path = directory.join("client-state-v4.json");
    if document_path.try_exists().map_err(|e| e.to_string())? {
        Ok(None)
    } else {
        let bytes = control
            .client_import_async(backend_id)
            .await
            .map_err(|e| e.to_string())?;
        Ok(Some(decode_import(&bytes)?))
    }
}

pub(crate) fn open_remote_preferences_with_seed(
    control: &ClientControl,
    directory: &Path,
    workspace: &std::sync::Arc<crate::RemoteWorkspace>,
    seed: Option<ClientStateV4>,
) -> Result<ClientPreferenceStore, String> {
    let document_path = directory.join("client-state-v4.json");
    build_remote_preference_store(
        control,
        document_path,
        workspace.key().backend.clone(),
        seed,
        Some(std::sync::Arc::downgrade(workspace)),
    )
}

#[derive(Clone, Copy, Default)]
pub(crate) struct ClientDraftPersistenceHost;

impl octarium_ui_files::runtime::DraftPersistenceHost<crate::RemoteWorkspace>
    for ClientDraftPersistenceHost
{
    type Control = ClientControl;
    type Seed = ClientStateV4;

    fn fetch_seed(
        &self,
        control: Self::Control,
        client_directory: std::path::PathBuf,
        backend: BackendId,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<ClientStateV4>, String>> + Send>,
    > {
        Box::pin(async move {
            fetch_remote_preference_seed_async(&control, &client_directory, &backend).await
        })
    }

    fn open_drafts(
        &self,
        control: &Self::Control,
        client_directory: &Path,
        workspace: &std::sync::Arc<crate::RemoteWorkspace>,
        seed: Option<ClientStateV4>,
        draft_scope: octarium_api::DraftScope,
    ) -> Result<std::sync::Arc<dyn octarium_api::files::FilesClientPersistence>, String> {
        let store = open_remote_preferences_with_seed(control, client_directory, workspace, seed)?;
        Ok(std::sync::Arc::new(store.file_drafts(draft_scope)))
    }
}

pub(crate) struct LocalFileTreePreferences(
    pub(crate) octarium_ui_settings::preferences::LocalStateHandle,
);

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

fn build_remote_preference_store(
    control: &ClientControl,
    document_path: std::path::PathBuf,
    backend_id: BackendId,
    seed: Option<ClientStateV4>,
    observation: Option<std::sync::Weak<crate::RemoteWorkspace>>,
) -> Result<ClientPreferenceStore, String> {
    let registry_control = control.clone();
    let authority_control = control.clone();
    let file_control = control.clone();
    let file_backend = backend_id.clone();
    let validation_backend = backend_id.clone();
    let pinned = observation.is_some();
    let store = ClientPreferenceStore::remote_with_full_registry(
        document_path,
        backend_id,
        seed,
        move || {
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
        },
    )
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

fn decode_import(bytes: &[u8]) -> Result<ClientStateV4, String> {
    serde_json::from_slice::<ClientStateV4>(bytes).map_err(|e| {
        format!("Invalid client migration artifact; existing data was not replaced: {e}")
    })
}

#[cfg(test)]
mod tests;

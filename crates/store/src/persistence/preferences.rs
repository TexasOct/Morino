//! Client-owned preference document and its paired local/remote projection.
//! Core client-side types are re-exported from `octarium-client-store`.

use std::{path::Path, sync::Arc};

use octarium_domain::{
    SessionId,
    settings::syntax::FileLanguageOverrides,
    workspace::{WorkspaceFileId, WorkspaceId},
};

pub use octarium_client_store::preferences::*;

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
mod tests;

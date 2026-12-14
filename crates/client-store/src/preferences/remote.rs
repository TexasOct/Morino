//! Detached client state. Backend definitions are read through an injected
//! daemon port, projected solely for validation, and never persisted here.
use std::{path::PathBuf, sync::Arc};

use octarium_api::{BackendId, snapshots::RegistrySnapshot};

use super::{ClientPreferenceError, ClientPreferenceStore, ClientStateV4, RegistryProjection};

const CLIENT_GENERATION: &str = "remote-client-v1";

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
        let _write = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| ClientPreferenceError::Io("split-state write lock is poisoned".into()))?;
        let projection = source.registry_projection(CLIENT_GENERATION)?;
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
            paired: None,
        })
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
    /// Full client-only readback for startup. Registry definitions are not
    /// embedded in this document and must be obtained from the daemon.
    pub fn load_document(&self) -> Result<ClientStateV4, ClientPreferenceError> {
        self.read_validated_client()
    }
}

#[cfg(test)]
mod tests;

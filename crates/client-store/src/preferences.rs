//! Live preference and workspace snapshot writes for the activated client state.
//!
//! The activated `client-state-v4.json` is the authority for appearance, theme
//! preset, locale override, syntax themes, file languages and dock snapshots after migration. This
//! module provides the shared write path that
//! re-reads the activated pair, applies the change, revalidates it, and
//! atomically replaces the same client document.
//!
//! The write is deliberately narrow:
//!
//! - it never creates a new generation and never publishes an activation manifest;
//! - snapshots can add session membership to an existing backend workspace through the validated
//!   registry owner before publishing the client change;
//! - it never writes the legacy `ui-metadata.json`, which stays the untouched rollback snapshot;
//! - the validated-pair invariant is preserved: the backend document is read and the client
//!   document is validated against it before any write, so a stale generation or an invalid
//!   document cannot be partially adopted.

use std::{collections::HashMap, fs, io::Read, path::Path, sync::Arc};

use octarium_domain::{
    SessionId,
    settings::{
        appearance::{AppearancePreference, ThemePreset},
        syntax::{FileLanguageOverrides, SyntaxThemePatch, SyntaxThemePreferences},
    },
    workspace::{ProjectId, WorkspaceFileId, WorkspaceId},
};

use crate::{
    base::atomic::write_atomic,
    dock::WorkspaceSnapshot,
    paths::{MAX_METADATA_BYTES, SplitStorePaths},
    state::{ClientStateError, ClientStateV4, RegistryProjection},
};

/// Durably replace one client-state document at its target path, reusing the
/// synced temp-file + atomic-rename protocol.
pub fn write_client_state_atomic(
    path: &Path,
    state: &ClientStateV4,
) -> Result<(), ClientPreferenceError> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
    if bytes.len() > MAX_METADATA_BYTES {
        return Err(ClientPreferenceError::Encoding(format!(
            "document exceeds {MAX_METADATA_BYTES} bytes"
        )));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| ClientPreferenceError::Io(error.to_string()))?;
    }
    write_atomic(path, &bytes).map_err(|error| ClientPreferenceError::Io(error.to_string()))
}

/// Extension seam allowing backend-side split-store callers in `octarium-store`
/// to validate against and update a local paired backend generation without
/// pulling backend store types into `octarium-client-store`.
pub trait PairedBackendAccess: Send + Sync + std::fmt::Debug {
    fn read_backend(&self) -> Result<RegistryProjection, ClientPreferenceError>;
    fn read_for_removal(
        &self,
        expected: &octarium_api::commands::CapturedRegistryAuthority,
    ) -> Result<RegistryProjection, String>;
    fn resolve_file_identity(
        &self,
        workspace: &WorkspaceId,
        root: &Path,
        file_id: &WorkspaceFileId,
    ) -> Result<WorkspaceFileId, ClientPreferenceError>;
    fn publish_session_assignments(
        &self,
        assignments: &[(WorkspaceId, SessionId)],
        previous_client: &ClientStateV4,
    ) -> Result<(), ClientPreferenceError>;
}

/// The client-owned preferences this module persists.
///
/// These three fields retain the legacy preference surface: they are client-global (not
/// backend-scoped) and were historically stored in the legacy `UiStateV3`
/// document. Syntax choices use separate explicit patches, so an existing
/// three-argument caller cannot erase them. Layout, selection, ordering and
/// drafts stay with their own owners.
#[derive(Clone, Debug, PartialEq)]
pub struct ClientPreferences {
    pub appearance: AppearancePreference,
    pub theme_preset: ThemePreset,
    /// The persisted locale tag, or `None` for the System default.
    pub locale_override: Option<String>,
}

impl ClientPreferences {
    pub fn new(
        appearance: AppearancePreference,
        theme_preset: ThemePreset,
        locale_override: Option<String>,
    ) -> Self {
        Self {
            appearance,
            theme_preset,
            locale_override,
        }
    }
}

/// Pending patches share one writer so a preference change cannot discard a
/// dock change within the same debounce interval.
#[derive(Clone, Debug)]
pub struct ClientNavigation {
    pub backend_id: octarium_api::BackendId,
    pub project_order: Vec<ProjectId>,
    pub workspace_order: Vec<WorkspaceId>,
    pub active_workspace: Option<octarium_api::WorkspaceKey>,
}

/// Explicit client-reference retirement, applied while backend definitions exist.
/// This patch never removes definitions or unrelated client preferences.
#[derive(Clone, Debug)]
pub struct ClientWorkspaceRemoval {
    pub backend_id: octarium_api::BackendId,
    pub workspaces: Vec<WorkspaceId>,
    pub projects: Vec<ProjectId>,
}

#[cfg(any(test, feature = "test-support"))]
pub type ClientRemovalWriteBarrier =
    std::sync::Arc<std::sync::Mutex<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>;

/// Required authority for managed removal. Legacy ID patches retain their
/// explicitly unmanaged semantics; the managed UI never schedules those.
#[derive(Clone, Debug)]
pub struct CapturedClientWorkspaceRemoval {
    pub removal: ClientWorkspaceRemoval,
    pub authority: octarium_api::commands::CapturedRegistryAuthority,
    pub deadline: std::time::Instant,
    #[cfg(any(test, feature = "test-support"))]
    pub before_write: Option<ClientRemovalWriteBarrier>,
}

impl CapturedClientWorkspaceRemoval {
    pub fn new(
        removal: ClientWorkspaceRemoval,
        authority: octarium_api::commands::CapturedRegistryAuthority,
        deadline: std::time::Instant,
    ) -> Self {
        Self {
            removal,
            authority,
            deadline,
            #[cfg(any(test, feature = "test-support"))]
            before_write: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClientRemovalFailure {
    pub error: String,
    pub effect_uncertain: bool,
}

#[derive(Default)]
pub struct ClientStateUpdate {
    pub snapshot_fence: Option<Arc<dyn crate::coordinator::WriteFence>>,
    pub preferences: Option<ClientPreferences>,
    pub navigation: Option<ClientNavigation>,
    pub active_workspace: Option<octarium_api::WorkspaceKey>,
    pub snapshots: HashMap<
        WorkspaceId,
        (
            WorkspaceSnapshot,
            Vec<SessionId>,
            Option<octarium_api::commands::CapturedRegistryAuthority>,
        ),
    >,
    pub syntax_light: Option<Option<String>>,
    pub syntax_dark: Option<Option<String>>,
    pub fonts: Option<octarium_domain::settings::fonts::FontPreferences>,
    pub shortcuts: octarium_domain::settings::shortcuts::ShortcutPatch,
    pub materials: Option<octarium_domain::settings::material::MaterialPreferences>,
    pub file_tree: Option<octarium_domain::settings::file_tree::FileTreePreferences>,
    pub file_languages: HashMap<(WorkspaceId, WorkspaceFileId), FileLanguagePatch>,
    pub workspace_removals: Vec<ClientWorkspaceRemoval>,
}

/// Construct with `ClientPreferenceStore::remote_file_language_patch` (or the
/// paired-store helper in `octarium-store`), which resolves aliases and
/// verifies the service root against the addressed registry.
#[derive(Clone, Debug)]
pub struct FileLanguagePatch {
    pub workspace_id: WorkspaceId,
    pub file_id: WorkspaceFileId,
    pub project_id: ProjectId,
    pub language_id: Option<String>,
}

impl FileLanguagePatch {
    pub fn from_validated(
        workspace_id: WorkspaceId,
        file_id: WorkspaceFileId,
        project_id: ProjectId,
        language_id: Option<String>,
    ) -> Self {
        Self {
            workspace_id,
            file_id,
            project_id,
            language_id,
        }
    }

    pub fn workspace_id(&self) -> &WorkspaceId {
        &self.workspace_id
    }
    pub fn file_id(&self) -> &WorkspaceFileId {
        &self.file_id
    }
    pub fn language_id(&self) -> Option<&str> {
        self.language_id.as_deref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientPreferenceError {
    /// No activation manifest is published, or the generation directory is
    /// missing, so there is nowhere to write.
    NotActivated,
    /// The client document failed version, generation, locale or registry
    /// validation.
    Client(ClientStateError),
    /// The document could not be read or written.
    Io(String),
    /// The read document did not decode, or could not be encoded for the write.
    Encoding(String),
}

impl std::fmt::Display for ClientPreferenceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotActivated => formatter.write_str("no activated client-state document"),
            Self::Client(error) => write!(formatter, "client-state validation failed: {error}"),
            Self::Io(detail) => write!(formatter, "client-state I/O failed: {detail}"),
            Self::Encoding(detail) => {
                write!(formatter, "client-state encoding failed: {detail}")
            }
        }
    }
}

impl std::error::Error for ClientPreferenceError {}

impl From<ClientStateError> for ClientPreferenceError {
    fn from(error: ClientStateError) -> Self {
        Self::Client(error)
    }
}

/// Reads and rewrites the activated client document for one generation.
///
/// Both the store and its [`ClientPreferences`] load share the validated-pair
/// invariant: the backend registry view is read first, then the client document
/// is validated against it. A write applies the change to a fully loaded,
/// validated document, so a partial or invalid file is never overwritten with
/// fabricated defaults.
mod remote;

#[derive(Clone, Debug)]
pub struct ClientPreferenceStore {
    paths: SplitStorePaths,
    generation: String,
    /// A detached client document uses daemon readback for validation only.
    /// It never opens the backend generation or its activation manifest.
    remote: Option<remote::RemoteClientStore>,
    /// Device-local preference document for clients without a local daemon.
    local: Option<remote::LocalClientStore>,
    /// Backend-side paired split-store hook injected by `octarium-store`.
    paired: Option<Arc<dyn PairedBackendAccess>>,
}

impl ClientPreferenceStore {
    pub fn with_paired(
        paths: SplitStorePaths,
        generation: impl Into<String>,
        paired: Arc<dyn PairedBackendAccess>,
    ) -> Self {
        Self {
            paths,
            generation: generation.into(),
            remote: None,
            local: None,
            paired: Some(paired),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    pub fn apply_captured_removal(
        &self,
        captured: &CapturedClientWorkspaceRemoval,
    ) -> Result<(), ClientRemovalFailure> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(gate) = &captured.before_write {
            let gate = gate.lock().unwrap();
            gate.0.send(()).unwrap();
            let _ = gate.1.recv_timeout(std::time::Duration::from_secs(2));
        }
        let refuse = |error: String| ClientRemovalFailure {
            error,
            effect_uncertain: false,
        };
        let _write = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| refuse("split-state write lock poisoned".into()))?;
        if std::time::Instant::now() >= captured.deadline {
            return Err(refuse("Original client removal deadline exceeded".into()));
        }
        let expected = &captured.authority;
        // A detached client compares the daemon's captured authority, never a
        // local activation manifest or a synthesized revision-zero projection.
        let backend = if let Some(remote) = &self.remote {
            let read = remote.removal_authority.as_ref().ok_or_else(|| {
                refuse("remote removal requires daemon-captured registry authority".into())
            })?;
            let current = read().map_err(refuse)?;
            if &current != expected {
                return Err(refuse(
                    "Original client removal registry authority changed".into(),
                ));
            }
            let mut projection =
                RegistryProjection::new(self.generation.clone(), current.backend_id);
            projection.revision = current.revision;
            projection.projects = current.projects;
            projection.workspaces = current.workspaces;
            projection
        } else if let Some(paired) = &self.paired {
            paired.read_for_removal(expected).map_err(refuse)?
        } else {
            return Err(refuse("paired backend store is unavailable".into()));
        };
        let removal = &captured.removal;
        let ids: std::collections::HashSet<_> = removal.workspaces.iter().collect();
        if removal.backend_id != backend.backend_id
            || ids.len() != removal.workspaces.len()
            || removal
                .workspaces
                .iter()
                .any(|id| !backend.workspaces.contains_key(id))
            || removal.projects.iter().any(|id| {
                !backend.projects.contains_key(id)
                    || backend
                        .workspaces
                        .values()
                        .any(|row| &row.project_id == id && !ids.contains(&row.id))
            })
        {
            return Err(refuse("Captured client removal target differs".into()));
        }
        let mut client = self
            .read_validated_client()
            .map_err(|e| refuse(e.to_string()))?;
        let entry = client
            .backends
            .iter_mut()
            .find(|entry| entry.backend_id == removal.backend_id)
            .ok_or_else(|| refuse("Original client backend absent".into()))?;
        entry
            .project_order
            .retain(|id| !removal.projects.contains(id));
        entry.workspace_order.retain(|id| !ids.contains(id));
        entry.snapshots.retain(|id, _| !ids.contains(id));
        entry.file_languages.retain(|id, _| !ids.contains(id));
        if client
            .active_workspace
            .as_ref()
            .is_some_and(|key| key.backend == removal.backend_id && ids.contains(&key.workspace))
        {
            client.active_workspace = None;
        }
        client
            .validate_against_registry(&backend)
            .map_err(|e| refuse(e.to_string()))?;
        if std::time::Instant::now() >= captured.deadline {
            return Err(refuse(
                "Original client removal deadline exceeded before write".into(),
            ));
        }
        write_client_state_atomic(&self.client_state_path(), &client).map_err(|e| {
            ClientRemovalFailure {
                error: e.to_string(),
                effect_uncertain: true,
            }
        })?;
        Ok(())
    }

    /// Backend namespace validated by this writer's bootstrap.
    pub fn backend_id(&self) -> Result<octarium_api::BackendId, ClientPreferenceError> {
        if let Some(local) = &self.local {
            return Ok(local.backend.clone());
        }
        Ok(self.read_backend()?.backend_id)
    }

    pub fn generation(&self) -> &str {
        &self.generation
    }

    pub fn client_state_path(&self) -> std::path::PathBuf {
        if let Some(remote) = &self.remote {
            remote.path.clone()
        } else if let Some(local) = &self.local {
            local.path.clone()
        } else {
            self.paths.client_state_path(&self.generation)
        }
    }

    /// File drafts in this client's existing generation and namespace. The
    /// caller supplies its captured backend/workspace scope; no source-file IO
    /// or store activation occurs while constructing this adapter.
    pub fn file_drafts(
        &self,
        scope: octarium_api::DraftScope,
    ) -> crate::drafts::GenerationDraftStore {
        crate::drafts::GenerationDraftStore::new(self.paths.clone(), self.generation.clone(), scope)
    }

    /// Load and validate the activated client preferences.
    ///
    /// This reads the pair and rejects an unsupported version, a generation
    /// mismatch or an invalid locale before returning anything, so a caller
    /// cannot hydrate from a partial document.
    pub fn load(&self) -> Result<ClientPreferences, ClientPreferenceError> {
        let client = self.read_validated_client()?;
        Ok(ClientPreferences::new(
            client.appearance,
            client.theme_preset,
            client.locale_override,
        ))
    }

    /// Hydrate only from the validated addressed pair. Missing theme resources
    /// do not invalidate opaque selections; the resource engine owns fallback.
    pub fn load_syntax_themes(&self) -> Result<SyntaxThemePreferences, ClientPreferenceError> {
        Ok(self.read_validated_client()?.syntax_themes)
    }

    pub fn load_shortcuts(
        &self,
    ) -> Result<octarium_domain::settings::shortcuts::ShortcutPreferences, ClientPreferenceError>
    {
        Ok(self.read_validated_client()?.shortcuts)
    }

    pub fn apply_shortcut_patch(
        &self,
        shortcuts: octarium_domain::settings::shortcuts::ShortcutPatch,
    ) -> Result<(), ClientPreferenceError> {
        self.apply_update(&ClientStateUpdate {
            shortcuts,
            ..Default::default()
        })
    }

    pub fn load_fonts(
        &self,
    ) -> Result<octarium_domain::settings::fonts::FontPreferences, ClientPreferenceError> {
        Ok(self.read_validated_client()?.fonts)
    }

    pub fn load_file_tree(
        &self,
    ) -> Result<octarium_domain::settings::file_tree::FileTreePreferences, ClientPreferenceError>
    {
        Ok(self.read_validated_client()?.file_tree)
    }

    pub fn apply_file_tree(
        &self,
        preferences: octarium_domain::settings::file_tree::FileTreePreferences,
    ) -> Result<(), ClientPreferenceError> {
        self.apply_update(&ClientStateUpdate {
            file_tree: Some(preferences),
            ..Default::default()
        })
    }

    pub fn apply_fonts(
        &self,
        fonts: octarium_domain::settings::fonts::FontPreferences,
    ) -> Result<(), ClientPreferenceError> {
        self.apply_update(&ClientStateUpdate {
            fonts: Some(fonts),
            ..Default::default()
        })
    }

    pub fn load_materials(
        &self,
    ) -> Result<octarium_domain::settings::material::MaterialPreferences, ClientPreferenceError>
    {
        Ok(self.read_validated_client()?.materials)
    }

    pub fn apply_materials(
        &self,
        materials: octarium_domain::settings::material::MaterialPreferences,
    ) -> Result<(), ClientPreferenceError> {
        self.apply_update(&ClientStateUpdate {
            materials: Some(materials),
            ..Default::default()
        })
    }

    /// Missing/removed files retain overrides. No filesystem reads or repair
    /// occur during hydration; live file identity is resolved before lookup.
    pub fn load_file_languages(
        &self,
        workspace: &WorkspaceId,
    ) -> Result<FileLanguageOverrides, ClientPreferenceError> {
        let (client, backend) = self.read_validated_pair()?;
        if !backend.workspaces.contains_key(workspace) {
            return Err(ClientStateError::FileLanguageWithoutWorkspace.into());
        }
        Ok(client
            .backends
            .iter()
            .find(|entry| entry.backend_id == backend.backend_id)
            .and_then(|entry| entry.file_languages.get(workspace))
            .cloned()
            .unwrap_or_default())
    }

    pub fn apply_syntax_theme_patch(
        &self,
        patch: SyntaxThemePatch,
    ) -> Result<(), ClientPreferenceError> {
        let mut update = ClientStateUpdate::default();
        match patch {
            SyntaxThemePatch::Light(id) => update.syntax_light = Some(id),
            SyntaxThemePatch::Dark(id) => update.syntax_dark = Some(id),
        }
        self.apply_update(&update)
    }

    /// Validate an override on a background worker using only daemon authority.
    /// No local workspace service or filesystem path is opened by this method.
    pub fn remote_file_language_patch(
        &self,
        workspace: &WorkspaceId,
        path: impl AsRef<Path>,
        language_id: Option<String>,
    ) -> Result<FileLanguagePatch, ClientPreferenceError> {
        let remote = self.remote.as_ref().ok_or_else(|| {
            ClientPreferenceError::Encoding(
                "daemon identity resolution requires a detached client store".into(),
            )
        })?;
        let (_, backend) = self.read_validated_pair()?;
        let definition = backend
            .workspaces
            .get(workspace)
            .ok_or(ClientStateError::FileLanguageWithoutWorkspace)?;
        let path = path.as_ref();
        let candidate = if path.is_absolute() {
            WorkspaceFileId::from_absolute_path(path)
        } else {
            WorkspaceFileId::new(path)
        }
        .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))?;
        let resolve = remote.file_identity.as_ref().ok_or_else(|| {
            ClientPreferenceError::Encoding("daemon file identity resolver is unavailable".into())
        })?;
        let file_id = resolve(workspace, &candidate).map_err(ClientPreferenceError::Encoding)?;
        let mut checked = FileLanguageOverrides::default();
        checked
            .set(file_id.clone(), language_id.clone())
            .map_err(ClientPreferenceError::Encoding)?;
        Ok(FileLanguagePatch {
            workspace_id: workspace.clone(),
            file_id,
            project_id: definition.project_id.clone(),
            language_id,
        })
    }

    pub fn apply_file_language_patch(
        &self,
        patch: FileLanguagePatch,
    ) -> Result<(), ClientPreferenceError> {
        let mut update = ClientStateUpdate::default();
        update
            .file_languages
            .insert((patch.workspace_id.clone(), patch.file_id.clone()), patch);
        self.apply_update(&update)
    }

    /// Apply the given preferences to the activated client document.
    ///
    /// The existing document is loaded and validated against the backend
    /// document, the three client-global fields are replaced, the result is
    /// revalidated, and the same `client-state-v4.json` is atomically replaced.
    /// Every other field (selection, ordering and snapshots) retains its value
    /// from the document read for this write.
    pub fn apply(
        &self,
        preferences: &ClientPreferences,
    ) -> Result<ClientPreferences, ClientPreferenceError> {
        self.apply_update(&ClientStateUpdate {
            preferences: Some(preferences.clone()),
            navigation: None,
            snapshots: HashMap::new(),
            ..ClientStateUpdate::default()
        })?;
        Ok(preferences.clone())
    }

    pub fn apply_update(&self, update: &ClientStateUpdate) -> Result<(), ClientPreferenceError> {
        if let Some(local) = &self.local {
            if !update.file_languages.is_empty()
                || update.navigation.is_some()
                || update.active_workspace.is_some()
                || !update.snapshots.is_empty()
                || !update.workspace_removals.is_empty()
            {
                return Err(ClientPreferenceError::Encoding(
                    "backend-scoped preference updates require a daemon registry".into(),
                ));
            }
            let _write_guard = crate::SPLIT_STORE_WRITE_LOCK.write().map_err(|_| {
                ClientPreferenceError::Io("split-state write lock is poisoned".into())
            })?;
            let mut client = self.read_device_local(local)?;
            if let Some(preferences) = &update.preferences {
                client.appearance = preferences.appearance;
                client.theme_preset = preferences.theme_preset;
                client.locale_override = preferences.locale_override.clone();
            }
            if let Some(id) = &update.syntax_light {
                client.syntax_themes.light = id.clone();
            }
            if let Some(id) = &update.syntax_dark {
                client.syntax_themes.dark = id.clone();
            }
            client.shortcuts.apply(&update.shortcuts);
            if let Some(fonts) = &update.fonts {
                client.fonts = fonts.clone();
            }
            if let Some(materials) = update.materials {
                client.materials = materials;
            }
            if let Some(preferences) = update.file_tree {
                client.file_tree = preferences;
            }
            client.validate_local()?;
            write_client_state_atomic(&local.path, &client)?;
            return Ok(());
        }
        let remote_backend = self
            .remote
            .as_ref()
            .map(|remote| remote.registry_projection(&self.generation))
            .transpose()?;
        let _write_guard = crate::SPLIT_STORE_WRITE_LOCK
            .write()
            .map_err(|_| ClientPreferenceError::Io("split-state write lock is poisoned".into()))?;
        let (mut client, backend) = match remote_backend {
            Some(projection) => self.read_validated_pair_with_backend(projection)?,
            None => self.read_validated_pair()?,
        };
        if let Some(preferences) = &update.preferences {
            client.appearance = preferences.appearance;
            client.theme_preset = preferences.theme_preset;
            client.locale_override = preferences.locale_override.clone();
        }
        if let Some(id) = &update.syntax_light {
            client.syntax_themes.light = id.clone();
        }
        if let Some(id) = &update.syntax_dark {
            client.syntax_themes.dark = id.clone();
        }
        client.shortcuts.apply(&update.shortcuts);
        if let Some(fonts) = &update.fonts {
            client.fonts = fonts.clone();
        }
        if let Some(materials) = update.materials {
            client.materials = materials;
        }
        if let Some(preferences) = update.file_tree {
            client.file_tree = preferences;
        }
        // Revalidate the candidate against the backend registry before the
        // write, so a caller cannot durably publish an invalid locale.
        // A detached update uses the same registry view to reconcile existing
        // references and validate the candidate.
        let mut backend = if self.remote.is_some() {
            backend
        } else {
            self.read_backend()?
        };
        let original_backend = backend.clone();
        if update
            .workspace_removals
            .iter()
            .any(|removal| removal.backend_id != backend.backend_id)
        {
            return Err(ClientStateError::UnknownActiveBackend.into());
        }
        let removed = |id: &WorkspaceId| {
            update
                .workspace_removals
                .iter()
                .any(|removal| removal.workspaces.contains(id))
        };
        for patch in update.file_languages.values() {
            if removed(&patch.workspace_id) {
                continue;
            }
            let definition = backend
                .workspaces
                .get(&patch.workspace_id)
                .ok_or(ClientStateError::FileLanguageWithoutWorkspace)?;
            if definition.project_id != patch.project_id {
                return Err(ClientStateError::WorkspaceKeyMismatch.into());
            }
            if let Some(paired) = &self.paired {
                let resolved = paired.resolve_file_identity(
                    &patch.workspace_id,
                    definition.root(),
                    &patch.file_id,
                )?;
                if resolved != patch.file_id {
                    return Err(ClientStateError::WorkspaceKeyMismatch.into());
                }
            } else if let Some(remote) = &self.remote {
                let resolve = remote.file_identity.as_ref().ok_or_else(|| {
                    ClientPreferenceError::Encoding(
                        "daemon file identity resolver is unavailable".into(),
                    )
                })?;
                let resolved = resolve(&patch.workspace_id, &patch.file_id)
                    .map_err(ClientPreferenceError::Encoding)?;
                if resolved != patch.file_id {
                    return Err(ClientStateError::WorkspaceKeyMismatch.into());
                }
            } else {
                return Err(ClientPreferenceError::Encoding(
                    "paired backend store is unavailable".into(),
                ));
            }
            let entry = client
                .backends
                .iter_mut()
                .find(|entry| entry.backend_id == backend.backend_id)
                .ok_or(ClientStateError::UnknownActiveBackend)?;
            let overrides = entry
                .file_languages
                .entry(patch.workspace_id.clone())
                .or_default();
            overrides
                .set(patch.file_id.clone(), patch.language_id.clone())
                .map_err(ClientPreferenceError::Encoding)?;
            if overrides.is_empty() {
                entry.file_languages.remove(&patch.workspace_id);
            }
        }
        if let Some(navigation) = &update.navigation {
            if navigation.backend_id != backend.backend_id
                || navigation
                    .active_workspace
                    .as_ref()
                    .is_some_and(|key| key.backend != backend.backend_id)
            {
                return Err(ClientStateError::UnknownActiveBackend.into());
            }
            let entry = client
                .backends
                .iter_mut()
                .find(|entry| entry.backend_id == navigation.backend_id)
                .ok_or(ClientStateError::UnknownActiveBackend)?;
            entry.project_order = navigation.project_order.clone();
            entry.workspace_order = navigation.workspace_order.clone();
            client.active_workspace = navigation.active_workspace.clone();
        }
        if let Some(key) = &update.active_workspace {
            if key.backend != backend.backend_id {
                return Err(ClientStateError::UnknownActiveBackend.into());
            }
            if !backend.workspaces.contains_key(&key.workspace) {
                return Err(ClientStateError::UnknownActiveWorkspace.into());
            }
            client.active_workspace = Some(key.clone());
        }
        let mut pending_assignments: Vec<(WorkspaceId, SessionId)> = Vec::new();
        if !update.snapshots.is_empty() {
            let entry = client
                .backends
                .iter_mut()
                .find(|entry| entry.backend_id == backend.backend_id)
                .ok_or(ClientStateError::UnknownActiveBackend)?;
            for (id, (snapshot, owned_sessions, authority)) in &update.snapshots {
                if removed(id) {
                    continue;
                }
                // Layout patches never move another workspace's resources or
                // resurrect membership after their admission authority changed.
                for session in owned_sessions {
                    match backend.session_owner(session) {
                        Some(owner) if owner == id => {
                            if let Some(captured) = authority.as_ref()
                                && (captured.backend_id != original_backend.backend_id
                                    || captured.generation != original_backend.generation
                                    || captured.session_epochs.get(session).copied().unwrap_or(0)
                                        != original_backend
                                            .session_epochs
                                            .get(session)
                                            .copied()
                                            .unwrap_or(0))
                            {
                                return Err(ClientPreferenceError::Encoding(
                                    "snapshot membership incarnation changed".into(),
                                ));
                            }
                        }
                        Some(_) => return Err(ClientStateError::WorkspaceKeyMismatch.into()),
                        None => {
                            if self.remote.is_some() {
                                return Err(ClientPreferenceError::Encoding(
                                    "snapshot session membership must be admitted by the daemon"
                                        .into(),
                                ));
                            }
                            let current = authority.as_ref().is_some_and(|captured| {
                                captured.backend_id == original_backend.backend_id
                                    && captured.generation == original_backend.generation
                                    && captured.revision == original_backend.revision
                                    && captured.projects == original_backend.projects
                                    && captured.workspaces == original_backend.workspaces
                            });
                            if !current {
                                return Err(ClientPreferenceError::Encoding(
                                    "snapshot admission authority changed".into(),
                                ));
                            }
                            let row = backend
                                .workspaces
                                .get_mut(id)
                                .ok_or(ClientStateError::SnapshotWithoutWorkspace)?;
                            if !row.session_ids.contains(session) {
                                row.session_ids.push(session.clone());
                            }
                            pending_assignments.push((id.clone(), session.clone()));
                        }
                    }
                }
                entry.snapshots.insert(id.clone(), snapshot.clone());
            }
        }
        for removal in &update.workspace_removals {
            let entry = client
                .backends
                .iter_mut()
                .find(|entry| entry.backend_id == removal.backend_id)
                .ok_or(ClientStateError::UnknownActiveBackend)?;
            entry
                .project_order
                .retain(|id| !removal.projects.contains(id));
            entry
                .workspace_order
                .retain(|id| !removal.workspaces.contains(id));
            entry
                .snapshots
                .retain(|id, _| !removal.workspaces.contains(id));
            entry
                .file_languages
                .retain(|id, _| !removal.workspaces.contains(id));
            if client.active_workspace.as_ref().is_some_and(|key| {
                key.backend == removal.backend_id && removal.workspaces.contains(&key.workspace)
            }) {
                client.active_workspace = None;
            }
        }
        client.validate_against_registry(&backend)?;
        if !pending_assignments.is_empty() {
            debug_assert!(self.remote.is_none());
            let paired = self.paired.as_ref().ok_or_else(|| {
                ClientPreferenceError::Encoding("paired backend store is unavailable".into())
            })?;
            let previous = self.read_validated_client()?;
            previous.validate_against_registry(&backend)?;
            paired.publish_session_assignments(&pending_assignments, &previous)?;
        }
        write_client_state_atomic(&self.client_state_path(), &client)?;
        Ok(())
    }

    pub fn read_validated_client(&self) -> Result<ClientStateV4, ClientPreferenceError> {
        if let Some(local) = &self.local {
            return self.read_device_local(local);
        }
        self.read_validated_pair().map(|(client, _)| client)
    }

    pub fn read_validated_pair(
        &self,
    ) -> Result<(ClientStateV4, RegistryProjection), ClientPreferenceError> {
        let backend = self.read_backend()?;
        self.read_validated_pair_with_backend(backend)
    }

    fn read_validated_pair_with_backend(
        &self,
        backend: RegistryProjection,
    ) -> Result<(ClientStateV4, RegistryProjection), ClientPreferenceError> {
        let mut client: ClientStateV4 = read_document(&self.client_state_path())?;
        if client.generation != self.generation || backend.generation != self.generation {
            return Err(ClientPreferenceError::Encoding(
                "activated generation does not match the client document".to_owned(),
            ));
        }
        if self
            .remote
            .as_ref()
            .is_some_and(|remote| remote.full_registry)
        {
            client.prune_missing_registry_references(&backend)?;
        }
        client.validate_against_registry(&backend)?;
        Ok((client, backend))
    }

    fn read_backend(&self) -> Result<RegistryProjection, ClientPreferenceError> {
        if let Some(remote) = &self.remote {
            return remote.registry_projection(&self.generation);
        }
        if let Some(paired) = &self.paired {
            return paired.read_backend();
        }
        Err(ClientPreferenceError::NotActivated)
    }
}

fn read_document<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ClientPreferenceError> {
    serde_json::from_slice(&read_document_bytes(path)?)
        .map_err(|error| ClientPreferenceError::Encoding(error.to_string()))
}

fn read_document_bytes(path: &Path) -> Result<Vec<u8>, ClientPreferenceError> {
    read_document_bytes_bounded(path, MAX_METADATA_BYTES)
}

fn read_document_bytes_bounded(
    path: &Path,
    limit: usize,
) -> Result<Vec<u8>, ClientPreferenceError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ClientPreferenceError::NotActivated);
        }
        Err(error) => return Err(ClientPreferenceError::Io(error.to_string())),
    };
    if file
        .metadata()
        .map_err(|error| ClientPreferenceError::Io(error.to_string()))?
        .len()
        > limit as u64
    {
        return Err(ClientPreferenceError::Encoding(format!(
            "{} exceeds {limit} bytes",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ClientPreferenceError::Io(error.to_string()))?;
    if bytes.len() > limit {
        return Err(ClientPreferenceError::Encoding(format!(
            "{} exceeds {limit} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

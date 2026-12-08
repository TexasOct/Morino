//! One-way migration from the legacy combined v3 document into split
//! client/backend generation records.
//!
//! Publication is transactional: both documents and the copied drafts are
//! written and synced, the generation directory is synced, and only then is the
//! root activation manifest published by a synced temp-file rename. Before that
//! publication the original v3 document and `drafts-v1` remain the selected
//! input, so an interrupted or failed migration can never adopt partial state.

use std::{
    fs,
    path::{Path, PathBuf},
};

use octarium_api::{BackendId, DraftScope};

use crate::persistence::{
    ActivationV1, BackendStateError, BackendStateV2, ClientBackendState, ClientStateError,
    ClientStateV4, DraftStore, GenerationDraftStore, MAX_METADATA_BYTES, SplitStorePaths,
    UiMetadataStore, UiStateV3, copy_workspace_drafts, prepare_client_draft_dir,
    prepare_client_draft_session_dir, valid_generation_name,
};

const NEW_DOCUMENT_LIMIT: usize = MAX_METADATA_BYTES;

/// A fully validated generation ready to be published, or already published.
#[derive(Clone, Debug)]
pub struct PublishedGeneration {
    pub generation: String,
    pub backend_state: BackendStateV2,
    pub client_state: ClientStateV4,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MigrationError {
    InvalidGeneration,
    AlreadyActivated(String),
    SourceUnreadable(String),
    Encoding(String),
    BackendValidation(BackendStateError),
    ClientValidation(ClientStateError),
    Draft(String),
    Io(String),
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(detail) => write!(formatter, "migration I/O failed: {detail}"),
            Self::SourceUnreadable(detail) => {
                write!(formatter, "legacy metadata is unreadable: {detail}")
            }
            Self::Encoding(detail) => write!(formatter, "migration encoding failed: {detail}"),
            Self::Draft(detail) => write!(formatter, "draft migration failed: {detail}"),
            Self::AlreadyActivated(generation) => {
                write!(formatter, "generation {generation} is already activated")
            }
            other => write!(formatter, "{other:?}"),
        }
    }
}

impl std::error::Error for MigrationError {}

/// Prepare both split documents from a validated v3 document.
///
/// `generation` must be a fresh name that is not already activated. The split
/// reuses the v3 project/workspace maps and every neutral dock snapshot, moves
/// appearance/theme/locale/selection to the client document, and derives the
/// per-backend ordering from the v3 document's existing order vectors.
pub fn plan_generation(
    source: &UiStateV3,
    generation: impl Into<String>,
    backend_id: BackendId,
) -> Result<PublishedGeneration, MigrationError> {
    let generation = generation.into();
    if !valid_generation_name(&generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    let mut backend_state = BackendStateV2::new(generation.clone(), backend_id.clone());
    backend_state.projects = source.projects.clone();
    backend_state.workspaces = source.workspaces.clone();
    backend_state.preserve_legacy_workspace_names();
    backend_state.revision = 0;
    backend_state
        .validate()
        .map_err(MigrationError::BackendValidation)?;

    let client_state = ClientStateV4 {
        version: crate::persistence::CLIENT_STATE_VERSION,
        generation: generation.clone(),
        appearance: source.appearance,
        theme_preset: source.theme_preset,
        locale_override: source.locale_override.clone(),
        syntax_themes: Default::default(),
        fonts: Default::default(),
        shortcuts: Default::default(),
        materials: Default::default(),
        file_tree: Default::default(),
        active_workspace: source.active_workspace.clone().map(|workspace| {
            octarium_api::WorkspaceKey {
                backend: backend_id.clone(),
                workspace,
            }
        }),
        backends: vec![ClientBackendState {
            backend_id,
            project_order: source.project_order.clone(),
            workspace_order: source.workspace_order.clone(),
            snapshots: source.snapshots.clone(),
            file_languages: Default::default(),
        }],
    };
    client_state
        .validate(&backend_state)
        .map_err(MigrationError::ClientValidation)?;
    client_state
        .validate_against_registry(&backend_state)
        .map_err(MigrationError::ClientValidation)?;
    Ok(PublishedGeneration {
        generation,
        backend_state,
        client_state,
    })
}

/// Options controlling where a migration reads and writes.
pub struct MigrationRequest<'a> {
    pub metadata_store: &'a UiMetadataStore,
    pub draft_store: &'a DraftStore,
    pub paths: SplitStorePaths,
    pub generation: String,
    pub backend_id: BackendId,
}

/// Outcome of one migration attempt.
#[derive(Clone, Debug)]
pub enum MigrationOutcome {
    /// The pair was written, validated, and the activation manifest published.
    Activated(Box<PublishedGeneration>),
    /// The already-published generation matches this request; nothing changed.
    AlreadyActive(Box<PublishedGeneration>),
}

/// Read the legacy document, build the split pair, copy drafts, and publish the
/// activation manifest once both documents are durable.
///
/// A missing legacy document migrates the defaults; it does not synthesize a
/// selection from the process directory. Repeated calls with the same fresh
/// generation are idempotent: a generation that is already activated is
/// validated and reported without rewriting it.
pub fn migrate(request: MigrationRequest<'_>) -> Result<MigrationOutcome, MigrationError> {
    let paths = &request.paths;
    if !valid_generation_name(&request.generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    if let Some(existing) = load_activation(paths)? {
        if existing.generation == request.generation {
            let published = read_generation(paths, &existing)?;
            if published.backend_state.backend_id != request.backend_id {
                return Err(MigrationError::BackendValidation(
                    BackendStateError::InvalidProject,
                ));
            }
            return Ok(MigrationOutcome::AlreadyActive(Box::new(published)));
        }
        // A different activated generation is never overwritten.
        return Err(MigrationError::AlreadyActivated(existing.generation));
    }

    let source = request
        .metadata_store
        .load()
        .map_err(|error| MigrationError::SourceUnreadable(error.to_string()))?;
    let published = plan_generation(
        &source,
        request.generation.clone(),
        request.backend_id.clone(),
    )?;

    // The generation directory must not exist yet: fresh names are never reused.
    let generation_dir = paths.generation_dir(&request.generation);
    if generation_dir.exists() {
        return Err(MigrationError::AlreadyActivated(request.generation.clone()));
    }
    fs::create_dir_all(&generation_dir).map_err(io_error)?;

    // Copy every readable legacy draft for every registered workspace into the
    // generation's session-scoped client namespace (most recent session) when
    // one exists, or keep unattributed drafts read-only in the workspace dir.
    for (workspace_id, definition) in &source.workspaces {
        let scope = match definition.session_ids.last() {
            Some(session_id) => {
                prepare_client_draft_session_dir(
                    paths,
                    &request.generation,
                    request.backend_id.as_str(),
                    workspace_id.as_str(),
                    session_id.0.as_str(),
                )
                .map_err(|error| MigrationError::Draft(error.to_string()))?;
                DraftScope::for_session(
                    request.backend_id.clone(),
                    workspace_id.clone(),
                    session_id.clone(),
                )
            }
            None => {
                prepare_client_draft_dir(
                    paths,
                    &request.generation,
                    request.backend_id.as_str(),
                    workspace_id.as_str(),
                )
                .map_err(|error| MigrationError::Draft(error.to_string()))?;
                DraftScope::new(request.backend_id.clone(), workspace_id.clone())
            }
        };
        let destination =
            GenerationDraftStore::new(paths.clone(), request.generation.clone(), scope);
        copy_workspace_drafts(request.draft_store, &destination, workspace_id)
            .map_err(|error| MigrationError::Draft(error.to_string()))?;
    }

    write_generation_backend_state(paths, &request.generation, &published.backend_state)?;
    write_new_document(
        &paths.client_state_path(&request.generation),
        &published.client_state,
    )?;
    sync_dir(&generation_dir)?;

    // Both documents and the copied drafts are durable. Publish activation last.
    publish_activation(
        &paths.activation_path(),
        &ActivationV1::new(request.generation.clone(), request.backend_id.clone()),
    )?;
    Ok(MigrationOutcome::Activated(Box::new(published)))
}

/// Invert [`plan_generation`]: rebuild the legacy client-facing view from an
/// activated split pair.
///
/// This is a read-only projection for hydration. It never writes the legacy
/// document; the activated pair stays the authority and the original `v3` bytes
/// remain the older-binary rollback snapshot.
pub fn client_view_from_published(published: &PublishedGeneration) -> UiStateV3 {
    let backend = &published.backend_state;
    let client = &published.client_state;
    let entry = client
        .backends
        .iter()
        .find(|entry| entry.backend_id == backend.backend_id);
    let mut project_order = entry.map(|e| e.project_order.clone()).unwrap_or_default();
    let mut projects: Vec<_> = backend
        .projects
        .keys()
        .filter(|id| !project_order.contains(id))
        .cloned()
        .collect();
    projects.sort_by(|a, b| a.as_path().cmp(b.as_path()));
    project_order.extend(projects);
    let mut workspace_order = entry.map(|e| e.workspace_order.clone()).unwrap_or_default();
    let mut workspaces: Vec<_> = backend
        .workspaces
        .keys()
        .filter(|id| !workspace_order.contains(id))
        .cloned()
        .collect();
    workspaces.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    workspace_order.extend(workspaces);
    UiStateV3 {
        version: crate::persistence::METADATA_VERSION,
        appearance: client.appearance,
        theme_preset: client.theme_preset,
        locale_override: client.locale_override.clone(),
        active_workspace: client
            .active_workspace
            .as_ref()
            .map(|key| key.workspace.clone()),
        projects: backend.projects.clone(),
        project_order,
        workspaces: backend.workspaces.clone(),
        workspace_order,
        snapshots: entry.map(|e| e.snapshots.clone()).unwrap_or_default(),
    }
}

/// Read and validate an already-published generation without mutating it.
pub fn read_generation(
    paths: &SplitStorePaths,
    activation: &ActivationV1,
) -> Result<PublishedGeneration, MigrationError> {
    activation
        .validate()
        .map_err(|_| MigrationError::InvalidGeneration)?;
    let backend_state =
        read_generation_backend_state(paths, &activation.generation)?.ok_or_else(|| {
            MigrationError::SourceUnreadable(format!(
                "{} is missing",
                paths.backend_state_path(&activation.generation).display()
            ))
        })?;
    let client_state: ClientStateV4 =
        read_new_document(&paths.client_state_path(&activation.generation))?;
    backend_state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    if backend_state.backend_id != activation.backend_id {
        return Err(MigrationError::BackendValidation(
            BackendStateError::InvalidProject,
        ));
    }
    if backend_state.generation != activation.generation
        || client_state.generation != activation.generation
    {
        return Err(MigrationError::InvalidGeneration);
    }
    client_state
        .validate_against_registry(&backend_state)
        .map_err(MigrationError::ClientValidation)?;
    Ok(PublishedGeneration {
        generation: activation.generation.clone(),
        backend_state,
        client_state,
    })
}

/// Load the published activation manifest, if any. A malformed manifest is an
/// I/O-level error so the caller can apply the quarantine policy.
pub fn load_activation(paths: &SplitStorePaths) -> Result<Option<ActivationV1>, MigrationError> {
    match read_optional(&paths.activation_path())? {
        Some(bytes) => {
            let activation: ActivationV1 = decode(&bytes)?;
            activation
                .validate()
                .map_err(|_| MigrationError::InvalidGeneration)?;
            Ok(Some(activation))
        }
        None => Ok(None),
    }
}

/// The default split-store paths beside a metadata store.
pub fn paths_for_metadata_store(store: &UiMetadataStore) -> SplitStorePaths {
    let root = store
        .path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    SplitStorePaths::new(root)
}

fn write_new_document<T: serde::Serialize>(
    destination: &Path,
    value: &T,
) -> Result<(), MigrationError> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    if bytes.len() > NEW_DOCUMENT_LIMIT {
        return Err(MigrationError::Encoding(format!(
            "document exceeds {NEW_DOCUMENT_LIMIT} bytes"
        )));
    }
    write_atomic(destination, &bytes)
}

fn read_new_document<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, MigrationError> {
    let bytes = read_optional(path)?.ok_or_else(|| {
        MigrationError::SourceUnreadable(format!("{} is missing", path.display()))
    })?;
    decode(&bytes)
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, MigrationError> {
    serde_json::from_slice(bytes).map_err(|error| MigrationError::Encoding(error.to_string()))
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, MigrationError> {
    read_optional_bounded(path, MAX_METADATA_BYTES)
}

fn read_optional_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, MigrationError> {
    use std::io::Read as _;
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    if file.metadata().map_err(io_error)?.len() > limit as u64 {
        return Err(MigrationError::SourceUnreadable(format!(
            "{} exceeds {limit} bytes",
            path.display()
        )));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > limit {
        return Err(MigrationError::SourceUnreadable(format!(
            "{} exceeds {limit} bytes",
            path.display()
        )));
    }
    Ok(Some(bytes))
}

/// Publish the activation manifest with a synced temp-file rename, then sync
/// the store root so the rename is durable.
fn publish_activation(destination: &Path, activation: &ActivationV1) -> Result<(), MigrationError> {
    let bytes = serde_json::to_vec_pretty(activation)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    write_atomic(destination, &bytes)
}

fn write_atomic(destination: &Path, bytes: &[u8]) -> Result<(), MigrationError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(io_error)?;
    }
    crate::persistence::base::atomic::write_atomic(destination, bytes)
        .map_err(|error| MigrationError::Io(error.to_string()))
}

fn sync_dir(path: &Path) -> Result<(), MigrationError> {
    #[cfg(unix)]
    {
        fs::File::open(path)
            .map_err(io_error)?
            .sync_all()
            .map_err(io_error)?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn io_error(error: std::io::Error) -> MigrationError {
    MigrationError::Io(error.to_string())
}

/// Outcome of migrating one generation's `backend-state-v1.json` into the
/// three independent S2 shards (`registry`, `bindings`, `naming`).
#[derive(Clone, Debug)]
pub enum BackendShardMigrationOutcome {
    Migrated(Box<BackendStateV2>),
    AlreadySharded(Box<BackendStateV2>),
}

/// Read the activated backend authority for `generation`, preferring the S2
/// shards (`registry`, `bindings`, `naming`) when present and falling back to
/// `backend-state-v1.json` when the generation has not been sharded yet.
///
/// Newer/corrupt or partial shards are never repaired or overwritten. If a
/// direct test fixture bumped `backend-state-v1.json` beyond the shard
/// revision, the higher-revision legacy document is honored without mutating
/// shards on read.
pub fn read_generation_backend_state(
    paths: &SplitStorePaths,
    generation: &str,
) -> Result<Option<BackendStateV2>, MigrationError> {
    if !valid_generation_name(generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    let limit = octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES;
    let reg_bytes = read_optional_bounded(&paths.backend_registry_path(generation), limit)?;
    let bind_bytes = read_optional_bounded(&paths.backend_bindings_path(generation), limit)?;
    let naming_bytes = read_optional_bounded(&paths.backend_naming_path(generation), limit)?;
    let legacy_bytes = read_optional_bounded(&paths.backend_state_path(generation), limit)?;

    let present_shards = usize::from(reg_bytes.is_some())
        + usize::from(bind_bytes.is_some())
        + usize::from(naming_bytes.is_some());
    if present_shards == 3 {
        let sync_digest = fs::read_to_string(paths.backend_shard_sync_digest_path(generation))
            .ok()
            .map(|text| text.trim().to_owned());
        if let Some(bytes) = legacy_bytes.as_deref()
            && sync_digest
                .as_deref()
                .is_some_and(|digest| digest != crate::persistence::hex_digest(bytes))
        {
            return crate::persistence::decode_backend_state(bytes).map(Some);
        }
        let shards = crate::persistence::BackendStateShards {
            registry: crate::persistence::decode_registry_shard(reg_bytes.as_deref().unwrap())?,
            bindings: crate::persistence::decode_bindings_shard(bind_bytes.as_deref().unwrap())?,
            naming: crate::persistence::decode_naming_shard(naming_bytes.as_deref().unwrap())?,
        };
        let sharded = crate::persistence::backend_state_from_shards(shards)?;
        if let Some(bytes) = legacy_bytes.as_deref() {
            let legacy = crate::persistence::decode_backend_state(bytes)?;
            if legacy.revision > sharded.revision {
                return Ok(Some(legacy));
            }
        }
        return Ok(Some(sharded));
    }
    if present_shards > 0 {
        if let Some(bytes) = reg_bytes.as_deref() {
            crate::persistence::decode_registry_shard(bytes)?;
        }
        if let Some(bytes) = bind_bytes.as_deref() {
            crate::persistence::decode_bindings_shard(bytes)?;
        }
        if let Some(bytes) = naming_bytes.as_deref() {
            crate::persistence::decode_naming_shard(bytes)?;
        }
        return Err(MigrationError::SourceUnreadable(
            "incomplete backend state shards".to_owned(),
        ));
    }
    match legacy_bytes {
        Some(bytes) => crate::persistence::decode_backend_state(&bytes).map(Some),
        None => Ok(None),
    }
}

/// Explicitly migrate an existing `backend-state-v1.json` generation into the
/// S2 `registry`, `bindings`, and `naming` shard files after backing up the
/// original monolith to `backend-state-v1.json.v6.bak`.
pub fn migrate_backend_state_to_shards(
    paths: &SplitStorePaths,
    generation: &str,
) -> Result<BackendShardMigrationOutcome, MigrationError> {
    if !valid_generation_name(generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    let limit = octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES;
    let reg_path = paths.backend_registry_path(generation);
    let bind_path = paths.backend_bindings_path(generation);
    let naming_path = paths.backend_naming_path(generation);
    let legacy_path = paths.backend_state_path(generation);
    let backup_path = paths.backend_state_v6_backup_path(generation);

    let reg_bytes = read_optional_bounded(&reg_path, limit)?;
    let bind_bytes = read_optional_bounded(&bind_path, limit)?;
    let naming_bytes = read_optional_bounded(&naming_path, limit)?;
    let present = usize::from(reg_bytes.is_some())
        + usize::from(bind_bytes.is_some())
        + usize::from(naming_bytes.is_some());
    if present == 3 {
        let state = crate::persistence::backend_state_from_shards(
            crate::persistence::BackendStateShards {
                registry: crate::persistence::decode_registry_shard(reg_bytes.as_deref().unwrap())?,
                bindings: crate::persistence::decode_bindings_shard(
                    bind_bytes.as_deref().unwrap(),
                )?,
                naming: crate::persistence::decode_naming_shard(naming_bytes.as_deref().unwrap())?,
            },
        )?;
        if legacy_path.exists()
            && !backup_path.exists()
            && let Some(bytes) = read_optional_bounded(&legacy_path, limit)?
        {
            write_atomic(&backup_path, &bytes)?;
        }
        return Ok(BackendShardMigrationOutcome::AlreadySharded(Box::new(
            state,
        )));
    }
    if present > 0 {
        if let Some(bytes) = reg_bytes.as_deref() {
            crate::persistence::decode_registry_shard(bytes)?;
        }
        if let Some(bytes) = bind_bytes.as_deref() {
            crate::persistence::decode_bindings_shard(bytes)?;
        }
        if let Some(bytes) = naming_bytes.as_deref() {
            crate::persistence::decode_naming_shard(bytes)?;
        }
        return Err(MigrationError::SourceUnreadable(
            "incomplete backend state shards".to_owned(),
        ));
    }

    let legacy_raw = read_optional_bounded(&legacy_path, limit)?.ok_or_else(|| {
        MigrationError::SourceUnreadable(format!("{} is missing", legacy_path.display()))
    })?;
    let state = crate::persistence::decode_backend_state(&legacy_raw)?;
    if !backup_path.exists() {
        write_atomic(&backup_path, &legacy_raw)?;
    }
    let (reg_out, bind_out, naming_out) = encode_backend_shards(&state)?;
    write_shard_triplet_with_rollback(
        &reg_path,
        &reg_out,
        &bind_path,
        &bind_out,
        &naming_path,
        &naming_out,
    )?;
    let _ = write_atomic(
        &paths.backend_shard_sync_digest_path(generation),
        crate::persistence::hex_digest(&legacy_raw).as_bytes(),
    );
    Ok(BackendShardMigrationOutcome::Migrated(Box::new(state)))
}

/// Dual-write one validated backend state across the S2 shards (`registry`,
/// `bindings`, `naming`) and the compatibility `backend-state-v1.json`
/// document. When upgrading an existing un-sharded V6 generation, backs up
/// `backend-state-v1.json` to `backend-state-v1.json.v6.bak` first.
pub fn write_generation_backend_state(
    paths: &SplitStorePaths,
    generation: &str,
    state: &BackendStateV2,
) -> Result<(), MigrationError> {
    if !valid_generation_name(generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    let limit = octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES;
    let legacy_bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    if legacy_bytes.len() > limit {
        return Err(MigrationError::Encoding(
            "backend registry exceeds byte budget".to_owned(),
        ));
    }
    let (reg_out, bind_out, naming_out) = encode_backend_shards(state)?;

    let legacy_path = paths.backend_state_path(generation);
    let backup_path = paths.backend_state_v6_backup_path(generation);
    let reg_path = paths.backend_registry_path(generation);
    let bind_path = paths.backend_bindings_path(generation);
    let naming_path = paths.backend_naming_path(generation);

    let previous_legacy = read_optional_bounded(&legacy_path, limit).ok().flatten();
    if let Some(previous) = previous_legacy.as_deref()
        && (!reg_path.exists() || !bind_path.exists() || !naming_path.exists())
        && !backup_path.exists()
    {
        write_atomic(&backup_path, previous)?;
    }

    // Write legacy monolith first so directory-permission failures on the
    // generation root reject before any shard directory is modified.
    write_atomic(&legacy_path, &legacy_bytes)?;
    if let Err(error) = write_shard_triplet_with_rollback(
        &reg_path,
        &reg_out,
        &bind_path,
        &bind_out,
        &naming_path,
        &naming_out,
    ) {
        if let Some(previous) = previous_legacy {
            let _ = write_atomic(&legacy_path, &previous);
        }
        return Err(error);
    }
    let _ = write_atomic(
        &paths.backend_shard_sync_digest_path(generation),
        crate::persistence::hex_digest(&legacy_bytes).as_bytes(),
    );
    Ok(())
}

/// Registry, bindings and naming shard bytes, in write order.
type BackendShardBytes = (Vec<u8>, Vec<u8>, Vec<u8>);

fn encode_backend_shards(state: &BackendStateV2) -> Result<BackendShardBytes, MigrationError> {
    let shards = crate::persistence::shards_from_backend_state(state);
    let limit = octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES;
    let reg = serde_json::to_vec_pretty(&shards.registry)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    let bind = serde_json::to_vec_pretty(&shards.bindings)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    let naming = serde_json::to_vec_pretty(&shards.naming)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    if reg.len() > limit || bind.len() > limit || naming.len() > limit {
        return Err(MigrationError::Encoding(
            "backend shard exceeds byte budget".to_owned(),
        ));
    }
    Ok((reg, bind, naming))
}

fn write_shard_triplet_with_rollback(
    reg_path: &Path,
    reg_bytes: &[u8],
    bind_path: &Path,
    bind_bytes: &[u8],
    naming_path: &Path,
    naming_bytes: &[u8],
) -> Result<(), MigrationError> {
    let prev_reg = fs::read(reg_path).ok();
    let prev_bind = fs::read(bind_path).ok();
    write_atomic(reg_path, reg_bytes)?;
    if let Err(error) = write_atomic(bind_path, bind_bytes) {
        restore_or_remove(reg_path, prev_reg.as_deref());
        return Err(error);
    }
    if let Err(error) = write_atomic(naming_path, naming_bytes) {
        restore_or_remove(bind_path, prev_bind.as_deref());
        restore_or_remove(reg_path, prev_reg.as_deref());
        return Err(error);
    }
    Ok(())
}

fn restore_or_remove(path: &Path, previous: Option<&[u8]>) {
    match previous {
        Some(bytes) => {
            let _ = write_atomic(path, bytes);
        }
        None => {
            let _ = fs::remove_file(path);
        }
    }
}

/// Durably write one backend-state document to its generation path, reusing the
/// same synced temp-file + atomic-rename protocol as activation publication.
pub fn write_backend_state_atomic(
    path: &Path,
    state: &BackendStateV2,
) -> Result<(), MigrationError> {
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    if bytes.len() > octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES {
        return Err(MigrationError::Encoding(
            "backend registry exceeds byte budget".to_owned(),
        ));
    }
    write_atomic(path, &bytes)
}

/// Durably replace one client-state document at its generation path, reusing
/// the same synced temp-file + atomic-rename protocol as activation
/// publication.
///
/// This rewrites the *same* `client-state-v4.json` in place. It never creates a
/// generation, never touches `backend-state-v1.json`, and never publishes an
/// activation manifest, so an appearance/locale change cannot disturb the
/// activated pair.
pub fn write_client_state_atomic(path: &Path, state: &ClientStateV4) -> Result<(), MigrationError> {
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    if bytes.len() > NEW_DOCUMENT_LIMIT {
        return Err(MigrationError::Encoding(format!(
            "document exceeds {NEW_DOCUMENT_LIMIT} bytes"
        )));
    }
    write_atomic(path, &bytes)
}

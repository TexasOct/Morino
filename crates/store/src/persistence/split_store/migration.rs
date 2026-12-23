//! Split-store generation bootstrap, activation manifest, and S2 shard I/O.
//!
//! Publication is transactional: the S2 shards (`registry`, `bindings`,
//! `naming`) are written and synced, the generation directory is synced, and
//! only then is the root activation manifest published by a synced temp-file
//! rename.

use std::{
    fmt::{Display, Formatter},
    fs,
    io::ErrorKind,
    path::Path,
};

use octarium_api::{BackendId, workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES};

use crate::persistence::{
    ActivationV1, BackendState, BackendStateError, BackendStateShards, ClientStateError,
    MAX_METADATA_BYTES, SplitStorePaths, valid_generation_name,
};

/// A fully validated published backend generation.
#[derive(Clone, Debug)]
pub struct PublishedGeneration {
    pub generation: String,
    pub backend_state: BackendState,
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

impl Display for MigrationError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(detail) => write!(formatter, "store I/O failed: {detail}"),
            Self::SourceUnreadable(detail) => {
                write!(formatter, "store document is unreadable: {detail}")
            }
            Self::Encoding(detail) => write!(formatter, "store encoding failed: {detail}"),
            Self::Draft(detail) => write!(formatter, "draft storage failed: {detail}"),
            Self::AlreadyActivated(generation) => {
                write!(formatter, "generation {generation} is already activated")
            }
            other => write!(formatter, "{other:?}"),
        }
    }
}

impl std::error::Error for MigrationError {}

/// Initialize and activate an empty S2 shard generation when no activation
/// manifest exists yet. If `generation` and `backend_id` match the already
/// active manifest, validates and returns that generation without rewriting it.
/// A different already-active generation or pre-occupied directory is refused.
pub fn initialize_generation(
    paths: &SplitStorePaths,
    generation: impl Into<String>,
    backend_id: BackendId,
) -> Result<PublishedGeneration, MigrationError> {
    let generation = generation.into();
    if !valid_generation_name(&generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    if let Some(existing) = load_activation(paths)? {
        if existing.generation == generation {
            let published = read_generation(paths, &existing)?;
            if published.backend_state.backend_id != backend_id {
                return Err(MigrationError::BackendValidation(
                    BackendStateError::InvalidProject,
                ));
            }
            return Ok(published);
        }
        return Err(MigrationError::AlreadyActivated(existing.generation));
    }

    let generation_dir = paths.generation_dir(&generation);
    if generation_dir.exists() {
        return Err(MigrationError::AlreadyActivated(generation));
    }
    fs::create_dir_all(&generation_dir).map_err(io_error)?;

    let backend_state = BackendState::new(generation.clone(), backend_id.clone());
    backend_state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    write_generation_backend_state(paths, &generation, &backend_state)?;
    sync_dir(&generation_dir)?;

    publish_activation(
        &paths.activation_path(),
        &ActivationV1::new(generation.clone(), backend_id),
    )?;
    Ok(PublishedGeneration {
        generation,
        backend_state,
    })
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
                paths
                    .backend_registry_path(&activation.generation)
                    .display()
            ))
        })?;
    backend_state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    if backend_state.backend_id != activation.backend_id {
        return Err(MigrationError::BackendValidation(
            BackendStateError::InvalidProject,
        ));
    }
    if backend_state.generation != activation.generation {
        return Err(MigrationError::InvalidGeneration);
    }
    Ok(PublishedGeneration {
        generation: activation.generation.clone(),
        backend_state,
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
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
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

/// Read the activated backend authority for `generation` from the S2 shards
/// (`registry`, `bindings`, `naming`). Newer, corrupt, or partial shards are
/// never repaired or overwritten.
pub fn read_generation_backend_state(
    paths: &SplitStorePaths,
    generation: &str,
) -> Result<Option<BackendState>, MigrationError> {
    if !valid_generation_name(generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    let limit = MAX_BACKEND_REGISTRY_BYTES;
    let reg_bytes = read_optional_bounded(&paths.backend_registry_path(generation), limit)?;
    let bind_bytes = read_optional_bounded(&paths.backend_bindings_path(generation), limit)?;
    let naming_bytes = read_optional_bounded(&paths.backend_naming_path(generation), limit)?;

    let present_shards = usize::from(reg_bytes.is_some())
        + usize::from(bind_bytes.is_some())
        + usize::from(naming_bytes.is_some());
    if present_shards == 3 {
        let shards = BackendStateShards {
            registry: crate::persistence::decode_registry_shard(reg_bytes.as_deref().unwrap())?,
            bindings: crate::persistence::decode_bindings_shard(bind_bytes.as_deref().unwrap())?,
            naming: crate::persistence::decode_naming_shard(naming_bytes.as_deref().unwrap())?,
        };
        return crate::persistence::backend_state_from_shards(shards).map(Some);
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
    Ok(None)
}

/// Write one validated backend state across the S2 shards (`registry`,
/// `bindings`, `naming`).
pub fn write_generation_backend_state(
    paths: &SplitStorePaths,
    generation: &str,
    state: &BackendState,
) -> Result<(), MigrationError> {
    if !valid_generation_name(generation) {
        return Err(MigrationError::InvalidGeneration);
    }
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    let (reg_out, bind_out, naming_out) = encode_backend_shards(state)?;
    let reg_path = paths.backend_registry_path(generation);
    let bind_path = paths.backend_bindings_path(generation);
    let naming_path = paths.backend_naming_path(generation);
    write_shard_triplet_with_rollback(
        &reg_path,
        &reg_out,
        &bind_path,
        &bind_out,
        &naming_path,
        &naming_out,
    )
}

/// Registry, bindings and naming shard bytes, in write order.
type BackendShardBytes = (Vec<u8>, Vec<u8>, Vec<u8>);

fn encode_backend_shards(state: &BackendState) -> Result<BackendShardBytes, MigrationError> {
    let shards = crate::persistence::shards_from_backend_state(state);
    let limit = MAX_BACKEND_REGISTRY_BYTES;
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

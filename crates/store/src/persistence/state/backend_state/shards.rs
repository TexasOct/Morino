//! Sharded backend authority documents (`registry`, `bindings`, `naming`).
//!
//! Each namespace carries its own version and preserves unknown fields so
//! forward-compatible extensions survive round-trips while downgraded readers
//! refuse newer versions read-only instead of overwriting them.

use std::collections::{HashMap, HashSet};

use morino_api::{
    BackendId, MessageKey,
    workspace::provisioning::{
        MAX_BACKEND_REGISTRY_BYTES, WorkspaceDispatchArmed, WorkspaceNativeAckReceipt,
        WorkspaceReservationRecord,
    },
};
use morino_domain::{
    SessionId,
    session::SessionAutoName,
    workspace::{
        ProjectId, ProjectMetadata, SharedBrowserLink, WorkspaceDefinition, WorkspaceId,
        WorkspaceNaming,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    BACKEND_STATE_VERSION, BackendState, BackendStateError, SessionBinding, SessionComposerSettings,
};
use crate::persistence::MigrationError;

pub const BACKEND_REGISTRY_SHARD_VERSION: u32 = 2;
pub const BACKEND_BINDINGS_SHARD_VERSION: u32 = 1;
pub const BACKEND_NAMING_SHARD_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendRegistryShardV1 {
    pub version: u32,
    pub generation: String,
    pub backend_id: BackendId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    pub projects: HashMap<ProjectId, ProjectMetadata>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub archived_projects: HashSet<ProjectId>,
    pub workspaces: HashMap<WorkspaceId, WorkspaceDefinition>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub browser_links: HashMap<WorkspaceId, Vec<SharedBrowserLink>>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub archived_workspaces: HashSet<WorkspaceId>,
    #[serde(default, flatten, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBindingsShardV1 {
    pub version: u32,
    pub generation: String,
    pub backend_id: BackendId,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_epochs: HashMap<SessionId, u64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub project_agents: HashMap<ProjectId, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_agents: HashMap<SessionId, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_bindings: HashMap<SessionId, SessionBinding>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_read_cursors: HashMap<SessionId, MessageKey>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_titles: HashMap<SessionId, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_composer: HashMap<SessionId, SessionComposerSettings>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub open_sessions: HashSet<SessionId>,
    #[serde(default)]
    pub provisioning: Vec<WorkspaceReservationRecord>,
    #[serde(default)]
    pub provisioning_dispatch: Vec<WorkspaceDispatchArmed>,
    #[serde(default)]
    pub provisioning_native_acks: Vec<WorkspaceNativeAckReceipt>,
    #[serde(default, flatten, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceNamingShardV1 {
    pub version: u32,
    pub generation: String,
    pub backend_id: BackendId,
    pub revision: u64,
    pub workspace_naming: HashMap<WorkspaceId, WorkspaceNaming>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub session_auto_names: HashMap<SessionId, SessionAutoName>,
    #[serde(default, flatten, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackendStateShards {
    pub registry: BackendRegistryShardV1,
    pub bindings: SessionBindingsShardV1,
    pub naming: WorkspaceNamingShardV1,
}

pub fn shards_from_backend_state(state: &BackendState) -> BackendStateShards {
    BackendStateShards {
        registry: BackendRegistryShardV1 {
            version: BACKEND_REGISTRY_SHARD_VERSION,
            generation: state.generation.clone(),
            backend_id: state.backend_id.clone(),
            revision: state.revision,
            host_name: state.host_name.clone(),
            projects: state.projects.clone(),
            archived_projects: state.archived_projects.clone(),
            workspaces: state.workspaces.clone(),
            browser_links: state.browser_links.clone(),
            archived_workspaces: state.archived_workspaces.clone(),
            extra: serde_json::Map::new(),
        },
        bindings: SessionBindingsShardV1 {
            version: BACKEND_BINDINGS_SHARD_VERSION,
            generation: state.generation.clone(),
            backend_id: state.backend_id.clone(),
            revision: state.revision,
            session_epochs: state.session_epochs.clone(),
            project_agents: state.project_agents.clone(),
            session_agents: state.session_agents.clone(),
            session_bindings: state.session_bindings.clone(),
            session_read_cursors: state.session_read_cursors.clone(),
            session_titles: state.session_titles.clone(),
            session_composer: state.session_composer.clone(),
            open_sessions: state.open_sessions.clone(),
            provisioning: state.provisioning.clone(),
            provisioning_dispatch: state.provisioning_dispatch.clone(),
            provisioning_native_acks: state.provisioning_native_acks.clone(),
            extra: serde_json::Map::new(),
        },
        naming: WorkspaceNamingShardV1 {
            version: BACKEND_NAMING_SHARD_VERSION,
            generation: state.generation.clone(),
            backend_id: state.backend_id.clone(),
            revision: state.revision,
            workspace_naming: state.workspace_naming.clone(),
            session_auto_names: state.session_auto_names.clone(),
            extra: serde_json::Map::new(),
        },
    }
}

pub fn backend_state_from_shards(
    shards: BackendStateShards,
) -> Result<BackendState, MigrationError> {
    let BackendStateShards {
        registry,
        bindings,
        naming,
    } = shards;
    if registry.version != BACKEND_REGISTRY_SHARD_VERSION {
        return Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(registry.version),
        ));
    }
    if bindings.version != BACKEND_BINDINGS_SHARD_VERSION {
        return Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(bindings.version),
        ));
    }
    if !(1..=BACKEND_NAMING_SHARD_VERSION).contains(&naming.version) {
        return Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(naming.version),
        ));
    }
    if registry.generation != bindings.generation || registry.generation != naming.generation {
        return Err(MigrationError::BackendValidation(
            BackendStateError::InvalidGeneration,
        ));
    }
    if registry.backend_id != bindings.backend_id
        || registry.backend_id != naming.backend_id
        || registry.revision != bindings.revision
        || registry.revision != naming.revision
    {
        return Err(MigrationError::BackendValidation(
            BackendStateError::StaleRegistryRevision,
        ));
    }
    let state = BackendState {
        version: BACKEND_STATE_VERSION,
        generation: registry.generation,
        backend_id: registry.backend_id,
        revision: registry.revision,
        host_name: registry.host_name,
        session_epochs: bindings.session_epochs,
        projects: registry.projects,
        archived_projects: registry.archived_projects,
        workspaces: registry.workspaces,
        browser_links: registry.browser_links,
        archived_workspaces: registry.archived_workspaces,
        workspace_naming: naming.workspace_naming,
        project_agents: bindings.project_agents,
        session_agents: bindings.session_agents,
        session_bindings: bindings.session_bindings,
        session_read_cursors: bindings.session_read_cursors,
        session_titles: bindings.session_titles,
        session_auto_names: naming.session_auto_names,
        session_composer: bindings.session_composer,
        open_sessions: bindings.open_sessions,
        provisioning: bindings.provisioning,
        provisioning_dispatch: bindings.provisioning_dispatch,
        provisioning_native_acks: bindings.provisioning_native_acks,
    };
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    Ok(state)
}

pub fn decode_registry_shard(bytes: &[u8]) -> Result<BackendRegistryShardV1, MigrationError> {
    decode_versioned_shard(bytes, |version| version == BACKEND_REGISTRY_SHARD_VERSION)
}

pub fn decode_bindings_shard(bytes: &[u8]) -> Result<SessionBindingsShardV1, MigrationError> {
    decode_versioned_shard(bytes, |version| version == BACKEND_BINDINGS_SHARD_VERSION)
}

pub fn decode_naming_shard(bytes: &[u8]) -> Result<WorkspaceNamingShardV1, MigrationError> {
    decode_versioned_shard(bytes, |version| {
        (1..=BACKEND_NAMING_SHARD_VERSION).contains(&version)
    })
}

fn decode_versioned_shard<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    accepts_version: impl FnOnce(u32) -> bool,
) -> Result<T, MigrationError> {
    if bytes.len() > MAX_BACKEND_REGISTRY_BYTES {
        return Err(MigrationError::Encoding(
            "backend shard exceeds byte budget".into(),
        ));
    }
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| MigrationError::Encoding(error.to_string()))?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| MigrationError::Encoding("invalid backend shard version".into()))?;
    if !accepts_version(version) {
        return Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(version),
        ));
    }
    serde_json::from_slice(bytes).map_err(|error| MigrationError::Encoding(error.to_string()))
}

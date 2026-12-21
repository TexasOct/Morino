//! Strict read-only v1-v4 compatibility. Every successful backend write emits v5.
use std::collections::HashMap;

use octarium_api::BackendId;
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};
use serde::Deserialize;

use super::{BACKEND_STATE_VERSION, BackendStateError, BackendStateV4, SessionBinding};
use crate::persistence::MigrationError;

/// The old shape stays strict: a malformed/future record is never retried as v1.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyBackendState {
    version: u32,
    #[serde(default, deserialize_with = "required_naming_when_present")]
    workspace_naming: Option<HashMap<WorkspaceId, octarium_domain::workspace::WorkspaceNaming>>,
    generation: String,
    backend_id: BackendId,
    revision: u64,
    #[serde(default)]
    session_epochs: HashMap<SessionId, u64>,
    projects: HashMap<ProjectId, ProjectMetadata>,
    workspaces: HashMap<WorkspaceId, WorkspaceDefinition>,
    #[serde(default)]
    project_agents: HashMap<ProjectId, String>,
    #[serde(default)]
    session_agents: HashMap<SessionId, String>,
    #[serde(default)]
    session_bindings: HashMap<SessionId, SessionBinding>,
    #[serde(default)]
    session_read_cursors: HashMap<SessionId, octarium_api::MessageKey>,
    #[serde(default, deserialize_with = "required_provisioning_when_present")]
    provisioning: Option<Vec<octarium_api::workspace::provisioning::WorkspaceReservationRecord>>,
    #[serde(default, deserialize_with = "required_dispatch_when_present")]
    provisioning_dispatch:
        Option<Vec<octarium_api::workspace::provisioning::WorkspaceDispatchArmed>>,
}

/// Decode one already size-bounded document. This never writes or replaces input.
/// A legacy upgrade preserves names, memberships, bindings, epochs and revision.
pub fn decode_backend_state(bytes: &[u8]) -> Result<BackendStateV4, MigrationError> {
    if bytes.len() > octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES {
        return Err(MigrationError::Encoding(
            "backend registry exceeds byte budget".into(),
        ));
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(encoding_error)?;
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| MigrationError::Encoding("invalid backend-state version".into()))?;
    if matches!(version, 1 | 2) && bytes.len() > crate::persistence::MAX_METADATA_BYTES {
        return Err(MigrationError::Encoding(
            "legacy backend registry exceeds byte budget".into(),
        ));
    }
    let state = match version {
        1..=4 => {
            // Reparse ORIGINAL bytes: probing through Value must not erase
            // duplicate fields, unknown authority or strict legacy boundaries.
            let old: LegacyBackendState = serde_json::from_slice(bytes).map_err(encoding_error)?;
            if old.version != version
                || (version == 1 && old.workspace_naming.is_some())
                || (version >= 2 && old.workspace_naming.is_none())
                || (version < 3 && old.provisioning.is_some())
                || (version >= 3 && old.provisioning.is_none())
                || (version < 4 && old.provisioning_dispatch.is_some())
                || (version == 4 && old.provisioning_dispatch.is_none())
            {
                return Err(MigrationError::Encoding(
                    "invalid legacy workspace naming".into(),
                ));
            }
            let mut state = BackendStateV4 {
                version: BACKEND_STATE_VERSION,
                generation: old.generation,
                backend_id: old.backend_id,
                revision: old.revision,
                host_name: None,
                session_epochs: old.session_epochs,
                projects: old.projects,
                workspaces: old.workspaces,
                browser_links: HashMap::new(),
                archived_projects: Default::default(),
                archived_workspaces: Default::default(),
                workspace_naming: old.workspace_naming.unwrap_or_default(),
                project_agents: old.project_agents,
                session_agents: old.session_agents,
                session_bindings: old.session_bindings,
                session_read_cursors: old.session_read_cursors,
                session_titles: HashMap::new(),
                session_composer: HashMap::new(),
                open_sessions: std::collections::HashSet::new(),
                provisioning: old.provisioning.unwrap_or_default(),
                provisioning_dispatch: old.provisioning_dispatch.unwrap_or_default(),
                provisioning_native_acks: Vec::new(),
            };
            if version == 1 {
                state.preserve_legacy_workspace_names();
            }
            state
        }
        5 if value.get("hostName").is_none() && value.get("archivedProjects").is_none() => {
            // Parse the original bytes to retain v5's strict duplicate/unknown-field checks.
            let mut state: BackendStateV4 =
                serde_json::from_slice(bytes).map_err(encoding_error)?;
            state.version = BACKEND_STATE_VERSION;
            state
        }
        6 | 7 => {
            let mut state: BackendStateV4 =
                serde_json::from_slice(bytes).map_err(encoding_error)?;
            state.version = BACKEND_STATE_VERSION;
            state
        }
        BACKEND_STATE_VERSION => serde_json::from_slice(bytes).map_err(encoding_error)?,
        other => {
            return Err(MigrationError::BackendValidation(
                BackendStateError::UnsupportedVersion(other),
            ));
        }
    };
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    Ok(state)
}

fn encoding_error(error: serde_json::Error) -> MigrationError {
    MigrationError::Encoding(error.to_string())
}

fn required_provisioning_when_present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<octarium_api::workspace::provisioning::WorkspaceReservationRecord>>, D::Error>
{
    Vec::deserialize(d).map(Some)
}

fn required_dispatch_when_present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<octarium_api::workspace::provisioning::WorkspaceDispatchArmed>>, D::Error> {
    Vec::deserialize(d).map(Some)
}

fn required_naming_when_present<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<HashMap<WorkspaceId, octarium_domain::workspace::WorkspaceNaming>>, D::Error> {
    HashMap::deserialize(d).map(Some)
}

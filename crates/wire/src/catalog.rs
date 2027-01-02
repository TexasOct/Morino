//! The closed business catalog: queries, commands, results and their receipts.
//!
//! Each enum is the authoritative list of what a client may ask for. A variant
//! the daemon does not serve is answered with `Unsupported`, never with a
//! fabricated success.

use morino_domain::workspace::ProjectId;

use crate::{error::WireBackendError, ids::WirePath};
mod bootstrap;
mod command;
mod operations;
mod query;
mod registry;
#[cfg(test)]
mod tests;

pub use bootstrap::{WireBootstrap, WireCapabilities, WireLifetimePolicy, WireUpdateChannel};
pub use command::{WireCommand, WireCommandResult};
pub use operations::{
    COMMAND_CATALOG, FEATURE_SHARED_WORKSPACE_OBSERVATION, OPERATION_BOOTSTRAP, OPERATION_COMMAND,
    OPERATION_QUERY, OPERATION_REGISTRY_COMMAND, OPERATION_REGISTRY_PROJECT_BRANCHES,
    OPERATION_REGISTRY_REGISTER_PROJECT, OPERATION_REGISTRY_REGISTER_WORKSPACE,
    OPERATION_WORKSPACE_ACQUIRE, OPERATION_WORKSPACE_POLL, OPERATION_WORKSPACE_RELEASE,
    OPERATION_WORKSPACE_RESOLVE, OPERATION_WORKSPACE_RETIRE, QUERY_CATALOG, WireCommandRequest,
    WireQueryRequest, WireRegistryCommandRequest,
};
pub use query::{BorrowedQueryResult, WireQuery, WireQueryResult};
pub(crate) use registry::truncate_preview_text;
pub use registry::{
    WireAgentOption, WireProjectMetadata, WireProjectRegistered, WireRegisterProjectRequest,
    WireRegisterWorkspaceRequest, WireRegistrySnapshot, WireRegistryVersion, WireRetired,
    WireRuntimeState, WireSessionCommand, WireSessionRecord, WireSessionSummary,
    WireWorkspaceAcquireRequest, WireWorkspaceDefinition, WireWorkspacePoll,
    WireWorkspacePollRequest, WireWorkspaceRegistered, WireWorkspaceResolveRequest,
    WireWorkspaceRetireRequest,
};

fn project_id(path: &WirePath) -> Result<ProjectId, WireBackendError> {
    ProjectId::from_persisted_path(path.as_path())
        .map_err(|error| WireBackendError::invalid(format!("project root: {error}")))
}

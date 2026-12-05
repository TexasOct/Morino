//! Original registry mutation custody over one authenticated control lane.
//!
//! Preparation is worker-only (it may connect). It does not send a mutation.
//! The consuming execute method can send once; the observation half only probes
//! the original connection's ledger, never a replacement and never a replay.

use std::{path::Path, sync::Arc};

use octarium_api::{
    Command, ServiceId, WorkspaceKey,
    git::GitBranch,
    snapshots::{ProjectAgentSettings, RegistrySnapshot},
};
use octarium_client_workspace::registry::RegistryTransport;
use octarium_client_workspace::registry_exchange::RegistryCommand;
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition};
use octarium_protocol::RequestId;
use octarium_wire::{
    catalog::WireCommandResult,
    lifecycle::{WireCommandOutcome, WireRetainedOutcome},
};

use super::{ClientControl, RemoteClient, RemoteError};

#[cfg(test)]
mod tests;

pub use octarium_client_workspace::registry_rename::Outcome as RegistryCommandOutcome;

/// Observation authority, including the exact lane/origin and request ID.
#[derive(Clone)]
pub struct RegistryCommandObservation {
    lane: Arc<RemoteClient>,
    id: RequestId,
}

/// An immutable, not-yet-sent command. Intentionally not Clone.
pub struct PreparedRegistryCommand {
    observation: RegistryCommandObservation,
    command: RegistryCommand,
}

impl ClientControl {
    /// Validate and capture before admission. A replaced lane with a new epoch
    /// cannot accept a dialog captured against the previous daemon authority.
    pub fn prepare_registry_command(
        &self,
        expected: &ServiceId,
        command: &Command,
    ) -> Result<PreparedRegistryCommand, RemoteError> {
        let command = RegistryCommand::encode(command)?;
        let lane = self.control_client()?;
        if lane.server().backend_id != expected.backend.as_str()
            || lane.server().epoch.0 != expected.epoch
        {
            return Err(RemoteError::Closed(
                "the captured registry authority was replaced; reopen the command".into(),
            ));
        }
        let id = lane.reserve_request()?;
        Ok(PreparedRegistryCommand {
            observation: RegistryCommandObservation { lane, id },
            command,
        })
    }
}

impl PreparedRegistryCommand {
    /// Retain this before starting the blocking exchange on a background worker.
    pub fn observation(&self) -> RegistryCommandObservation {
        self.observation.clone()
    }

    /// Sends at most once. Dropping the observer does not cancel the mutation.
    pub fn execute(self) -> RegistryCommandOutcome {
        let result = self
            .command
            .call_at(
                &self.observation.lane.requests,
                self.observation.id.sequence,
            )
            .map_err(RemoteError::from);
        decode_execute_outcome(result)
    }

    /// Sends at most once asynchronously. Dropping the observer does not cancel the mutation.
    pub(crate) async fn execute_async(self) -> RegistryCommandOutcome {
        let result = self
            .command
            .call_at_async(
                &self.observation.lane.requests,
                self.observation.id.sequence,
            )
            .await
            .map_err(RemoteError::from);
        decode_execute_outcome(result)
    }
}

fn decode_execute_outcome(
    result: Result<WireCommandResult, RemoteError>,
) -> RegistryCommandOutcome {
    match result {
        Ok(result) => match result.to_api() {
            Ok(result) => RegistryCommandOutcome::Completed(Box::new(result)),
            Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
        },
        Err(RemoteError::Operation(error))
            if error.code == octarium_api::ErrorCode::UnknownOutcome =>
        {
            RegistryCommandOutcome::Unknown(error.to_string())
        }
        Err(RemoteError::Operation(error)) => RegistryCommandOutcome::Failed(error),
        Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
    }
}

impl RegistryCommandObservation {
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    /// Blocking observation only. Expiry, EOF and foreign authority never cause
    /// this handle to select another lane or resend the original arguments.
    pub fn observe(&self) -> RegistryCommandOutcome {
        let result = self
            .lane
            .requests
            .retained_outcome(self.id.sequence)
            .map_err(RemoteError::from);
        decode_observe_outcome(result)
    }

    pub(crate) async fn observe_async(&self) -> RegistryCommandOutcome {
        let result = self
            .lane
            .requests
            .retained_outcome_async(self.id.sequence)
            .await
            .map_err(RemoteError::from);
        decode_observe_outcome(result)
    }
}

fn decode_observe_outcome(
    result: Result<WireRetainedOutcome, RemoteError>,
) -> RegistryCommandOutcome {
    match result {
        Ok(WireRetainedOutcome::Command { result }) => match result {
            WireCommandOutcome::Completed { body } => match body.to_api() {
                Ok(result) => RegistryCommandOutcome::Completed(Box::new(result)),
                Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
            },
            WireCommandOutcome::Failed { error }
                if error.code == octarium_wire::error::WireErrorCode::UnknownOutcome =>
            {
                RegistryCommandOutcome::Unknown(error.detail)
            }
            WireCommandOutcome::Failed { error } => RegistryCommandOutcome::Failed(error.to_api()),
        },
        Ok(WireRetainedOutcome::Pending { .. }) => RegistryCommandOutcome::Pending,
        Ok(WireRetainedOutcome::Unknown { reason }) => RegistryCommandOutcome::Unknown(reason),
        Ok(_) => RegistryCommandOutcome::Unknown(
            "the original registry command receipt is unavailable or has another kind".into(),
        ),
        Err(error) => RegistryCommandOutcome::Unknown(error.to_string()),
    }
}

impl octarium_client_workspace::registry_rename::OriginalObservation
    for RegistryCommandObservation
{
    async fn inspect(&self) -> RegistryCommandOutcome {
        self.observe_async().await
    }
}

impl octarium_client_workspace::registry_rename::PreparedRename for PreparedRegistryCommand {
    type Observation = RegistryCommandObservation;

    fn observation(&self) -> Self::Observation {
        Self::observation(self)
    }

    async fn execute(self) -> RegistryCommandOutcome {
        self.execute_async().await
    }
}

impl RegistryTransport for ClientControl {
    fn snapshot(&self, service: &ServiceId) -> Result<RegistrySnapshot, String> {
        self.registry_snapshot_at(service)
            .map_err(|error| error.to_string())
    }

    fn validate_project(
        &self,
        service: &ServiceId,
        root: &Path,
    ) -> Result<ProjectMetadata, String> {
        self.registry_client_at(service)
            .and_then(|lane| lane.validate_project(root))
            .map_err(|error| error.to_string())
    }

    fn register_project(
        &self,
        service: &ServiceId,
        root: &Path,
        metadata: ProjectMetadata,
    ) -> Result<ProjectMetadata, String> {
        self.registry_client_at(service)
            .and_then(|lane| {
                lane.register_project(root, metadata.display_name, metadata.description)
            })
            .map_err(|error| error.to_string())?
            .project
            .to_api()
            .map_err(|error| error.to_string())
    }

    fn register_workspace(
        &self,
        service: &ServiceId,
        definition: &WorkspaceDefinition,
        worktree_base: Option<String>,
    ) -> Result<WorkspaceKey, String> {
        self.register_workspace_at(service, definition, worktree_base)
            .map_err(|error| error.to_string())
    }

    fn draft_settings(
        &self,
        service: &ServiceId,
        project: &Path,
        agent: Option<String>,
    ) -> Result<ProjectAgentSettings, String> {
        self.project_settings_at(service, project, agent)
            .map_err(|error| error.to_string())
    }

    fn project_branches(
        &self,
        service: &ServiceId,
        project: &ProjectId,
    ) -> Result<Vec<GitBranch>, String> {
        self.project_branches_at(service, project)
            .map_err(|error| error.to_string())
    }
}

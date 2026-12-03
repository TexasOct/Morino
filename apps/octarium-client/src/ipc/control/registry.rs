//! Original registry mutation custody over one authenticated control lane.
//!
//! Preparation is worker-only (it may connect). It does not send a mutation.
//! The consuming execute method can send once; the observation half only probes
//! the original connection's ledger, never a replacement and never a replay.

use std::sync::Arc;

use octarium_api::{BackendError, Command, CommandResult, ServiceId};
use octarium_protocol::RequestId;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_REGISTRY_COMMAND, WireCommand, WireCommandResult, WireRegistryCommandRequest,
    },
    lifecycle::{WireCommandOutcome, WireRetainedOutcome},
};

use super::{ClientControl, RemoteClient, RemoteError};

#[cfg(test)]
mod tests;

/// A result for the exact original mutation. Unknown is not retry permission.
#[derive(Debug)]
pub enum RegistryCommandOutcome {
    Completed(Box<CommandResult>),
    Failed(BackendError),
    Pending,
    Unknown(String),
}

/// Observation authority, including the exact lane/origin and request ID.
#[derive(Clone)]
pub struct RegistryCommandObservation {
    lane: Arc<RemoteClient>,
    id: RequestId,
}

/// An immutable, not-yet-sent command. Intentionally not Clone.
pub struct PreparedRegistryCommand {
    observation: RegistryCommandObservation,
    arguments: serde_json::Value,
}

impl ClientControl {
    /// Validate and capture before admission. A replaced lane with a new epoch
    /// cannot accept a dialog captured against the previous daemon authority.
    pub fn prepare_registry_command(
        &self,
        expected: &ServiceId,
        command: &Command,
    ) -> Result<PreparedRegistryCommand, RemoteError> {
        let arguments = serde_json::to_value(WireRegistryCommandRequest {
            schema: WIRE_SCHEMA_VERSION,
            command: WireCommand::try_from(command)?,
        })?;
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
            arguments,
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
        let result = self.observation.lane.call_at::<WireCommandResult>(
            self.observation.id.sequence,
            OPERATION_REGISTRY_COMMAND,
            self.arguments,
        );
        decode_execute_outcome(result)
    }

    /// Sends at most once asynchronously. Dropping the observer does not cancel the mutation.
    pub(crate) async fn execute_async(self) -> RegistryCommandOutcome {
        let result = self
            .observation
            .lane
            .call_at_async::<WireCommandResult>(
                self.observation.id.sequence,
                OPERATION_REGISTRY_COMMAND,
                self.arguments,
            )
            .await;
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

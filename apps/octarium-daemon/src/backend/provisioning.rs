//! Separate reservation and one-attempt execution routes on the daemon executor.
//! Neither response proves durable draft handoff.
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::WireBackendError,
    workspace::provisioning::{
        OPERATION_WORKSPACE_IMAGE_EXECUTION, WireWorkspaceProvisioningReply,
        WireWorkspaceProvisioningRequest, WorkspaceProvisioningCommand,
    },
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(crate) fn answer_execution(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload = match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!(
                "workspace execution request: {error}"
            )));
        }
    };
    let images = request.name.as_str() == OPERATION_WORKSPACE_IMAGE_EXECUTION;
    match state.answer_workspace_execution(payload, images) {
        Ok(reply) => completed(&reply),
        Err(error) => failed(error),
    }
}

pub(crate) fn answer(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireWorkspaceProvisioningRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "workspace provisioning request: {error}"
                )));
            }
        };
    let command = match payload.to_command(state.provisioning_client()) {
        Ok(command) => command,
        Err(error) => return failed(error),
    };
    let operation = match &command {
        WorkspaceProvisioningCommand::Reserve { request, .. } => {
            request.intent.operation.as_str().to_owned()
        }
        WorkspaceProvisioningCommand::Inspect { operation, .. } => operation.as_str().to_owned(),
    };
    match state.answer_provisioning(command) {
        Ok(record) => completed(&WireWorkspaceProvisioningReply {
            schema: WIRE_SCHEMA_VERSION,
            operation,
            record: record.as_ref().map(Into::into),
        }),
        Err(error) => failed(error),
    }
}

//! Workspace lease lifecycle dispatch: resolve, acquire, poll, release and retire.
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    catalog::{
        OPERATION_WORKSPACE_RELEASE, WireWorkspaceAcquireRequest, WireWorkspacePollRequest,
        WireWorkspaceResolveRequest, WireWorkspaceRetireRequest,
    },
    error::{WireBackendError, WireErrorCode},
    schema_is_supported,
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(super) fn resolve(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireWorkspaceResolveRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "resolve request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    match state.resolve(payload.root.as_path()) {
        Ok(definition) => completed(&definition),
        Err(error) => failed(error),
    }
}

pub(super) fn acquire(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let payload: WireWorkspaceAcquireRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "acquire request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    match payload.workspace.to_api() {
        Ok(workspace) => completed(&state.acquire(origin, &workspace)),
        Err(error) => failed(error),
    }
}

pub(super) fn poll(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let payload: WireWorkspacePollRequest = match serde_json::from_value(request.arguments.clone())
    {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!("poll request: {error}")));
        }
    };
    if !schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    completed(&state.poll(origin, payload.ticket))
}

pub(super) fn retire(state: &DaemonState, origin: u64, request: &OperationRequest) -> Outcome {
    let payload: WireWorkspaceRetireRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "retire request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    match payload.workspace.to_api() {
        Ok(workspace) => {
            match if request.name.as_str() == OPERATION_WORKSPACE_RELEASE {
                state.release(origin, &workspace)
            } else {
                state.retire(origin, &workspace)
            } {
                Ok(retired) => completed(&retired),
                Err(error) => failed(error),
            }
        }
        Err(error) => failed(error),
    }
}

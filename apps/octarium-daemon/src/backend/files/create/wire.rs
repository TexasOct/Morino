//! Typed create routing; editor save/recreate authority cannot enter this path.
use std::path::Path;

use octarium_api::WorkspaceKey;
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
    files::create::{
        WireFileCreateAction, WireFileCreateReply, WireFileCreateRequest, WireFileCreateScope,
        WireFileCreateValue,
    },
};

use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(crate) fn answer_create(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WireFileCreateRequest = match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!(
                "file create request: {error}"
            )));
        }
    };
    if let Err(error) = payload.validate() {
        return failed(error);
    }
    match run(state, origin, payload.action) {
        Ok(value) => completed(&WireFileCreateReply {
            schema: WIRE_SCHEMA_VERSION,
            value,
        }),
        Err(error) => failed(error),
    }
}
fn validate_scope(
    state: &DaemonState,
    scope: &WireFileCreateScope,
) -> Result<WorkspaceKey, WireBackendError> {
    let (service, workspace) = scope.to_api()?;
    let current = state.bootstrap().service.to_api()?;
    if service.backend != current.backend {
        return Err(WireBackendError::new(
            WireErrorCode::WrongBackend,
            "file create belongs to another backend",
        ));
    }
    if service != current {
        return Err(WireBackendError::new(
            WireErrorCode::StaleRevision,
            "captured file create daemon was replaced",
        ));
    }
    Ok(workspace)
}
fn run(
    state: &DaemonState,
    origin: u64,
    action: WireFileCreateAction,
) -> Result<WireFileCreateValue, WireBackendError> {
    match action {
        WireFileCreateAction::Capture {
            scope,
            parent_relative,
        } => {
            let workspace = validate_scope(state, &scope)?;
            let capture =
                state.capture_file_create(origin, &workspace, Path::new(&parent_relative))?;
            Ok(WireFileCreateValue::Captured {
                scope,
                grant: capture.grant,
                authority: (&capture.authority).into(),
            })
        }
        WireFileCreateAction::Execute {
            scope,
            grant,
            intent,
        } => {
            let workspace = validate_scope(state, &scope)?;
            let intent = intent.to_api()?;
            let key = (&intent.key).into();
            let record = state.create_file(origin, &workspace, grant, intent)?;
            Ok(WireFileCreateValue::Original {
                key,
                record: Some((&record).into()),
            })
        }
        WireFileCreateAction::Inspect { key } => {
            // Durable original custody, intentionally no current epoch, workspace
            // acquisition, live grant, root lookup, or connection-ledger query.
            let record = state.inspect_file_operation(&key.to_api()?)?;
            Ok(WireFileCreateValue::Original {
                key,
                record: record.as_ref().map(Into::into),
            })
        }
    }
}

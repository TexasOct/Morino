//! Queue recovery grants on an already authenticated control lane.
use octarium_api::{BackendError, ErrorCode, WorkspaceKey};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_RECOVERY_ACQUIRE, OPERATION_RECOVERY_RELEASE, WireRecoveryAcquireRequest,
        WireRecoveryGrant, WireRecoveryReleaseRequest, WireRecoveryReleased,
    },
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub async fn acquire(requests: &Requests, workspace: &WorkspaceKey) -> Result<u64, RequestError> {
    let workspace = WireWorkspaceKey::from(workspace);
    let grant: WireRecoveryGrant = requests
        .call_async(
            OPERATION_RECOVERY_ACQUIRE,
            serde_json::to_value(WireRecoveryAcquireRequest {
                schema: WIRE_SCHEMA_VERSION,
                workspace: workspace.clone(),
            })?,
        )
        .await?;
    if grant.grant == 0 || grant.workspace != workspace {
        return Err(RequestError::Operation(BackendError::new(
            ErrorCode::InvalidInput,
            "recovery registration returned a mismatched grant",
        )));
    }
    Ok(grant.grant)
}

pub async fn release(requests: &Requests, grant: u64) -> Result<(), RequestError> {
    let released: WireRecoveryReleased = requests
        .call_async(
            OPERATION_RECOVERY_RELEASE,
            serde_json::to_value(WireRecoveryReleaseRequest {
                schema: WIRE_SCHEMA_VERSION,
                grant,
            })?,
        )
        .await?;
    if released.grant != grant {
        return Err(RequestError::Operation(BackendError::new(
            ErrorCode::InvalidInput,
            "recovery withdrawal acknowledged a different grant",
        )));
    }
    Ok(())
}

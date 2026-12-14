//! Workspace subscription negotiation and acknowledgement validation.
use std::future::Future;

use octarium_ui_core::ipc::{control_lane::ControlLane, subscription::LocalSubscription};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::WireBackendError,
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_SUBSCRIBE, WireSubscribeReply, WireSubscribeRequest, WireSubscribeResult,
        WireSubscriptionMode, WireSubscriptionResource,
    },
};

pub enum SubscribeError<E> {
    Lane(E),
    Daemon(WireBackendError),
    IdentityMismatch,
}

/// Register delivery before sending. The supplied exchange must use `lane`.
/// A refused or uncorrelated acknowledgement drops the local registration.
pub async fn subscribe_workspace<E, F>(
    lane: &ControlLane,
    workspace: &WireWorkspaceKey,
    resources: Vec<WireSubscriptionResource>,
    mode: WireSubscriptionMode,
    call: impl FnOnce(&'static str, serde_json::Value) -> F,
) -> Result<(WireSubscribeReply, LocalSubscription), SubscribeError<E>>
where
    F: Future<Output = Result<WireSubscribeReply, E>>,
{
    let id = lane.reserve_subscription_id();
    let local = LocalSubscription::register(lane, id, None);
    let arguments = serde_json::to_value(WireSubscribeRequest {
        schema: WIRE_SCHEMA_VERSION,
        workspace: workspace.clone(),
        subscription: id,
        resources,
        mode,
    })
    .expect("subscribe request contains only serializable values");
    let reply = call(OPERATION_SUBSCRIBE, arguments)
        .await
        .map_err(SubscribeError::Lane)?;
    let valid = match &reply.result {
        WireSubscribeResult::Failed { error } => return Err(SubscribeError::Daemon(error.clone())),
        WireSubscribeResult::Snapshot { snapshot } => {
            matches!(
                mode,
                WireSubscriptionMode::Full | WireSubscriptionMode::WorkspaceControl
            ) && snapshot.subscription == id
                && &snapshot.workspace == workspace
        }
        WireSubscribeResult::MetadataSnapshot { snapshot } => {
            mode == WireSubscriptionMode::Metadata
                && snapshot.subscription == id
                && &snapshot.workspace == workspace
        }
    };
    if !valid || reply.subscription != id {
        return Err(SubscribeError::IdentityMismatch);
    }
    Ok((reply, local))
}

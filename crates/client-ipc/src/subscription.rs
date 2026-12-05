//! Local registration and wire exchange for subscriptions on one control lane.
use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::WireBackendError,
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_SUBSCRIBE, OPERATION_UNSUBSCRIBE, WireSubscribeReply, WireSubscribeRequest,
        WireSubscribeResult, WireSubscriptionMode, WireSubscriptionResource,
        WireUnsubscribeRequest,
    },
};

use crate::{
    control_lane::ControlLane,
    inbound::{LaneInbox, SubscriptionQueue},
    request::Requests,
};

pub struct LocalSubscription {
    inbox: Arc<LaneInbox>,
    id: u64,
    queue: Arc<SubscriptionQueue>,
    stopped: AtomicBool,
}

impl LocalSubscription {
    pub fn register(lane: &ControlLane, id: u64, waker: Option<&std::task::Waker>) -> Self {
        Self {
            inbox: lane.inbox.clone(),
            id,
            queue: lane.inbox.subscribe_with_waker(id, waker),
            stopped: AtomicBool::new(false),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn queue(&self) -> &SubscriptionQueue {
        &self.queue
    }

    /// Stop inbox delivery before asking the daemon to release the stream.
    /// Returns true only for the first stop on this registration.
    pub fn stop(&self) -> bool {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return false;
        }
        self.inbox.unsubscribe(self.id);
        true
    }

    pub fn unsubscribe_request(&self) -> (&'static str, serde_json::Value) {
        let arguments = serde_json::to_value(WireUnsubscribeRequest {
            schema: WIRE_SCHEMA_VERSION,
            subscription: self.id,
        })
        .expect("unsubscribe request contains only serializable values");
        (OPERATION_UNSUBSCRIBE, arguments)
    }
}

impl Drop for LocalSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A registration whose withdrawal is sent on its original request lane.
pub struct BoundSubscription {
    requests: Arc<Requests>,
    local: LocalSubscription,
}

impl BoundSubscription {
    pub fn reserve(requests: Arc<Requests>) -> Self {
        let id = requests.lane().reserve_subscription_id();
        Self::register(requests, id, None)
    }

    pub fn id(&self) -> u64 {
        self.local.id()
    }

    pub fn register(requests: Arc<Requests>, id: u64, waker: Option<&std::task::Waker>) -> Self {
        let local = LocalSubscription::register(requests.lane(), id, waker);
        Self { requests, local }
    }

    pub fn requests(&self) -> &Requests {
        &self.requests
    }

    pub fn queue(&self) -> &SubscriptionQueue {
        self.local.queue()
    }

    pub fn stop(&self) {
        if self.local.stop() {
            let (operation, arguments) = self.local.unsubscribe_request();
            let _ = self.requests.send_without_wait(operation, arguments);
        }
    }
}

impl Drop for BoundSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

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

//! Subscriptions: snapshot delivery, event polling, resync barriers and the
//! resource filters that decide which subscription receives an event.
//!
//! Each subscription owns one observation task. The task never blocks the
//! connection reader, and a lost stream is reported through an explicit resync
//! barrier instead of silently skipping revisions.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use octarium_api::{ErrorCode, SnapshotSubscription, SubscriptionPoll, events::BackendEvent};
use octarium_protocol::{FrameKind, Limits, OperationRequest, OperationResult, RequestId};
use octarium_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{
        WireSubscribeReply, WireSubscribeRequest, WireSubscribeResult, WireSubscriptionEvent,
        WireSubscriptionResource, WireUnsubscribeRequest, WireUnsubscribed,
    },
};
use tokio::sync::Notify;

#[cfg(test)]
pub(crate) use self::resync::{ResyncDelivery, retry_resync, wait_for_resync};
use self::{
    codec::{backend_event_requested, encode_bootstrap, event_requested, schema_mismatch},
    patch::SubscriptionPatchState,
    resync::resync_or_close,
};
use super::{MAX_SUBSCRIPTIONS, ReserveError, StreamRegistry, task};
use crate::{
    backend::state::DaemonState,
    ipc::{
        control::writer::{PreparedPayload, Writer},
        outcome,
    },
    logging::subscription::{ResyncReason, SubscriptionLog, SubscriptionMode, UpdateKind},
};

/// A contended listener lock refuses the observation without losing it and
/// publishes no wake, so only this definite-not-lost case retries on a timer.
/// An empty observation waits for the source wake instead.
const BUSY_RETRY: Duration = Duration::from_millis(15);

mod codec;

mod patch;
mod resync;

#[cfg(test)]
mod tests;

pub(super) fn subscribe(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    _limits: &Limits,
    streams: &StreamRegistry,
) {
    let id = request.id.clone();
    let payload: WireSubscribeRequest = match serde_json::from_value(request.arguments) {
        Ok(payload) => payload,
        Err(error) => {
            return writer.send_failed(
                id,
                WireBackendError::invalid(format!("subscribe request: {error}")),
            );
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return writer.send_failed(id, schema_mismatch(payload.schema));
    }
    if payload.subscription == 0 {
        return writer.send_failed(
            id,
            WireBackendError::invalid("subscription ids start at one"),
        );
    }
    match streams.check_available(payload.subscription) {
        Ok(()) => {}
        Err(ReserveError::Capacity | ReserveError::MembersAlreadyOpen) => {
            return writer.send_failed(
                id,
                WireBackendError::new(
                    WireErrorCode::Backpressure,
                    format!("this connection already holds {MAX_SUBSCRIPTIONS} subscriptions"),
                ),
            );
        }
        Err(ReserveError::Duplicate) => {
            return writer.send_failed(
                id,
                WireBackendError::invalid("this subscription id is already open"),
            );
        }
    }
    let workspace = match payload.workspace.to_api() {
        Ok(workspace) => workspace,
        Err(error) => return writer.send_failed(id, error),
    };
    let handle = match state.handle(origin, &workspace) {
        Ok(handle) => handle,
        Err(error) => return writer.send_failed(id, error),
    };
    // The wake is registered with the snapshot/listener barrier so no committed
    // event can publish between the bootstrap cursor and the observation task.
    let wake = Arc::new(Notify::new());
    let subscribed = match handle.snapshot_subscribe(Vec::new(), Some(task::callback(&wake))) {
        Ok(subscribed) => subscribed,
        Err(error) => return writer.send_failed(id, WireBackendError::from(&error)),
    };
    let observer = SubscriptionLog::new(
        crate::logging::logger().cloned(),
        &subscribed.snapshot.cursor.service,
        &workspace,
        origin,
        payload.subscription,
    );
    start_subscription(subscribed, payload, id, observer, writer, streams, wake);
}

/// Deliver an acquired bootstrap before registering its observation task. Keeping
/// this boundary separate from workspace acquisition lets transport failures
/// release the original listener without admitting an unseen subscription.
fn start_subscription(
    subscribed: SnapshotSubscription,
    payload: WireSubscribeRequest,
    id: RequestId,
    observer: SubscriptionLog,
    writer: &Writer,
    streams: &StreamRegistry,
    wake: Arc<Notify>,
) {
    let filter_resources = payload.resources.clone();
    subscribed
        .subscription
        .set_filter(move |event| backend_event_requested(&filter_resources, event));
    let snapshot = &subscribed.snapshot;
    let (updates, result) = match encode_bootstrap(snapshot, &payload) {
        Ok(encoded) => encoded,
        Err(error) => return writer.send_failed(id, error),
    };
    let mode = SubscriptionMode::from(payload.mode);
    let revision = snapshot.cursor.revision;
    // Report the sessions actually encoded in the reply, not every backend
    // session the filters removed from a metadata or workspace control snapshot.
    let session_count = match &result {
        WireSubscribeResult::MetadataSnapshot { snapshot } => snapshot.sessions.len(),
        WireSubscribeResult::Snapshot { snapshot } => snapshot.sessions.len(),
        WireSubscribeResult::Failed { .. } => {
            unreachable!("subscribe only builds snapshot replies")
        }
    };
    // The wire DTO owns its data. Do not pin the original snapshot collection
    // throughout serialization or a slow client's chunk/queue waits.
    drop(subscribed.snapshot);
    let subscription_id = payload.subscription;
    // The backend subscription already retains events after the snapshot cursor.
    // Do not register its observer task until the initial snapshot is
    // deliverable: otherwise an oversized reply leaks an unseen subscription and
    // keeps serializing/rejecting every subsequent session event.
    if !writer.deliver_completed(
        id,
        WireSubscribeReply {
            subscription: subscription_id,
            result,
        },
    ) {
        observer.snapshot_failed();
        return;
    }
    observer.opened(mode, revision, session_count);
    let stop = Arc::new(AtomicBool::new(false));
    streams.insert_subscription(subscription_id, stop.clone());
    // Latch the same coalescing wake the task waits on, so connection teardown
    // stops observation instead of leaving it parked on the source.
    streams.wake_on_stop(subscription_id, &stop, wake.clone());
    let resources = Arc::from(payload.resources);
    let slots = streams.clone();
    let writer = writer.clone();
    tokio::spawn(async move {
        poll_subscription_updates(
            subscribed.subscription,
            subscription_id,
            observer,
            stop.clone(),
            wake,
            writer,
            resources,
            updates,
            Some(&slots),
        )
        .await;
        // The slot remains reserved until the peer acknowledges loss by
        // unsubscribing, as it does for the synchronous subscription.
    });
}

pub(super) fn unsubscribe(request: OperationRequest, writer: &Writer, streams: &StreamRegistry) {
    let id = request.id.clone();
    let payload: WireUnsubscribeRequest = match serde_json::from_value(request.arguments) {
        Ok(payload) => payload,
        Err(error) => {
            return writer.send_failed(
                id,
                WireBackendError::invalid(format!("unsubscribe: {error}")),
            );
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return writer.send_failed(id, schema_mismatch(payload.schema));
    }
    let removed = streams.remove(payload.subscription);
    writer.send_result(OperationResult::new(
        id,
        outcome::completed(&WireUnsubscribed {
            subscription: payload.subscription,
            removed,
        }),
    ));
}

/// Run one observation to its terminal barrier for tests that publish before
/// it starts. This owns its wake, so it is not woken by later source changes;
/// tests that need those pass their own wake to [`run_poller_for_test`].
#[cfg(test)]
pub(crate) fn poll_subscription(
    subscription: octarium_api::Subscription<BackendEvent>,
    id: u64,
    _workspace: octarium_wire::ids::WireWorkspaceKey,
    stop: Arc<AtomicBool>,
    writer: Writer,
    _limits: Limits,
    resources: Vec<WireSubscriptionResource>,
) {
    run_poller_for_test(
        subscription,
        id,
        SubscriptionLog::disabled(),
        stop,
        Arc::new(Notify::new()),
        writer,
        resources,
        SubscriptionPatchState::default(),
    );
}

/// Drive the same observation task the daemon spawns, on a runtime this test
/// owns and with the wake its source already holds. A test that flips `stop`
/// directly instead of dropping the registry handle must also wake the source
/// (close the hub): production latches the registry wake, so no flag poll
/// remains.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn run_poller_for_test(
    subscription: octarium_api::Subscription<BackendEvent>,
    id: u64,
    observer: SubscriptionLog,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
    writer: Writer,
    resources: Vec<WireSubscriptionResource>,
    updates: SubscriptionPatchState,
) {
    test_runtime().block_on(poll_subscription_updates(
        subscription,
        id,
        observer,
        stop,
        wake,
        writer,
        Arc::from(resources),
        updates,
        None,
    ));
}

#[cfg(test)]
fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a test runtime for one observation task")
}

/// What one encoded observation did with the event it polled.
enum Delivery {
    Prepared(UpdateKind, PreparedPayload),
    /// The resource filter removed the event; the delivered baseline stays put.
    Filtered,
    Unrepresentable,
    Lost,
}

#[allow(clippy::too_many_arguments)]
async fn poll_subscription_updates(
    subscription: octarium_api::Subscription<BackendEvent>,
    id: u64,
    mut observer: SubscriptionLog,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
    writer: Writer,
    resources: Arc<[WireSubscriptionResource]>,
    mut updates: SubscriptionPatchState,
    slots: Option<&StreamRegistry>,
) {
    let sender = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &wake,
    };
    let enqueue = |pending: &mut Option<Vec<u8>>| {
        if let Some(slots) = slots {
            slots
                .with_matching(id, &stop, || task::queue(&writer, pending))
                .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "subscription closed"))
        } else {
            task::queue(&writer, pending);
            Ok(())
        }
    };
    let mut last_delivered = updates.revision();
    while !stop.load(Ordering::Acquire) {
        if observer.queue_observation_due()
            && let Ok(stats) = subscription.try_queue_stats()
        {
            observer.queue_observed(stats);
        }
        let polled = match subscription.try_poll() {
            Ok(polled) => polled,
            Err(error) if error.code == ErrorCode::Busy => {
                // Listener observation uses a non-blocking lock. Contention is
                // backpressure, not loss: retry without disturbing the lag
                // barrier or ending a healthy subscription.
                if !task::wait(&stop, &writer, &wake, Some(BUSY_RETRY)).await {
                    return;
                }
                continue;
            }
            Err(error) => {
                // A poller that cannot read its subscription must still make
                // the loss explicit. Keep retrying the barrier for the same
                // bounded window as a result write before ending the poller.
                let reason = format!("the subscription cannot be read: {error}");
                resync_or_close(
                    &sender,
                    id,
                    last_delivered,
                    ResyncReason::PollFailed,
                    &reason,
                    &observer,
                    enqueue,
                )
                .await;
                return;
            }
        };
        match polled {
            SubscriptionPoll::Empty => {
                // The hub wakes this task after every committed event that
                // passes the resource filter, so an idle subscription parks on
                // the source instead of sampling it.
                if !task::wait(&stop, &writer, &wake, None).await {
                    return;
                }
            }
            SubscriptionPoll::Event(mut event) => {
                let revision = event.cursor.revision;
                event.value = updates.prepare(event.value);
                if !updates.observes(&event.value) {
                    continue;
                }
                // Patch encoding uses the blocking budget; waiting for the
                // writer to drain does not.
                let step = {
                    let writer = writer.clone();
                    let resources = resources.clone();
                    let value = event.value;
                    move || {
                        let body = match updates.encode(&value, revision) {
                            Ok(body) => body,
                            Err(_) => return (updates, value, Delivery::Unrepresentable),
                        };
                        if !event_requested(&resources, &body) {
                            return (updates, value, Delivery::Filtered);
                        }
                        let kind = UpdateKind::of(&body);
                        let wire = WireSubscriptionEvent {
                            subscription: id,
                            revision,
                            event: body,
                        };
                        let delivery = match writer.prepare_payload(FrameKind::Event, wire) {
                            Ok(payload) => Delivery::Prepared(kind, payload),
                            Err(_) => Delivery::Lost,
                        };
                        (updates, value, delivery)
                    }
                };
                let Some((moved, value, delivery)) = task::blocking(step).await else {
                    // The step ended without reporting its delivery, so the
                    // writer may hold a partial transfer; recover through a
                    // barrier instead of resuming the delta stream.
                    resync_or_close(
                        &sender,
                        id,
                        last_delivered,
                        ResyncReason::DeliveryLost,
                        "subscription delivery lost; caller must resnapshot",
                        &observer,
                        enqueue,
                    )
                    .await;
                    return;
                };
                updates = moved;
                let delivery = match delivery {
                    Delivery::Prepared(kind, payload) => {
                        let sent = sender
                            .event(
                                id,
                                payload,
                                Duration::from_millis(20),
                                task::ChunkFailure::CloseLane,
                                enqueue,
                            )
                            .await;
                        if sent.is_ok() {
                            updates.commit(value, revision);
                            last_delivered = revision;
                            observer.update_delivered(revision, kind);
                            continue;
                        }
                        Delivery::Lost
                    }
                    other => other,
                };
                match delivery {
                    Delivery::Prepared(..) => unreachable!(),
                    Delivery::Filtered => {}
                    Delivery::Unrepresentable => {
                        // Never patch across an unrepresentable state.
                        resync_or_close(
                            &sender,
                            id,
                            last_delivered,
                            ResyncReason::UpdateUnrepresentable,
                            "session update cannot be represented",
                            &observer,
                            enqueue,
                        )
                        .await;
                        return;
                    }
                    Delivery::Lost => {
                        // Never resume a delta stream across a dropped event.
                        resync_or_close(
                            &sender,
                            id,
                            last_delivered,
                            ResyncReason::DeliveryLost,
                            "subscription delivery lost; caller must resnapshot",
                            &observer,
                            enqueue,
                        )
                        .await;
                        return;
                    }
                }
            }
            SubscriptionPoll::ResyncRequired { cursor } => {
                // Capture a short-lived overflow even if the periodic sample
                // preceded it. Observation failure never changes recovery.
                if observer.queue_observation_enabled()
                    && let Ok(stats) = subscription.try_queue_stats()
                {
                    observer.queue_observed(stats);
                }
                resync_or_close(
                    &sender,
                    id,
                    cursor.revision,
                    ResyncReason::HubLagged,
                    "the daemon subscription lagged; caller must resnapshot",
                    &observer,
                    enqueue,
                )
                .await;
                // Hub overflow is sticky: this subscription cannot deliver
                // events again. One barrier hands recovery to the client's
                // atomic resubscribe; dropping it releases the old listener.
                return;
            }
            SubscriptionPoll::Closed => return,
        }
    }
}

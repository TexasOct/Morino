//! Backend-wide `observe.notifications` stream.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use morino_api::{
    SubscriptionPoll,
    observe::{Control, Cursor, Interest, Open},
};
use morino_protocol::{FrameKind, OperationRequest, OperationResult};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    notifications::{WireNotificationBaseline, WireNotificationDelta},
    observe::{WireBaseline, WireChange, WireControl, WireDelivery, WireEvent, WireInterest, WireStreamId},
};
use tokio::sync::{Notify, oneshot};

use super::{StreamRegistry, task};
use crate::{
    backend::state::DaemonState,
    ipc::{
        control::writer::{CloseReason, PreparedPayload, Writer},
        outcome,
    },
};

const POLL: Duration = Duration::from_millis(250);

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let open = match serde_json::from_value::<WireControl>(request.arguments)
        .ok()
        .and_then(|control| Control::try_from(control).ok())
    {
        Some(Control::Open(open)) if matches!(open.interest, Interest::Notifications { .. }) => {
            open
        }
        _ => {
            return writer.send_failed(
                id,
                WireBackendError::invalid("expected a notifications Open"),
            );
        }
    };
    let service = state
        .bootstrap()
        .service
        .to_api()
        .expect("daemon service identity");
    if open.stream.service != service
        || id.backend != state.info().backend_id
        || id.epoch != state.info().epoch
        || open.request.sequence != id.sequence
    {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "notification observation names a different service or request",
            ),
        );
    }
    let subscription = open.stream.subscription.0.get();
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "notification observation slot unavailable",
            ),
        );
    }
    let notify = Arc::new(Notify::new());
    streams.wake_on_stop(subscription, &stop, notify.clone());
    let (start, started) = oneshot::channel();
    let _observer = tokio::spawn({
        let state = state.clone();
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(state, origin, open, writer, stop.clone(), notify, &slots).await;
            }
            slots.remove_if_same(subscription, &stop);
        }
    });
    if writer.deliver_result(OperationResult::new(id, outcome::completed(&subscription))) {
        let _ = start.send(());
    }
}

struct PresenceGuard {
    state: Arc<DaemonState>,
    origin: u64,
}

impl Drop for PresenceGuard {
    fn drop(&mut self) {
        self.state.notifications.clear_origin_presence(self.origin);
    }
}

async fn run(
    state: Arc<DaemonState>,
    origin: u64,
    open: Open,
    writer: Writer,
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    slots: &StreamRegistry,
) {
    let _presence = state.paired_device_id(origin).map(|device_id| {
        state
            .notifications
            .set_origin_connected_if_absent(origin, device_id);
        PresenceGuard {
            state: Arc::clone(&state),
            origin,
        }
    });
    let subscription = open.stream.subscription.0.get();
    let sender = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &notify,
    };
    let enqueue = |pending: &mut Option<Vec<u8>>| {
        slots
            .with_matching(subscription, &stop, || task::queue(&writer, pending))
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotOpen, "notification observer closed")
            })
    };
    let wake = task::callback(&notify);
    let Ok(bootstrap) = state.notifications.subscribe(Some(wake)) else {
        return;
    };
    let mut cursor = Cursor(0);
    let mut resync_reason = None;

    // Initial baseline never marks records deliverable.
    let baseline_event = WireSubscriptionEvent {
        subscription,
        revision: cursor.0,
        event: WireSubscriptionEventBody::NotificationObservation {
            observation: Box::new(WireEvent {
                stream: WireStreamId::from(&open.stream),
                interest: WireInterest::try_from(&open.interest)
                    .expect("validated notifications interest"),
                delivery: WireDelivery::Baseline {
                    opened: (&open.request).into(),
                    cursor,
                    value: Box::new(WireBaseline::Notifications(WireNotificationBaseline::from(
                        &bootstrap.snapshot,
                    ))),
                },
            }),
        },
    };
    let payload = task::blocking({
        let writer = writer.clone();
        move || writer.prepare_payload(FrameKind::Event, baseline_event)
    })
    .await;
    let Some(Ok(payload)) = payload else {
        return;
    };
    if sender
        .event(
            subscription,
            payload,
            Duration::from_millis(20),
            task::ChunkFailure::CloseLane,
            enqueue,
        )
        .await
        .is_err()
    {
        return;
    }

    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        let mut drained = false;
        loop {
            if stop.load(Ordering::Acquire) || writer.is_closed() {
                return;
            }
            match bootstrap.subscription.try_poll() {
                Ok(SubscriptionPoll::Empty) => break,
                Ok(SubscriptionPoll::Event(event)) => {
                    drained = true;
                    let Some(next) = cursor.0.checked_add(1).map(Cursor) else {
                        resync_reason = Some("notification cursor exhausted");
                        break;
                    };
                    let delta_event = WireSubscriptionEvent {
                        subscription,
                        revision: next.0,
                        event: WireSubscriptionEventBody::NotificationObservation {
                            observation: Box::new(WireEvent {
                                stream: WireStreamId::from(&open.stream),
                                interest: WireInterest::try_from(&open.interest)
                                    .expect("validated notifications interest"),
                                delivery: WireDelivery::Change {
                                    base: cursor,
                                    cursor: next,
                                    value: Box::new(WireChange::Notifications(
                                        WireNotificationDelta::from(&event.value),
                                    )),
                                },
                            }),
                        },
                    };
                    let payload = task::blocking({
                        let writer = writer.clone();
                        move || writer.prepare_payload(FrameKind::Event, delta_event)
                    })
                    .await;
                    let Some(Ok(payload)) = payload else {
                        return;
                    };
                    if sender
                        .event(
                            subscription,
                            payload,
                            Duration::from_millis(20),
                            task::ChunkFailure::CloseLane,
                            enqueue,
                        )
                        .await
                        .is_err()
                    {
                        return;
                    }
                    cursor = next;
                }
                Ok(SubscriptionPoll::ResyncRequired { .. }) => {
                    resync_reason = Some("notification stream lagged");
                    break;
                }
                Ok(SubscriptionPoll::Closed) | Err(_) => return,
            }
        }
        if resync_reason.is_some() {
            break;
        }
        if !drained && !task::wait(&stop, &writer, &notify, Some(POLL)).await {
            break;
        }
    }
    if stop.load(Ordering::Acquire) || writer.is_closed() {
        return;
    }
    let resync = WireResync {
        subscription,
        revision: cursor.0,
        reason: resync_reason.unwrap_or("notification observation unavailable").into(),
    };
    let lost = match writer.prepare_payload(FrameKind::Resync, &resync) {
        Ok(PreparedPayload::Frame(frame)) => sender
            .frame(frame, Duration::ZERO, enqueue)
            .await
            .is_err_and(|error| error.code != WireErrorCode::NotOpen),
        _ => slots.with_matching(subscription, &stop, || ()).is_some(),
    };
    if lost {
        writer.close(CloseReason::SubscriptionLoss);
    }
}

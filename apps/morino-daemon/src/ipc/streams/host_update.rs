//! Host update progress observation stream (`host.update_observe`).
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use morino_protocol::{FrameKind, OperationRequest, OperationResult};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    host_update::WireHostUpdateObserveRequest,
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
};
use tokio::sync::{Notify, oneshot};

use super::{StreamRegistry, task};
use crate::{
    backend::state::DaemonState,
    ipc::{control::writer::Writer, outcome},
};

pub(super) fn open(
    state: &Arc<DaemonState>,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let Ok(req) = serde_json::from_value::<WireHostUpdateObserveRequest>(request.arguments) else {
        return writer.send_failed(
            id,
            WireBackendError::invalid("invalid host update observe request"),
        );
    };
    if let Err(error) = state.check_host_service(req.schema, &req.service) {
        return writer.send_failed(id, error);
    }
    let Some(updater) = state.updater.clone() else {
        return writer.send_failed(
            id,
            WireBackendError::unsupported("host updater unavailable"),
        );
    };
    let subscription = req.subscription;
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "host update observation slot unavailable",
            ),
        );
    }
    let wake = Arc::new(Notify::new());
    streams.wake_on_stop(subscription, &stop, wake.clone());
    let (start, started) = oneshot::channel();
    let rx = updater.subscribe();
    let _observer = tokio::spawn({
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(subscription, rx, writer, stop.clone(), wake, &slots).await;
            }
            slots.remove_if_same(subscription, &stop);
        }
    });
    if writer.deliver_result(OperationResult::new(id, outcome::completed(&subscription))) {
        let _ = start.send(());
    }
}

async fn run(
    subscription: u64,
    mut rx: tokio::sync::watch::Receiver<morino_wire::host_update::WireHostUpdateSnapshot>,
    writer: Writer,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
    slots: &StreamRegistry,
) {
    let sender = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &wake,
    };
    let enqueue = |pending: &mut Option<Vec<u8>>| {
        slots
            .with_matching(subscription, &stop, || task::queue(&writer, pending))
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotOpen, "host update observer closed")
            })
    };
    let mut revision = 0_u64;
    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        let snapshot = rx.borrow().clone();
        revision = revision.saturating_add(1);
        let event = WireSubscriptionEvent {
            subscription,
            revision,
            event: WireSubscriptionEventBody::HostUpdateChanged {
                update: Box::new(snapshot),
            },
        };
        if let Ok(frame) = writer.prepare_payload(FrameKind::Event, &event)
            && sender
                .event(
                    subscription,
                    frame,
                    Duration::from_millis(20),
                    task::ChunkFailure::CloseLane,
                    enqueue,
                )
                .await
                .is_err()
        {
            break;
        }
        tokio::select! {
            biased;
            _ = wake.notified() => {}
            _ = writer.terminated() => break,
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
            }
        }
    }
}

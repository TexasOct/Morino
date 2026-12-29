//! Per-device automatic route broadcast stream (`host.device_routes_observe`).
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
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
    pairing::WireDeviceRoutesObserve,
};
use tokio::sync::{Notify, oneshot};

use super::{StreamRegistry, task};
use crate::{
    backend::state::DaemonState,
    ipc::{control::writer::Writer, outcome},
};

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let Ok(req) = serde_json::from_value::<WireDeviceRoutesObserve>(request.arguments) else {
        return writer.send_failed(
            id,
            WireBackendError::invalid("invalid device routes observe request"),
        );
    };
    if let Err(error) = state.check_host_service(req.schema, &req.service) {
        return writer.send_failed(id, error);
    }
    let Some(device_id) = state.paired_device_id(origin) else {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Rejected,
                "device routes observe requires a paired device connection",
            ),
        );
    };
    let Some(remote_tls) = state.remote_tls.clone() else {
        return writer.send_failed(
            id,
            WireBackendError::unsupported("remote pairing is unavailable"),
        );
    };
    let subscription = req.subscription;
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "device routes observation slot unavailable",
            ),
        );
    }
    let wake = Arc::new(Notify::new());
    streams.wake_on_stop(subscription, &stop, wake.clone());
    let (start, started) = oneshot::channel();
    let rx = remote_tls.subscribe_route_revision();
    let _observer = tokio::spawn({
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(
                    remote_tls,
                    device_id,
                    subscription,
                    rx,
                    writer,
                    stop.clone(),
                    wake,
                    &slots,
                )
                .await;
            }
            slots.remove_if_same(subscription, &stop);
        }
    });
    if writer.deliver_result(OperationResult::new(id, outcome::completed(&subscription))) {
        let _ = start.send(());
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    remote_tls: crate::remote_tls::Control,
    device_id: String,
    subscription: u64,
    mut rx: tokio::sync::watch::Receiver<u64>,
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
                WireBackendError::new(WireErrorCode::NotOpen, "device routes observer closed")
            })
    };
    let mut seq = 0_u64;
    let mut first = true;
    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        let bundle = {
            let remote_tls = remote_tls.clone();
            let device_id = device_id.clone();
            task::blocking(move || remote_tls.device_routes(device_id)).await
        };
        match bundle {
            Some(Ok(bundle)) => {
                seq = seq.saturating_add(1);
                let revision = bundle.route_revision.max(seq);
                let event = WireSubscriptionEvent {
                    subscription,
                    revision,
                    event: WireSubscriptionEventBody::DeviceRoutesChanged {
                        bundle: Box::new(bundle),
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
            }
            Some(Err(_)) | None => {
                if !first {
                    break;
                }
            }
        }
        first = false;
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

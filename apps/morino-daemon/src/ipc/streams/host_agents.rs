//! Host agent configuration and probe observation stream (`host.agents_observe`).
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
    host_agents::{WireHostAgentsObserveRequest, WireHostAgentsSnapshot},
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
};
use tokio::sync::{Notify, oneshot};

use super::{StreamRegistry, task};
use crate::{
    backend::state::DaemonState,
    ipc::{control::writer::Writer, outcome},
};

const COALESCE_WINDOW: Duration = Duration::from_millis(40);

pub(super) fn open(
    state: &Arc<DaemonState>,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let Ok(req) = serde_json::from_value::<WireHostAgentsObserveRequest>(request.arguments) else {
        return writer.send_failed(
            id,
            WireBackendError::invalid("invalid host agents observe request"),
        );
    };
    if let Err(error) = state.check_host_service(req.schema, &req.service) {
        return writer.send_failed(id, error);
    }
    let subscription = req.subscription;
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "host agents observation slot unavailable",
            ),
        );
    }
    let wake = Arc::new(Notify::new());
    streams.wake_on_stop(subscription, &stop, wake.clone());
    // Subscribe BEFORE acknowledging the open request so no mutation between
    // subscribe and the first snapshot read can be missed.
    let rx = state.agents_config.subscribe();
    let (start, started) = oneshot::channel();
    let _observer = tokio::spawn({
        let state = state.clone();
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(state, subscription, rx, writer, stop.clone(), wake, &slots).await;
            }
            slots.remove_if_same(subscription, &stop);
        }
    });
    if writer.deliver_result(OperationResult::new(id, outcome::completed(&subscription))) {
        let _ = start.send(());
    }
}

async fn run(
    state: Arc<DaemonState>,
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
                WireBackendError::new(WireErrorCode::NotOpen, "host agents observer closed")
            })
    };
    let mut revision = 0_u64;
    let mut first = true;
    let mut last_sent: Option<WireHostAgentsSnapshot> = None;

    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        // Mark the watch revision seen BEFORE reading the snapshot so any
        // concurrent write marks `rx` dirty for the next iteration.
        let _ = rx.borrow_and_update();
        let snapshot = {
            let agents_config = state.agents_config.clone();
            let refresh = first;
            task::blocking(move || {
                if refresh {
                    agents_config.snapshot_and_refresh()
                } else {
                    agents_config.snapshot()
                }
            })
            .await
        };
        first = false;
        let Some(snapshot) = snapshot else {
            break;
        };
        if last_sent.as_ref() != Some(&snapshot) {
            let next_revision = revision.saturating_add(1);
            let event = WireSubscriptionEvent {
                subscription,
                revision: next_revision,
                event: WireSubscriptionEventBody::HostAgentsChanged {
                    agents: Box::new(snapshot.clone()),
                },
            };
            if stop.load(Ordering::Acquire) {
                return;
            }
            let payload = task::blocking({
                let writer = writer.clone();
                move || writer.prepare_payload(FrameKind::Event, event)
            })
            .await;
            let Some(Ok(payload)) = payload else {
                break;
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
                break;
            }
            revision = next_revision;
            last_sent = Some(snapshot);
        }

        let changed = tokio::select! {
            biased;
            _ = wake.notified() => false,
            _ = writer.terminated() => break,
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                true
            }
        };
        if changed {
            // Coalesce burst mutations / probe completions.
            tokio::select! {
                _ = wake.notified() => {}
                () = writer.terminated() => break,
                () = tokio::time::sleep(COALESCE_WINDOW) => {}
            }
        }
    }
}

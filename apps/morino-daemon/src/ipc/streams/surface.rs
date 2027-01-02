//! Backend-wide authoritative workspace tab, focus, and form-factor layout
//! observation stream (`observe.surface`).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use morino_api::observe::{Control, Interest, Open};
use morino_domain::workspace::ClientFormFactor;
use morino_protocol::{FrameKind, OperationRequest, OperationResult};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::WireControl,
};
use tokio::sync::{Notify, oneshot};

use super::{
    StreamRegistry,
    presence::{OriginPresenceHandle, wait_with_presence},
    task,
};
use crate::{
    backend::state::DaemonState,
    ipc::{
        control::writer::{CloseReason, PreparedPayload, Writer},
        outcome,
    },
};

const COALESCE_WINDOW: Duration = Duration::from_millis(50);

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let (open, form_factor) = match serde_json::from_value::<WireControl>(request.arguments)
        .ok()
        .and_then(|control| Control::try_from(control).ok())
    {
        Some(Control::Open(open)) => match &open.interest {
            Interest::SurfaceState { form_factor, .. } => {
                let ff = *form_factor;
                (open, ff)
            }
            _ => {
                return writer.send_failed(
                    id,
                    WireBackendError::invalid("expected a surface state Open"),
                );
            }
        },
        _ => {
            return writer.send_failed(
                id,
                WireBackendError::invalid("expected a surface state Open"),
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
                "surface observation names a different service or request",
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
                "surface observation slot unavailable",
            ),
        );
    }
    let notify = state.surface.notifier();
    let presence = state.origin_presence(origin);
    streams.wake_on_stop(subscription, &stop, notify.clone());
    let (start, started) = oneshot::channel();
    let _observer = tokio::spawn({
        let state = state.clone();
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(
                    state,
                    open,
                    form_factor,
                    writer,
                    stop.clone(),
                    notify,
                    &slots,
                    presence,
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
    state: Arc<DaemonState>,
    open: Open,
    form_factor: ClientFormFactor,
    writer: Writer,
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    slots: &StreamRegistry,
    presence: OriginPresenceHandle,
) {
    use morino_wire::lifecycle::WireClientPresence;

    let subscription = open.stream.subscription.0.get();
    let sender = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &notify,
    };
    let enqueue = |pending: &mut Option<Vec<u8>>| {
        slots
            .with_matching(subscription, &stop, || task::queue(&writer, pending))
            .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "surface observer closed"))
    };
    let mut seq = 0_u64;
    let mut last_sent_revision: Option<u64> = None;

    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        let mode = presence.get();
        if last_sent_revision.is_some() && mode == WireClientPresence::Parked {
            if !wait_with_presence(&stop, &writer, &notify, &presence, None).await {
                break;
            }
            continue;
        }
        let snap = state.surface.snapshot(form_factor);
        let rev = snap.revision;
        if last_sent_revision == Some(rev) {
            if !wait_with_presence(&stop, &writer, &notify, &presence, None).await {
                break;
            }
            continue;
        }
        let next_seq = seq.saturating_add(1);
        let event = WireSubscriptionEvent {
            subscription,
            revision: next_seq,
            event: WireSubscriptionEventBody::SurfaceSnapshot(snap),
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
        seq = next_seq;
        last_sent_revision = Some(rev);

        // Coalesce burst mutations with a short Latest-Wins window (relaxed in background).
        if !wait_with_presence(&stop, &writer, &notify, &presence, None).await {
            break;
        }
        if presence.get() == WireClientPresence::Active {
            let window = COALESCE_WINDOW;
            tokio::select! {
                () = writer.terminated() => break,
                () = presence.notified() => {},
                () = tokio::time::sleep(window) => {}
            }
        } else {
            let window = presence.coalesce_window();
            let before = rev;
            tokio::select! {
                () = writer.terminated() => break,
                () = presence.notified() => {},
                () = tokio::time::sleep(window) => {}
            }
            let after = state.surface.snapshot(form_factor).revision;
            let collapsed = after.saturating_sub(before);
            if collapsed > 1 {
                morino_telemetry::sync::record_coalesce_batch(
                    state.sync_telemetry(),
                    crate::logging::logger(),
                    "surface",
                    "background",
                    "latest_wins",
                    collapsed - 1,
                    collapsed - 1,
                    1,
                    window.as_millis() as u64,
                );
            }
        }
    }
    if stop.load(Ordering::Acquire) || writer.is_closed() {
        return;
    }
    let resync = WireResync {
        subscription,
        revision: seq,
        reason: "surface observation unavailable".into(),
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

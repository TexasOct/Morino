//! Resync barrier delivery and bounded close semantics for workspace subscriptions.
#[cfg(test)]
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use morino_protocol::FrameKind;
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::WireResync,
};

use super::super::task;
#[cfg(test)]
use crate::ipc::control::writer::Writer;
use crate::{
    ipc::control::writer::{CloseReason, PreparedPayload, RESULT_DELIVERY_TIMEOUT},
    logging::subscription::{ResyncReason, SubscriptionLog},
};

/// Writer space is republished per frame, so a refused barrier is retried
/// within its delivery window instead of being reported as loss.
#[cfg(test)]
const RESYNC_RETRY: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResyncDelivery {
    Delivered,
    Cancelled,
    Failed,
}

/// Start the bounded window in which a dropped subscription must publish its
/// resync barrier. A lane that cannot accept the barrier is closed when the
/// window expires, so a consumer never mistakes the silence for a live stream.
#[cfg(test)]
fn describe_resync_wait(deadline: &mut Option<Instant>) {
    deadline.get_or_insert_with(|| Instant::now() + RESULT_DELIVERY_TIMEOUT);
}

#[cfg(test)]
pub(crate) fn retry_resync(
    writer: &Writer,
    id: u64,
    revision: u64,
    deadline: &mut Option<Instant>,
    stop: &AtomicBool,
) -> bool {
    if stop.load(Ordering::Acquire) {
        return false;
    }
    describe_resync_wait(deadline);
    if send_resync(writer, id, revision) {
        *deadline = None;
        return true;
    }
    if !stop.load(Ordering::Acquire) && deadline.is_some_and(|deadline| Instant::now() >= deadline)
    {
        writer.close(CloseReason::ResyncBarrier);
    }
    false
}

#[cfg(test)]
fn send_resync(writer: &Writer, id: u64, revision: u64) -> bool {
    writer.try_frame(
        FrameKind::Resync,
        &WireResync {
            subscription: id,
            revision,
            reason: "the client fell behind and lost subscription events".to_owned(),
        },
    )
}

/// One barrier attempt. `None` means the barrier was refused but the stream is
/// still live and inside its delivery window, so the caller pauses and retries.
#[cfg(test)]
fn attempt(
    writer: &Writer,
    id: u64,
    revision: u64,
    reason: &str,
    stop: &AtomicBool,
    deadline: Instant,
) -> Option<ResyncDelivery> {
    if stop.load(Ordering::Acquire) {
        return Some(ResyncDelivery::Cancelled);
    }
    if writer.try_frame(
        FrameKind::Resync,
        &WireResync {
            subscription: id,
            revision,
            reason: reason.to_owned(),
        },
    ) {
        return Some(ResyncDelivery::Delivered);
    }
    if stop.load(Ordering::Acquire) {
        return Some(ResyncDelivery::Cancelled);
    }
    (writer.is_closed() || Instant::now() >= deadline).then_some(ResyncDelivery::Failed)
}

/// Blocking barrier delivery, kept for tests that assert the same window the
/// observation task applies asynchronously.
#[cfg(test)]
pub(crate) fn wait_for_resync(
    writer: &Writer,
    id: u64,
    revision: u64,
    reason: &str,
    stop: &AtomicBool,
) -> ResyncDelivery {
    let deadline = Instant::now() + RESULT_DELIVERY_TIMEOUT;
    loop {
        if let Some(delivery) = attempt(writer, id, revision, reason, stop, deadline) {
            return delivery;
        }
        std::thread::sleep(RESYNC_RETRY);
    }
}

pub(super) async fn resync_or_close(
    sender: &task::Delivery<'_>,
    id: u64,
    revision: u64,
    reason: ResyncReason,
    wire_reason: &str,
    observer: &SubscriptionLog,
    enqueue: impl FnMut(&mut Option<Vec<u8>>) -> Result<(), WireBackendError>,
) {
    let writer = sender.writer;
    observer.resync_requested(revision, reason);
    let payload = writer.prepare_payload(
        FrameKind::Resync,
        WireResync {
            subscription: id,
            revision,
            reason: wire_reason.to_owned(),
        },
    );
    let delivery = match payload {
        Ok(PreparedPayload::Frame(frame)) => {
            match sender.frame(frame, RESULT_DELIVERY_TIMEOUT, enqueue).await {
                Ok(()) => ResyncDelivery::Delivered,
                Err(error) if error.code == WireErrorCode::NotOpen && !writer.is_closed() => {
                    ResyncDelivery::Cancelled
                }
                Err(_) => ResyncDelivery::Failed,
            }
        }
        _ => ResyncDelivery::Failed,
    };
    match delivery {
        ResyncDelivery::Delivered => observer.resync_delivered(revision, reason),
        ResyncDelivery::Cancelled => observer.resync_cancelled(revision, reason),
        ResyncDelivery::Failed => {
            observer.resync_failed(revision, reason);
            writer.close(CloseReason::SubscriptionLoss);
        }
    }
}

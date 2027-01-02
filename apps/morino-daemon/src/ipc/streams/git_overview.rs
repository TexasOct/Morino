//! Workspace-scoped, read-only Git status. A subscription is not a Git job.
//!
//! Git and encoding run in bounded steps; native changes wake the observer.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use morino_api::{
    WorkspaceKey,
    observe::{Control, Cursor, GitScope, Interest, Open, resources::GitOverview},
};
use morino_protocol::{FrameKind, OperationRequest};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::{WireBaseline, WireChange, WireControl, WireDelivery, WireEvent, WireGitOverview},
};
use tokio::{
    runtime::Handle,
    sync::{Notify, oneshot},
};

use super::{
    StreamRegistry,
    presence::{OriginPresenceHandle, wait_with_presence},
    task,
};
use crate::{
    backend::{
        git::overview::{Hold, Source},
        state::DaemonState,
    },
    ipc::control::writer::{CloseReason, PreparedPayload, Writer},
};

// Lease revocation is not a Git watcher event.
const LEASE_RECHECK: Duration = Duration::from_millis(40);
const DELIVERY_WAIT: Duration = Duration::from_millis(20);

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    if id.backend != state.info().backend_id || id.epoch != state.info().epoch {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::StaleEpoch,
                "Git overview names a different daemon",
            ),
        );
    }
    let admitted = (|| {
        let wire: WireControl = serde_json::from_value(request.arguments)
            .map_err(|_| WireBackendError::invalid("invalid Git overview control"))?;
        let Control::Open(open) = Control::try_from(wire)? else {
            return Err(WireBackendError::invalid("expected Git overview Open"));
        };
        let Interest::GitOverview {
            workspace,
            scope: GitScope::Workspace,
        } = &open.interest
        else {
            return Err(WireBackendError::invalid(
                "expected workspace-scoped Git overview",
            ));
        };
        if open.request.sequence != id.sequence {
            return Err(WireBackendError::invalid(
                "invalid Git overview request identity",
            ));
        }
        let _admission = state.workspace_operation()?;
        let generation = state.with_detail_source(origin, workspace, None, |backend, grant| {
            if backend.identity() != open.stream.service {
                return Err(WireBackendError::new(
                    WireErrorCode::StaleService,
                    "Git overview names a different workspace service",
                ));
            }
            Ok(grant)
        })?;
        Ok((workspace.clone(), generation, open))
    })();
    let (workspace, generation, open) = match admitted {
        Ok(value) => value,
        Err(error) => return writer.send_failed(id, error),
    };
    let subscription = open.stream.subscription.0.get();
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(WireErrorCode::Backpressure, "Git overview slot unavailable"),
        );
    }
    let Ok(runtime) = Handle::try_current() else {
        streams.remove(subscription);
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::WorkerFailed,
                "cannot start Git overview observer",
            ),
        );
    };
    let wake = Arc::new(Notify::new());
    // Bind the slot's own teardown to the producer's idle wait before anything
    // can remove it; a replaced slot never inherits this wake.
    streams.wake_on_stop(subscription, &stop, wake.clone());
    let producer = Arc::new(Producer {
        state: state.clone(),
        slots: streams.clone(),
        writer: writer.clone(),
        origin,
        workspace,
        generation,
        open,
        stop,
        wake,
        presence: state.origin_presence(origin),
    });
    // No event may precede the Completed reply that hands out the subscription.
    let (start, accepted) = oneshot::channel();
    let task = producer.clone();
    runtime.spawn(async move {
        if accepted.await.is_ok() {
            run(&task).await;
        }
        task.slots.remove_if_same(subscription, &task.stop);
    });
    if writer.deliver_completed(id, subscription) {
        let _ = start.send(());
    }
}

struct Producer {
    state: Arc<DaemonState>,
    slots: StreamRegistry,
    writer: Writer,
    origin: u64,
    workspace: WorkspaceKey,
    generation: u64,
    open: Open,
    stop: Arc<AtomicBool>,
    wake: Arc<Notify>,
    presence: OriginPresenceHandle,
}

impl Producer {
    fn subscription(&self) -> u64 {
        self.open.stream.subscription.0.get()
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.writer.is_closed()
    }

    fn with_slot<T>(&self, run: impl FnOnce() -> T) -> Option<T> {
        self.slots
            .with_matching(self.subscription(), &self.stop, run)
    }

    fn current<T>(&self, run: impl FnOnce() -> T) -> Result<T, WireBackendError> {
        self.state
            .files
            .with_current_scope(self.origin, &self.workspace, self.generation, run)
            .ok_or_else(|| {
                WireBackendError::new(WireErrorCode::NotOpen, "Git overview workspace lease ended")
            })
    }

    fn check_current(&self) -> Result<(), WireBackendError> {
        self.current(|| ())
    }

    /// Register before an archive/registry transition can start. The hold is
    /// kept until the source (including its watcher) is dropped.
    fn hold(&self) -> Result<Hold<'_>, WireBackendError> {
        let _admission = self.state.workspace_operation()?;
        self.current(|| self.state.git.overviews.hold(&self.workspace))?
    }

    fn prepare(
        &self,
        value: &GitOverview,
        revision: u64,
        next: u64,
    ) -> Result<PreparedPayload, WireBackendError> {
        let value = WireGitOverview::try_from(value)?;
        let delivery = if revision == 0 {
            WireDelivery::Baseline {
                opened: (&self.open.request).into(),
                cursor: Cursor(next),
                value: Box::new(WireBaseline::GitOverview(value)),
            }
        } else {
            WireDelivery::Change {
                base: Cursor(revision),
                cursor: Cursor(next),
                value: Box::new(WireChange::GitOverview(value)),
            }
        };
        self.writer
            .prepare_payload(
                FrameKind::Event,
                WireSubscriptionEvent {
                    subscription: self.subscription(),
                    revision: next,
                    event: WireSubscriptionEventBody::GitOverviewObservation {
                        observation: Box::new(WireEvent {
                            stream: (&self.open.stream).into(),
                            interest: (&self.open.interest).try_into()?,
                            delivery,
                        }),
                    },
                },
            )
            .map_err(|_| {
                WireBackendError::new(
                    WireErrorCode::Oversized,
                    "Git overview could not be encoded",
                )
            })
    }

    async fn deliver(
        self: &Arc<Self>,
        value: &Arc<GitOverview>,
        revision: u64,
        next: u64,
    ) -> Result<(), WireBackendError> {
        let producer = self.clone();
        let value = value.clone();
        let payload = task::blocking(move || producer.prepare(&value, revision, next))
            .await
            .ok_or_else(|| step_failed("Git overview encode step failed"))??;
        task::Delivery {
            writer: &self.writer,
            stop: &self.stop,
            wake: &self.wake,
        }
        .event(
            self.subscription(),
            payload,
            DELIVERY_WAIT,
            task::ChunkFailure::Resync,
            |pending| {
                self.with_slot(|| self.current(|| task::queue(&self.writer, pending)))
                    .ok_or_else(|| {
                        WireBackendError::new(WireErrorCode::NotOpen, "Git overview closed")
                    })?
            },
        )
        .await
    }
}

async fn run(producer: &Arc<Producer>) {
    let mut revision = 0;
    if let Err(error) = produce(producer, &mut revision).await {
        let frame = producer.writer.prepare_payload(
            FrameKind::Resync,
            WireResync {
                subscription: producer.subscription(),
                revision,
                reason: error.detail,
            },
        );
        // A terminal barrier belongs only to the original subscription, even
        // when the workspace lease is already gone.
        let queued = producer.with_slot(|| match frame {
            Ok(PreparedPayload::Frame(frame)) => producer.writer.try_enqueue_guarded(frame),
            _ => false,
        });
        if queued == Some(false) {
            producer.writer.close(CloseReason::SubscriptionLoss);
        }
    }
}

async fn produce(producer: &Arc<Producer>, revision: &mut u64) -> Result<(), WireBackendError> {
    let _hold = producer.hold()?;
    let root = {
        let state = producer.state.clone();
        let workspace = producer.workspace.clone();
        task::blocking(move || state.file_workspace_root(&workspace))
            .await
            .ok_or_else(|| step_failed("Git overview workspace root step failed"))?
    }?;
    producer.check_current()?;
    let source: Arc<Source> = {
        let state = producer.state.clone();
        let workspace = producer.workspace.clone();
        task::blocking(move || state.git.overviews.subscribe(&workspace, &root))
            .await
            .ok_or_else(|| step_failed("Git overview source step failed"))?
    }?;
    let result = observe_source(producer, revision, &source).await;
    // The last source reference can stop and join the native watcher. Keep
    // the workspace hold until that cleanup finishes, but not on the reactor.
    task::blocking(move || drop(source)).await;
    result
}

async fn observe_source(
    producer: &Arc<Producer>,
    revision: &mut u64,
    source: &Arc<Source>,
) -> Result<(), WireBackendError> {
    use morino_wire::lifecycle::WireClientPresence;

    // Install the receiver before sampling: a native change racing the first
    // sample or a slow write stays visible to this subscriber.
    let mut changes = source.changes();
    let mut sent = None;
    let mut refresh_due = Some(Instant::now());
    while !producer.stopped() {
        producer.check_current()?;
        let mode = producer.presence.get();
        if sent.is_some() && mode == WireClientPresence::Parked {
            if !wait_with_presence(
                &producer.stop,
                &producer.writer,
                &producer.wake,
                &producer.presence,
                Some(LEASE_RECHECK),
            )
            .await
            {
                break;
            }
            continue;
        }
        if changes.has_changed().unwrap_or(false)
            || refresh_due.is_some_and(|at| at <= Instant::now())
        {
            if sent.is_some() && mode == WireClientPresence::Background {
                changes.borrow_and_update();
                let window = producer.presence.coalesce_window();
                if !wait_with_presence(
                    &producer.stop,
                    &producer.writer,
                    &producer.wake,
                    &producer.presence,
                    Some(window),
                )
                .await
                {
                    break;
                }
                producer.check_current()?;
                changes.borrow_and_update();
            } else {
                changes.borrow_and_update();
            }
            let sample = source.clone();
            let (sampled, deadline) = task::blocking(move || sample.sample_with_deadline())
                .await
                .ok_or_else(|| step_failed("Git overview sample step failed"))??;
            refresh_due = deadline;
            if let Some(value) = sampled
                && !sent
                    .as_ref()
                    .is_some_and(|before| Arc::ptr_eq(before, &value))
            {
                let next = revision
                    .checked_add(1)
                    .ok_or_else(|| WireBackendError::invalid("Git overview revision exhausted"))?;
                producer.deliver(&value, *revision, next).await?;
                *revision = next;
                sent = Some(value);
            }
        }
        let wait = refresh_due.map_or(LEASE_RECHECK, |at| {
            at.saturating_duration_since(Instant::now())
                .min(LEASE_RECHECK)
        });
        tokio::select! {
            observed = changes.changed() => {
                if observed.is_err() { break; }
                // changed() consumes the notification. Make the next sample
                // due; source-side debounce still governs actual Git reads.
                refresh_due = Some(Instant::now());
            }
            () = producer.presence.notified() => {}
            running = task::wait(&producer.stop, &producer.writer, &producer.wake, Some(wait)) => {
                if !running { break; }
            }
        }
    }
    Ok(())
}

fn step_failed(detail: &str) -> WireBackendError {
    WireBackendError::new(WireErrorCode::WorkerFailed, detail)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::sync_channel;

    use morino_protocol::Limits;

    use super::*;

    /// The producer parks on [`task::wait`] between samples. A connection
    /// teardown removes the subscription slot without touching `stop` from this
    /// side, so only the slot's registered wake may end that wait.
    #[tokio::test]
    async fn slot_teardown_wakes_the_producer_wait() {
        let (sender, _receiver) = sync_channel(1);
        let writer = Writer::for_test(sender, Limits::CEILING);
        let streams = StreamRegistry::new();
        let stop = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(Notify::new());
        assert!(streams.reserve(7, stop.clone()).is_ok(), "slot reserved");
        streams.wake_on_stop(7, &stop, wake.clone());

        let (parked_stop, parked_wake) = (stop.clone(), wake.clone());
        let parked_writer = writer.clone();
        let waiter = tokio::spawn(async move {
            task::wait(
                &parked_stop,
                &parked_writer,
                &parked_wake,
                Some(Duration::from_secs(30)),
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished(), "producer must wait for a wake");

        streams.shutdown();
        assert!(
            !tokio::time::timeout(Duration::from_secs(10), waiter)
                .await
                .expect("slot teardown must wake the producer")
                .unwrap()
        );
    }
}

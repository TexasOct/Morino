//! Backend-wide observation. Scope is the authenticated registry, not the set
//! of workspace leases on this connection. No session body is read here.
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use octarium_api::{
    BackendHandle, ErrorCode, SubscriptionPoll, WorkspaceKey,
    events::Wake,
    observe::{
        Control, Cursor, Interest, Open,
        summary::{Inventory, ResidentChange, ResidentSubscription, WorkspaceChange},
    },
};
use octarium_protocol::{FrameKind, OperationRequest, OperationResult};
use octarium_store::workspaces::{RegistryAccess, WorkspaceRegistryAdapter};
use octarium_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::{
        WireBaseline, WireChange, WireControl, WireDelivery, WireEvent, WireInterest, WireStreamId,
    },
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

/// Topology and authorization changes publish no wake, so registry rows are
/// re-read on this bound. Member facts arrive through the resident feeds.
const POLL: Duration = Duration::from_millis(100);
const CONTENTION_BUDGET: Duration = Duration::from_secs(1);
const MAX_ROWS: usize = 4096;

#[cfg(test)]
mod tests;

pub(super) fn open(
    state: &Arc<DaemonState>,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
) {
    let id = request.id;
    let open = match serde_json::from_value::<WireControl>(request.arguments)
        .ok()
        .and_then(|control| Control::try_from(control).ok())
    {
        Some(Control::Open(open)) if matches!(open.interest, Interest::MemberSummaries { .. }) => {
            open
        }
        _ => {
            return writer.send_failed(
                id,
                WireBackendError::invalid("expected a member summary Open"),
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
                "member observation names a different service or request",
            ),
        );
    }
    let subscription = open.stream.subscription.0.get();
    let stop = Arc::new(AtomicBool::new(false));
    if streams.reserve_members(subscription, stop.clone()).is_err() {
        return writer.send_failed(
            id,
            WireBackendError::new(
                WireErrorCode::Backpressure,
                "member observation slot unavailable",
            ),
        );
    }
    let notify = Arc::new(Notify::new());
    // Unsubscribe and connection teardown latch this slot's stop flag and wake
    // the task; a stale observer can never inherit its replacement's slot.
    streams.wake_on_stop(subscription, &stop, notify.clone());
    // The baseline must not overtake its own Open reply. The task waits on this
    // gate and exits without publishing when the reply cannot be delivered.
    let (start, started) = oneshot::channel();
    let _observer = tokio::spawn({
        let state = state.clone();
        let writer = writer.clone();
        let slots = streams.clone();
        async move {
            if started.await.is_ok() {
                run(state, open, writer, stop.clone(), notify, &slots).await;
            }
            slots.remove_if_same(subscription, &stop);
        }
    });
    if writer.deliver_result(OperationResult::new(id, outcome::completed(&subscription))) {
        let _ = start.send(());
    }
}

struct Source {
    owner: BackendHandle,
    feed: ResidentSubscription,
}

async fn run(
    state: Arc<DaemonState>,
    open: Open,
    writer: Writer,
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    slots: &StreamRegistry,
) {
    let subscription = open.stream.subscription.0.get();
    let sender = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &notify,
    };
    let enqueue = |pending: &mut Option<Vec<u8>>| {
        slots
            .with_matching(subscription, &stop, || task::queue(&writer, pending))
            .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "member observer closed"))
    };
    let wake = task::callback(&notify);
    let mut sources = HashMap::new();
    let mut previous = None;
    let mut cursor = Cursor(0);
    let mut contended_since = None;
    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        // The registry read and every resident poll are synchronous and may
        // contend with an owner, so they never run on the reactor thread.
        let captured = task::blocking({
            let state = state.clone();
            let wake = wake.clone();
            let mut sources = std::mem::take(&mut sources);
            move || {
                let registry = state.member_registry();
                let inventory = capture(&state, &registry, &mut sources, &wake);
                (sources, inventory)
            }
        })
        .await;
        let Some((restored, inventory)) = captured else {
            break;
        };
        sources = restored;
        let inventory = match inventory {
            Ok(Some(inventory)) => {
                contended_since = None;
                inventory
            }
            Ok(None)
                if contended_since.get_or_insert_with(Instant::now).elapsed()
                    < CONTENTION_BUDGET =>
            {
                if !task::wait(&stop, &writer, &notify, Some(POLL)).await {
                    break;
                }
                continue;
            }
            _ => break,
        };
        let (next, delivery) = match &previous {
            None => (
                cursor,
                WireDelivery::Baseline {
                    opened: (&open.request).into(),
                    cursor,
                    value: Box::new(WireBaseline::MemberSummaries((&inventory).into())),
                },
            ),
            Some(before) => {
                let changes = changes(before, &inventory);
                if changes.is_empty() {
                    if !task::wait(&stop, &writer, &notify, Some(POLL)).await {
                        break;
                    }
                    continue;
                }
                let Some(next) = cursor.0.checked_add(1).map(Cursor) else {
                    break;
                };
                (
                    next,
                    WireDelivery::Change {
                        base: cursor,
                        cursor: next,
                        value: Box::new(WireChange::MemberSummaries(
                            changes.iter().map(Into::into).collect(),
                        )),
                    },
                )
            }
        };
        let event = WireSubscriptionEvent {
            subscription: open.stream.subscription.0.get(),
            revision: next.0,
            event: WireSubscriptionEventBody::MemberObservation {
                observation: Box::new(WireEvent {
                    stream: WireStreamId::from(&open.stream),
                    interest: WireInterest::try_from(&open.interest)
                        .expect("validated member interest"),
                    delivery,
                }),
            },
        };
        // Recheck unsubscribe before delivery so a stopped observer never
        // publishes an event its lane no longer owns.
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
        cursor = next;
        previous = Some(inventory);
        if !task::wait(&stop, &writer, &notify, Some(POLL)).await {
            break;
        }
    }
    if stop.load(Ordering::Acquire) || writer.is_closed() {
        return;
    }
    let resync = WireResync {
        subscription: open.stream.subscription.0.get(),
        revision: cursor.0,
        reason: "member observation unavailable".into(),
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

fn capture(
    state: &DaemonState,
    registry: &WorkspaceRegistryAdapter,
    sources: &mut HashMap<WorkspaceKey, Source>,
    wake: &Wake,
) -> Result<Option<Inventory>, octarium_api::BackendError> {
    let RegistryAccess::Ready(mut inventory) = registry.try_member_inventory(MAX_ROWS)? else {
        return Ok(None);
    };
    let owners = state.resident_sources();
    sources.retain(|key, source| {
        owners
            .get(key)
            .is_some_and(|owner| Arc::ptr_eq(owner, &source.owner))
    });
    for row in &mut inventory.workspaces {
        if let Some(owner) = owners.get(&row.workspace)
            && !sources.contains_key(&row.workspace)
            && let Ok(feed) = owner.resident_summaries(Some(wake.clone()))
        {
            sources.insert(
                row.workspace.clone(),
                Source {
                    owner: owner.clone(),
                    feed,
                },
            );
        }
        let Some(source) = sources.get_mut(&row.workspace) else {
            continue;
        };
        let mut valid = false;
        for _ in 0..=octarium_host::SUBSCRIPTION_CAPACITY {
            match source.feed.subscription.try_poll() {
                Ok(SubscriptionPoll::Event(event)) => match event.value {
                    ResidentChange::Upsert(member) => {
                        source.feed.snapshot.insert(member.session.clone(), member);
                    }
                    ResidentChange::Withdraw(key) => {
                        source.feed.snapshot.remove(&key);
                    }
                },
                Ok(SubscriptionPoll::Empty) => {
                    valid = true;
                    break;
                }
                Err(error) if error.code == ErrorCode::Busy => return Ok(None),
                _ => break,
            }
        }
        if !valid {
            sources.remove(&row.workspace);
            continue;
        }
        for member in &mut row.members {
            if let Some(facts) = source.feed.snapshot.get(&member.session)
                && facts.membership_epoch == member.membership_epoch
            {
                *member = facts.clone();
            }
        }
    }
    let visible: std::collections::HashSet<_> = inventory
        .workspaces
        .iter()
        .map(|row| &row.workspace)
        .collect();
    sources.retain(|key, _| visible.contains(key));
    Ok(Some(inventory))
}

fn changes(before: &Inventory, after: &Inventory) -> Vec<WorkspaceChange> {
    let old: HashMap<_, _> = before
        .workspaces
        .iter()
        .map(|row| (&row.workspace, row))
        .collect();
    let next: HashMap<_, _> = after
        .workspaces
        .iter()
        .map(|row| (&row.workspace, row))
        .collect();
    old.keys()
        .filter(|key| !next.contains_key(*key))
        .map(|key| WorkspaceChange::Remove((*key).clone()))
        .chain(
            after
                .workspaces
                .iter()
                .filter(|row| old.get(&row.workspace) != Some(row))
                .map(|row| WorkspaceChange::Upsert(row.clone())),
        )
        .collect()
}

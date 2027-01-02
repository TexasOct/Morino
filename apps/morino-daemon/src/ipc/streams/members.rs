//! Backend-wide observation. Scope is the authenticated registry, not the set
//! of workspace leases on this connection. No session body is read here.
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use morino_api::{
    BackendError, BackendHandle, ErrorCode, SubscriptionPoll, WorkspaceKey,
    events::Wake,
    observe::{
        Control, Cursor, Interest, Open,
        summary::{Inventory, ResidentChange, ResidentSubscription, WorkspaceChange},
    },
};
use morino_host::SUBSCRIPTION_CAPACITY;
use morino_protocol::{FrameKind, OperationRequest, OperationResult};
use morino_store::workspaces::{RegistryAccess, WorkspaceRegistryAdapter};
use morino_wire::{
    error::{WireBackendError, WireErrorCode},
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionEventBody},
    observe::{
        WireBaseline, WireChange, WireControl, WireDelivery, WireEvent, WireInterest,
        WireInventory, WireStreamId, WireWorkspaceChange,
    },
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

/// Topology and authorization changes publish no wake, so registry rows are
/// re-read on this bound. Member facts arrive through the resident feeds.
const POLL: Duration = Duration::from_millis(100);
const CONTENTION_BUDGET: Duration = Duration::from_secs(1);
const MAX_ROWS: usize = 4096;

pub(super) fn open(
    state: &Arc<DaemonState>,
    origin: u64,
    request: OperationRequest,
    writer: &Writer,
    streams: &StreamRegistry,
    wire_schema: u32,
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
    let presence = state.origin_presence(origin);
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
                run(
                    state,
                    open,
                    writer,
                    stop.clone(),
                    notify,
                    &slots,
                    wire_schema,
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

struct Source {
    owner: BackendHandle,
    feed: ResidentSubscription,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    state: Arc<DaemonState>,
    open: Open,
    writer: Writer,
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
    slots: &StreamRegistry,
    wire_schema: u32,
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
            .ok_or_else(|| WireBackendError::new(WireErrorCode::NotOpen, "member observer closed"))
    };
    let wake = task::callback(&notify);
    let mut sources = HashMap::new();
    let mut previous = None;
    let mut cursor = Cursor(0);
    let mut contended_since = None;
    let mut last_sent_at: Option<tokio::time::Instant> = None;
    while !stop.load(Ordering::Acquire) && !writer.is_closed() {
        let mode = presence.get();
        if previous.is_some() && mode == WireClientPresence::Parked {
            if !wait_with_presence(&stop, &writer, &notify, &presence, None).await {
                break;
            }
            continue;
        }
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
        let poll_wait = match mode {
            WireClientPresence::Active => POLL,
            WireClientPresence::Background | WireClientPresence::Parked => {
                presence.coalesce_window()
            }
        };
        let (next, delivery) = match &previous {
            None => (
                cursor,
                WireDelivery::Baseline {
                    opened: (&open.request).into(),
                    cursor,
                    value: Box::new(WireBaseline::MemberSummaries(
                        WireInventory::from_api_for_schema(&inventory, wire_schema),
                    )),
                },
            ),
            Some(before) => {
                let changes = changes(before, &inventory);
                if changes.is_empty() {
                    if !wait_with_presence(&stop, &writer, &notify, &presence, Some(poll_wait))
                        .await
                    {
                        break;
                    }
                    continue;
                }
                let urgent = has_urgent_member_change(&changes);
                if mode == WireClientPresence::Background
                    && !urgent
                    && let Some(last) = last_sent_at
                {
                    let due = last + presence.coalesce_window();
                    let now = tokio::time::Instant::now();
                    if now < due {
                        if !wait_with_presence(
                            &stop,
                            &writer,
                            &notify,
                            &presence,
                            Some(due.saturating_duration_since(now)),
                        )
                        .await
                        {
                            break;
                        }
                        continue;
                    }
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
                            changes
                                .iter()
                                .map(|change| {
                                    WireWorkspaceChange::from_api_for_schema(change, wire_schema)
                                })
                                .collect(),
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
        last_sent_at = Some(tokio::time::Instant::now());
        if !wait_with_presence(&stop, &writer, &notify, &presence, Some(poll_wait)).await {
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

fn has_urgent_member_change(changes: &[morino_api::observe::summary::WorkspaceChange]) -> bool {
    use morino_api::observe::summary::{MemberSummary, TaskEvidence, Work, WorkspaceChange};

    let member_urgent = |member: &MemberSummary| {
        member.attention.permission
            || member.attention.input
            || matches!(
                member.work,
                Work::Task {
                    evidence: TaskEvidence::Succeeded | TaskEvidence::Failed,
                    ..
                }
            )
    };
    changes.iter().any(|change| match change {
        WorkspaceChange::Upsert(ws) => ws.members.iter().any(member_urgent),
        WorkspaceChange::Update {
            upserts, removals, ..
        } => !removals.is_empty() || upserts.iter().any(member_urgent),
        WorkspaceChange::Remove(_) => true,
    })
}

fn capture(
    state: &DaemonState,
    registry: &WorkspaceRegistryAdapter,
    sources: &mut HashMap<WorkspaceKey, Source>,
    wake: &Wake,
) -> Result<Option<Inventory>, BackendError> {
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
        for _ in 0..=SUBSCRIPTION_CAPACITY {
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
    let visible: HashSet<_> = inventory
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

#[cfg(test)]
mod tests {
    //! Member observation bootstraps behind its Open reply, then reports registry
    //! topology changes once and without duplicating a workspace row.
    use std::{
        num::NonZeroU64,
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };

    use morino_api::{
        WorkspaceKey,
        observe::{
            ConnectionGeneration, Control, Interest, InterestGeneration, Open, StreamId,
            SubscriptionId,
        },
    };
    use morino_protocol::{
        FrameKind, Limits, OperationName, OperationRequest, OperationResult, Outcome, RequestId,
        decode_payload, deserialize,
    };
    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        ids::WireWorkspaceKey,
        lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
        observe::{
            OPERATION_OBSERVE_MEMBERS, WireBaseline, WireChange, WireControl, WireDelivery,
            WireWorkspaceChange,
        },
        registry::WireSetWorkspaceArchived,
    };
    use tokio::runtime::{Builder, Runtime};

    use super::*;
    use crate::ipc::control::writer::Writer;

    const WAIT: Duration = Duration::from_secs(5);

    fn fixture() -> (tempfile::TempDir, Arc<DaemonState>, WorkspaceKey) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let (dir, state, workspace) = crate::backend::state::tests::fixture_with_dependencies(
            dir,
            root,
            crate::agents::fixture_dependencies(),
        );
        (dir, Arc::new(state), workspace)
    }

    fn runtime() -> Runtime {
        Builder::new_multi_thread()
            .worker_threads(2)
            .enable_time()
            .build()
            .unwrap()
    }

    fn observation(state: &DaemonState, sequence: u64, subscription: u64) -> OperationRequest {
        let service = state
            .bootstrap()
            .service
            .to_api()
            .expect("daemon service identity");
        let nonce = NonZeroU64::new(subscription).expect("subscription ids start at one");
        let open = Open {
            request: morino_api::RequestId {
                service: service.clone(),
                sequence,
            },
            stream: StreamId {
                service: service.clone(),
                connection: ConnectionGeneration(nonce),
                subscription: SubscriptionId(nonce),
                interest_generation: InterestGeneration(nonce),
            },
            interest: Interest::MemberSummaries {
                backend: service.backend.clone(),
            },
            resume: None,
        };
        OperationRequest {
            id: RequestId::new(
                state.info().backend_id.clone(),
                state.info().epoch,
                sequence,
            ),
            name: OperationName::new(OPERATION_OBSERVE_MEMBERS)
                .expect("a validated operation name"),
            arguments: serde_json::to_value(
                WireControl::try_from(&Control::Open(open)).expect("a wire control"),
            )
            .expect("serialized control"),
        }
    }

    fn reply(receiver: &mpsc::Receiver<Vec<u8>>) -> OperationResult {
        let bytes = receiver.recv_timeout(WAIT).expect("the Open reply");
        let (header, payload) = decode_payload(&bytes, &Limits::default()).expect("a daemon frame");
        assert_eq!(header.kind, FrameKind::Result);
        deserialize(payload).expect("an operation result")
    }

    fn event(receiver: &mpsc::Receiver<Vec<u8>>) -> WireSubscriptionEvent {
        let bytes = receiver
            .recv_timeout(WAIT)
            .expect("a member observation event");
        let (header, payload) = decode_payload(&bytes, &Limits::default()).expect("a daemon frame");
        assert_eq!(header.kind, FrameKind::Event);
        deserialize(payload).expect("a subscription event")
    }

    fn archive(state: &DaemonState, workspace: &WorkspaceKey) {
        let version = state
            .registry_snapshot()
            .expect("the registry snapshot")
            .version
            .expect("a registry version");
        state
            .set_workspace_archived(
                1,
                WireSetWorkspaceArchived {
                    schema: WIRE_SCHEMA_VERSION,
                    service: state.bootstrap().service,
                    workspace: workspace.into(),
                    version,
                    archived: true,
                },
            )
            .expect("the fixture workspace archives");
    }

    /// Wait for the removal of one workspace, ignoring unrelated frames.
    fn removed(
        receiver: &mpsc::Receiver<Vec<u8>>,
        workspace: &WorkspaceKey,
    ) -> WireSubscriptionEvent {
        let expected = WireWorkspaceKey::from(workspace);
        let deadline = Instant::now() + WAIT;
        loop {
            assert!(
                Instant::now() < deadline,
                "no removal arrived for the archived workspace"
            );
            let event = event(receiver);
            let WireSubscriptionEventBody::MemberObservation { observation } = &event.event else {
                panic!("member observation event");
            };
            let WireDelivery::Change { value, .. } = &observation.delivery else {
                continue;
            };
            let WireChange::MemberSummaries(changes) = value.as_ref() else {
                continue;
            };
            if changes.iter().any(
                |change| matches!(change, WireWorkspaceChange::Remove { workspace } if *workspace == expected),
            ) {
                return event;
            }
        }
    }

    #[test]
    fn member_observation_delivers_a_baseline_then_one_removal() {
        let (_dir, state, workspace) = fixture();
        let runtime = runtime();
        let _entered = runtime.enter();
        let (sender, frames) = mpsc::sync_channel(32);
        let writer = Writer::for_test(sender, Limits::default());
        let streams = StreamRegistry::new();
        assert!(
            streams
                .route(
                    &state,
                    1,
                    observation(&state, 1, 1),
                    &writer,
                    &Limits::default(),
                    WIRE_SCHEMA_VERSION,
                )
                .is_none()
        );
        let opened = reply(&frames);
        assert_eq!(opened.id.sequence, 1);
        assert!(matches!(opened.outcome, Outcome::Completed { .. }));
        let baseline = event(&frames);
        assert_eq!(baseline.subscription, 1);
        assert_eq!(baseline.revision, 0);
        let WireSubscriptionEventBody::MemberObservation { observation } = baseline.event else {
            panic!("member observation event");
        };
        let WireDelivery::Baseline { value, .. } = observation.delivery else {
            panic!("the first delivery is the baseline");
        };
        let WireBaseline::MemberSummaries(inventory) = *value else {
            panic!("a member summary baseline");
        };
        assert_eq!(
            inventory.workspaces.len(),
            1,
            "the baseline lists the fixture workspace once"
        );

        archive(&state, &workspace);
        let change = removed(&frames, &workspace);
        assert_eq!(change.revision, 1);
    }

    #[test]
    fn a_second_member_observation_is_refused_and_the_first_keeps_publishing() {
        let (_dir, state, workspace) = fixture();
        let runtime = runtime();
        let _entered = runtime.enter();
        let (sender, frames) = mpsc::sync_channel(32);
        let writer = Writer::for_test(sender, Limits::default());
        let streams = StreamRegistry::new();
        assert!(
            streams
                .route(
                    &state,
                    1,
                    observation(&state, 1, 1),
                    &writer,
                    &Limits::default(),
                    WIRE_SCHEMA_VERSION,
                )
                .is_none()
        );
        assert!(matches!(reply(&frames).outcome, Outcome::Completed { .. }));
        let _baseline = event(&frames);

        assert!(
            streams
                .route(
                    &state,
                    2,
                    observation(&state, 2, 2),
                    &writer,
                    &Limits::default(),
                    WIRE_SCHEMA_VERSION,
                )
                .is_none()
        );
        let refused = reply(&frames);
        assert_eq!(refused.id.sequence, 2);
        let Outcome::Failed { error } = refused.outcome else {
            panic!("a second member observation must be refused");
        };
        assert_eq!(
            error.code,
            serde_json::to_value(WireErrorCode::Backpressure)
                .expect("an error code")
                .as_str()
                .expect("a code string")
        );

        // The refused opener never took the live observer's slot: the original
        // subscription still reports the next registry change.
        archive(&state, &workspace);
        let change = removed(&frames, &workspace);
        assert_eq!(change.subscription, 1);
    }

    #[test]
    fn member_observation_schema_30_omits_outcome_preview_field() {
        let workspace = WorkspaceKey {
            backend: morino_api::BackendId::parse("b1").unwrap(),
            workspace: morino_domain::workspace::WorkspaceId::new(),
        };
        let inventory = Inventory {
            workspaces: vec![morino_api::observe::summary::WorkspaceMembers {
                workspace: workspace.clone(),
                coverage: morino_api::observe::summary::Coverage::Complete,
                members: vec![morino_api::observe::summary::MemberSummary {
                    session: morino_api::SessionKey {
                        workspace,
                        session: morino_domain::SessionId::new("sess-1"),
                    },
                    membership_epoch: NonZeroU64::new(1).unwrap(),
                    work: morino_api::observe::summary::Work::Task {
                        runtime_generation: NonZeroU64::new(1).unwrap(),
                        task_generation: NonZeroU64::new(1).unwrap(),
                        evidence: morino_api::observe::summary::TaskEvidence::Succeeded,
                    },
                    attention: morino_api::observe::summary::Attention {
                        permission: false,
                        input: false,
                    },
                    outcome_preview: Some("Done.".into()),
                }],
            }],
        };
        let encoded_30 = serde_json::to_value(WireInventory::from_api_for_schema(&inventory, 30))
            .expect("serialize schema 30");
        assert!(
            encoded_30["workspaces"][0]["members"][0]
                .get("outcome_preview")
                .is_none()
        );
        let encoded_31 = serde_json::to_value(WireInventory::from_api_for_schema(
            &inventory,
            WIRE_SCHEMA_VERSION,
        ))
        .expect("serialize schema 31");
        assert_eq!(
            encoded_31["workspaces"][0]["members"][0]["outcome_preview"],
            serde_json::json!("Done.")
        );
    }
}

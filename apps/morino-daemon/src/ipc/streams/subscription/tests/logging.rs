//! End-to-end checks that subscription lifecycle records stay behind the
//! delivery decisions they describe.
use std::{
    num::NonZeroUsize,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use morino_api::{
    BackendId, ServiceId, SessionKey, SnapshotSubscription, WorkspaceKey,
    events::{BackendEvent, EventHub},
    identity::EventCursor,
    snapshots::{BackendSnapshot, SessionSnapshot},
};
use morino_domain::{
    ConversationState, RuntimeState, SessionId, SessionSummary, TimelineItem,
    workspace::WorkspaceId,
};
use morino_logging::{LoggingGuard, LoggingOptions};
use morino_protocol::{
    Epoch, FrameHeader, FrameKind, HEADER_BYTES, Limits, OperationResult, Outcome, RequestId,
};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::{WireSessionKey, WireWorkspaceKey},
    lifecycle::{
        WireResync, WireSubscribeReply, WireSubscribeRequest, WireSubscribeResult,
        WireSubscriptionEvent, WireSubscriptionEventBody, WireSubscriptionMode,
        WireSubscriptionResource,
    },
    session::WireSessionSnapshot,
};
use serde_json::Value;
use tokio::sync::Notify;

use super::super::{
    patch::SubscriptionPatchState, resync::resync_or_close, run_poller_for_test,
    start_subscription, test_runtime,
};
use crate::{
    ipc::{
        control::writer::{CloseReason, Writer},
        streams::{StreamRegistry, task},
    },
    logging::subscription::{ResyncReason, SubscriptionLog},
};

fn start(directory: &Path) -> LoggingGuard {
    morino_logging::start(
        LoggingOptions::new()
            .with_directory(directory)
            .unwrap()
            .with_stderr(false)
            .with_filter("morino=debug")
            .unwrap(),
    )
    .unwrap()
}

fn records(directory: &Path, event: &str) -> Vec<Value> {
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect();
    paths.sort();
    let mut records = Vec::new();
    for path in paths {
        let json = std::fs::read_to_string(path).unwrap();
        records.extend(
            json.lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .filter(|record| record["event"] == event),
        );
    }
    records
}

fn service() -> ServiceId {
    ServiceId {
        backend: BackendId::parse("test").unwrap(),
        epoch: 1,
    }
}

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("test").unwrap(),
        workspace: WorkspaceId::parse("test").unwrap(),
    }
}

fn writer(sender: mpsc::SyncSender<Vec<u8>>) -> Writer {
    Writer::for_test(sender, Limits::default())
}

fn decoded(bytes: &[u8]) -> (FrameKind, Vec<u8>) {
    let header = FrameHeader::decode(&bytes[..HEADER_BYTES]).expect("a frame header");
    (header.kind, bytes[HEADER_BYTES..].to_vec())
}

fn session(id: &str) -> SessionSnapshot {
    let key = SessionKey {
        workspace: workspace(),
        session: SessionId::new(id),
    };
    SessionSnapshot {
        summary: SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: "/tmp/subscription-test".into(),
            name: None,
            name_display: None,
            first_message: Some(Arc::from("preview".repeat(1024))),
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        },
        key,
        opening: None,
        generation: Some(1),
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&ConversationState::default()).into(),
        reading_window: None,
        read_state: Default::default(),
        settings: Default::default(),
        runtime: RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    }
}

fn bootstrap(
    sessions: Vec<Arc<SessionSnapshot>>,
    retained_wake: Arc<()>,
) -> (
    EventHub<BackendSnapshot, BackendEvent>,
    SnapshotSubscription,
    Arc<Notify>,
) {
    let snapshot = BackendSnapshot {
        cursor: EventCursor {
            service: service(),
            revision: 0,
        },
        registry: Default::default(),
        sessions,
        terminal_agents: vec![],
        queue_recoveries: vec![],
    };
    let hub = EventHub::new(service(), snapshot);
    // The observation waits on this wake; the retained marker proves the hub
    // listener is unregistered once the task exits.
    let wake = Arc::new(Notify::new());
    let notified = wake.clone();
    let subscribed = hub
        .snapshot_subscribe(
            NonZeroUsize::new(8).unwrap(),
            Some(Arc::new(move || {
                let _ = &retained_wake;
                notified.notify_one();
            })),
        )
        .unwrap();
    (
        hub,
        SnapshotSubscription {
            snapshot: subscribed.snapshot,
            subscription: subscribed.subscription,
        },
        wake,
    )
}

fn control_request(key: &SessionKey) -> WireSubscribeRequest {
    WireSubscribeRequest {
        schema: WIRE_SCHEMA_VERSION,
        workspace: WireWorkspaceKey::from(&key.workspace),
        subscription: 9,
        resources: vec![WireSubscriptionResource::Session(WireSessionKey::from(key))],
        mode: WireSubscriptionMode::WorkspaceControl,
    }
}

#[test]
fn control_bootstrap_filters_sessions_and_first_patch_applies_to_the_delivered_reply() {
    use morino_domain::session::message::{ContentBlock, MessageRole, NormalizedMessage};
    let mut target = session("target");
    target.conversation.timeline = (0..301)
        .map(|_| {
            TimelineItem::HistoryMessage(NormalizedMessage::new(
                MessageRole::User,
                vec![ContentBlock::Text("entry".into())],
                Value::Null,
            ))
        })
        .collect();
    let retained_wake = Arc::new(());
    let (hub, subscribed, wake) = bootstrap(
        vec![Arc::new(target.clone()), Arc::new(session("unrelated"))],
        retained_wake.clone(),
    );
    let subscriptions = StreamRegistry::new();
    let (sender, receiver) = mpsc::sync_channel(16);
    let writer = writer(sender);
    // The observation runs as a task; this thread keeps reading frames.
    let runtime = test_runtime();
    let entered = runtime.enter();
    start_subscription(
        subscribed,
        control_request(&target.key),
        RequestId::new("test", Epoch(1), 1),
        SubscriptionLog::disabled(),
        &writer,
        &subscriptions,
        wake,
        crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
    );
    drop(entered);
    let frame = receiver.recv_timeout(Duration::from_secs(1)).unwrap();
    let (kind, bytes) = decoded(&frame);
    assert_eq!(kind, FrameKind::Result);
    let result: OperationResult = serde_json::from_slice(&bytes).unwrap();
    let Outcome::Completed { body } = result.outcome else {
        panic!("completed snapshot")
    };
    let reply: WireSubscribeReply = serde_json::from_value(body).unwrap();
    let WireSubscribeResult::Snapshot { snapshot } = reply.result else {
        panic!("control snapshot")
    };
    assert_eq!(
        snapshot.sessions.len(),
        1,
        "unrequested sessions are not encoded"
    );
    let baseline: SessionSnapshot = snapshot
        .sessions
        .into_iter()
        .next()
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(baseline.key, target.key);
    assert!(baseline.conversation.timeline.is_empty());
    assert!(baseline.reading_window.is_none());
    assert!(baseline.summary.first_message.as_deref().unwrap().len() <= 1024);
    let mut unrelated = session("unrelated");
    unrelated.settings.context = 3;
    hub.publish(|_| BackendEvent::SessionChanged(Arc::new(unrelated)))
        .unwrap();
    target.settings.context = 7;
    target.revision = 2;
    hub.publish(|_| BackendEvent::SessionChanged(Arc::new(target.clone())))
        .unwrap();
    let frame = receiver.recv_timeout(Duration::from_secs(1)).unwrap();
    let (kind, bytes) = decoded(&frame);
    assert_eq!(kind, FrameKind::Event);
    let event: WireSubscriptionEvent = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(event.revision, 2, "filtered revisions may be skipped");
    let WireSubscriptionEventBody::SessionUpdated { update } = event.event else {
        panic!("first patch")
    };
    assert_eq!(update.base_revision, snapshot.revision);
    let expected: SessionSnapshot = WireSessionSnapshot::try_from(&target.workspace_control())
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(update.apply(&baseline).unwrap(), expected);
    subscriptions.shutdown();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while Arc::strong_count(&retained_wake) != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "poller releases its listener"
        );
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        receiver.try_recv().is_err(),
        "no unrelated-session event was delivered"
    );
}

#[test]
fn failed_control_bootstrap_registers_no_poller_and_releases_the_listener() {
    let target = session("target");
    let retained_wake = Arc::new(());
    let (hub, subscribed, wake) = bootstrap(vec![Arc::new(target.clone())], retained_wake.clone());
    assert_eq!(Arc::strong_count(&retained_wake), 2);
    let subscriptions = StreamRegistry::new();
    let (sender, receiver) = mpsc::sync_channel(1);
    let writer = writer(sender);
    drop(receiver);
    start_subscription(
        subscribed,
        control_request(&target.key),
        RequestId::new("test", Epoch(1), 1),
        SubscriptionLog::disabled(),
        &writer,
        &subscriptions,
        wake,
        crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
    );
    assert!(subscriptions.is_empty());
    assert_eq!(
        Arc::strong_count(&retained_wake),
        1,
        "the original hub listener was unregistered"
    );
    hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
        .unwrap();
    assert_eq!(Arc::strong_count(&retained_wake), 1);
}

#[test]
fn hub_lag_logs_one_barrier_without_masking_the_resync() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(root.path());
    let logger = guard.logger().clone();
    let directory = logger.directory().expect("file logger").to_owned();
    let service = service();
    let workspace = workspace();
    let hub = EventHub::<(), BackendEvent>::new(service.clone(), ());
    let notify = Arc::new(Notify::new());
    let bootstrap = hub
        .snapshot_subscribe(
            NonZeroUsize::new(1).expect("capacity"),
            Some(task::callback(&notify)),
        )
        .expect("subscription");
    for _ in 0..2 {
        hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
            .expect("publication");
    }

    let (sender, receiver) = mpsc::sync_channel(16);
    let writer = writer(sender);
    let stop = Arc::new(AtomicBool::new(false));
    let observer = SubscriptionLog::new(Some(logger.clone()), &service, &workspace, 33, 9);
    let (finished, completion) = mpsc::channel();
    let poller = {
        let writer = writer.clone();
        let stop = stop.clone();
        thread::spawn(move || {
            run_poller_for_test(
                bootstrap.subscription,
                9,
                observer,
                stop,
                notify,
                writer,
                vec![WireSubscriptionResource::QueueRecoveries],
                SubscriptionPatchState::default(),
                crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
            );
            finished.send(()).expect("completion observer");
        })
    };

    let frame = receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("a resync barrier");
    let completed = completion.recv_timeout(Duration::from_secs(1)).is_ok();
    stop.store(true, Ordering::Release);
    poller.join().expect("poller");
    assert!(completed, "hub lag must end the obsolete poller");
    assert!(receiver.try_recv().is_err(), "exactly one barrier is sent");
    assert!(!writer.is_closed(), "the same lane accepts a replacement");

    let (kind, bytes) = decoded(&frame);
    assert_eq!(kind, FrameKind::Resync);
    let barrier: WireResync = serde_json::from_slice(&bytes).expect("resync");
    assert_eq!(barrier.subscription, 9);
    assert_eq!(barrier.revision, 2);
    assert_eq!(
        barrier.reason,
        "the daemon subscription lagged; caller must resnapshot"
    );

    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
    let queue = records(&directory, "daemon.subscription.queue.observed");
    assert_eq!(
        queue.len(),
        1,
        "periodic and final lag observations are deduplicated"
    );
    assert_eq!(queue[0]["fields"]["depth"], 0);
    assert_eq!(queue[0]["fields"]["capacity"], 1);
    assert_eq!(queue[0]["fields"]["high_water"], 1);
    assert_eq!(queue[0]["fields"]["overflows"], 1);
    assert_eq!(queue[0]["fields"]["lagged"], true);
    let requested = records(&directory, "daemon.subscription.resync.requested");
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0]["level"], "WARN");
    assert_eq!(requested[0]["fields"]["reason"], "hub_lagged");
    assert_eq!(requested[0]["fields"]["revision"], 2);
    let delivered = records(&directory, "daemon.subscription.resync.delivered");
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["level"], "INFO");
    assert_eq!(delivered[0]["fields"]["reason"], "hub_lagged");
    assert!(records(&directory, "daemon.subscription.resync.failed").is_empty());
    assert!(records(&directory, "daemon.subscription.resync.cancelled").is_empty());
    assert!(records(&directory, "daemon.subscription.snapshot_failed").is_empty());
}

#[test]
fn cancelled_resync_is_debug_and_does_not_close_the_lane() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(root.path());
    let logger = guard.logger().clone();
    let directory = logger.directory().expect("file logger").to_owned();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = writer(sender);
    let observer = SubscriptionLog::new(Some(logger.clone()), &service(), &workspace(), 33, 9);
    let stop = AtomicBool::new(true);

    let wake = Notify::new();
    let delivery = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &wake,
    };
    test_runtime().block_on(resync_or_close(
        &delivery,
        9,
        2,
        ResyncReason::PollFailed,
        "the subscription cannot be read: test",
        &observer,
        |pending| {
            task::queue(&writer, pending);
            Ok(())
        },
    ));

    assert!(!writer.is_closed());
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
    let requested = records(&directory, "daemon.subscription.resync.requested");
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0]["fields"]["reason"], "poll_failed");
    let cancelled = records(&directory, "daemon.subscription.resync.cancelled");
    assert_eq!(cancelled.len(), 1);
    assert_eq!(cancelled[0]["level"], "DEBUG");
    assert_eq!(cancelled[0]["fields"]["reason"], "poll_failed");
    assert!(records(&directory, "daemon.subscription.resync.delivered").is_empty());
    assert!(records(&directory, "daemon.subscription.resync.failed").is_empty());
}

#[test]
fn undeliverable_resync_logs_error_before_owning_the_close() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(root.path());
    let logger = guard.logger().clone();
    let directory = logger.directory().expect("file logger").to_owned();
    let (sender, _receiver) = mpsc::sync_channel(1);
    let writer = writer(sender);
    writer.close(CloseReason::WriteTransport);
    let observer = SubscriptionLog::new(Some(logger.clone()), &service(), &workspace(), 33, 9);
    let stop = AtomicBool::new(false);

    let wake = Notify::new();
    let delivery = task::Delivery {
        writer: &writer,
        stop: &stop,
        wake: &wake,
    };
    test_runtime().block_on(resync_or_close(
        &delivery,
        9,
        2,
        ResyncReason::DeliveryLost,
        "subscription delivery lost; caller must resnapshot",
        &observer,
        |pending| {
            task::queue(&writer, pending);
            Ok(())
        },
    ));

    assert!(writer.is_closed());
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
    let requested = records(&directory, "daemon.subscription.resync.requested");
    assert_eq!(requested.len(), 1);
    assert_eq!(requested[0]["fields"]["reason"], "delivery_lost");
    let failed = records(&directory, "daemon.subscription.resync.failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["level"], "ERROR");
    assert_eq!(failed[0]["fields"]["reason"], "delivery_lost");
    assert!(records(&directory, "daemon.subscription.resync.delivered").is_empty());
    assert!(records(&directory, "daemon.subscription.resync.cancelled").is_empty());
}

#[test]
fn delivered_update_is_logged_without_a_resync() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(root.path());
    let logger = guard.logger().clone();
    let directory = logger.directory().expect("file logger").to_owned();
    let service = service();
    let workspace = workspace();
    let hub = EventHub::<(), BackendEvent>::new(service.clone(), ());
    let notify = Arc::new(Notify::new());
    let bootstrap = hub
        .snapshot_subscribe(
            NonZeroUsize::new(8).expect("capacity"),
            Some(task::callback(&notify)),
        )
        .expect("subscription");
    hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
        .expect("publication");

    let (sender, receiver) = mpsc::sync_channel(16);
    let writer = writer(sender);
    let stop = Arc::new(AtomicBool::new(false));
    let observer = SubscriptionLog::new(Some(logger.clone()), &service, &workspace, 33, 9);
    let poller = {
        let writer = writer.clone();
        let stop = stop.clone();
        thread::spawn(move || {
            run_poller_for_test(
                bootstrap.subscription,
                9,
                observer,
                stop,
                notify,
                writer,
                vec![WireSubscriptionResource::QueueRecoveries],
                SubscriptionPatchState::default(),
                crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
            );
        })
    };

    let frame = receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("an event frame");
    stop.store(true, Ordering::Release);
    // Production latches the registry wake when a stream is dropped; this test
    // flips the flag directly, so it wakes the parked task through its source.
    hub.close().expect("closing the source");
    poller.join().expect("poller");
    let (kind, bytes) = decoded(&frame);
    assert_eq!(kind, FrameKind::Event);
    let event: WireSubscriptionEvent = serde_json::from_slice(&bytes).expect("event");
    assert_eq!(event.subscription, 9);
    assert_eq!(event.revision, 1);
    assert!(matches!(
        event.event,
        WireSubscriptionEventBody::QueueRecoveriesChanged
    ));

    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
    let updates = records(&directory, "daemon.subscription.update.delivered");
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["level"], "DEBUG");
    assert_eq!(updates[0]["fields"]["updates"], 1);
    assert_eq!(updates[0]["fields"]["revision"], 1);
    assert_eq!(updates[0]["fields"]["kind"], "queue_recoveries");
    assert!(records(&directory, "daemon.subscription.snapshot_failed").is_empty());
    assert!(records(&directory, "daemon.subscription.resync.requested").is_empty());
}

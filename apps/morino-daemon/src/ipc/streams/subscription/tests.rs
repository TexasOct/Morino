use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use morino_api::{
    BackendId, ServiceId,
    events::{BackendEvent, EventHub, Subscription, Wake},
};
use morino_protocol::{FrameHeader, FrameKind, HEADER_BYTES, Limits};
use morino_wire::{
    ids::{
        WireBackendId, WireFileKey, WireResourceKey, WireSessionKey, WireWorkspaceFileId,
        WireWorkspaceKey,
    },
    lifecycle::{WireResync, WireSubscriptionEvent, WireSubscriptionResource},
};
use tokio::sync::Notify;

use super::{codec::diagnostic_requested, patch::SubscriptionPatchState, run_poller_for_test};
use crate::{
    ipc::{control::writer::Writer, streams::task},
    logging::subscription::SubscriptionLog,
};

mod logging;

/// The source wake an observation parks on, shared with the hub listener.
fn source_wake() -> (Arc<Notify>, Wake) {
    let notify = Arc::new(Notify::new());
    (notify.clone(), task::callback(&notify))
}

/// Run one observation on the runtime the test owns. The poller exits through
/// the same wake the daemon latches from its registry.
fn spawn_poller(
    subscription: Subscription<BackendEvent>,
    id: u64,
    notify: Arc<Notify>,
    stop: Arc<AtomicBool>,
    writer: Writer,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        run_poller_for_test(
            subscription,
            id,
            SubscriptionLog::disabled(),
            stop,
            notify,
            writer,
            vec![WireSubscriptionResource::QueueRecoveries],
            SubscriptionPatchState::default(),
            crate::ipc::streams::presence::OriginPresenceHandle::new_active(),
        )
    })
}

fn decoded(bytes: &[u8]) -> (FrameKind, Vec<u8>) {
    let header = FrameHeader::decode(&bytes[..HEADER_BYTES]).expect("a frame header");
    (header.kind, bytes[HEADER_BYTES..].to_vec())
}

#[test]
fn a_full_writer_queue_requires_a_fresh_subscription_after_the_resync_barrier() {
    let hub = EventHub::<(), BackendEvent>::new(
        ServiceId {
            backend: BackendId::parse("test").expect("a backend identity"),
            epoch: 1,
        },
        (),
    );
    let (notify, wake) = source_wake();
    let bootstrap = hub
        .snapshot_subscribe(NonZeroUsize::new(64).expect("a queue capacity"), Some(wake))
        .expect("a subscription");
    for _ in 0..3 {
        hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
            .expect("a published event");
    }

    let (sender, receiver) = mpsc::sync_channel(1);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let poller = spawn_poller(
        bootstrap.subscription,
        9,
        notify,
        stop.clone(),
        writer.clone(),
    );

    // Keep the queue full while the poller catches up, then publish more
    // events so the overflow (and not a scheduling accident) forces lag.
    thread::sleep(Duration::from_millis(20));
    for _ in 0..10 {
        hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
            .expect("a published event");
    }
    thread::sleep(Duration::from_millis(20));

    let mut last_seen = 0_u64;
    let resync = loop {
        let bytes = receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("the resync barrier after the full queue");
        let (kind, payload) = decoded(&bytes);
        match kind {
            FrameKind::Event => {
                let event: WireSubscriptionEvent =
                    serde_json::from_slice(&payload).expect("a subscription event");
                assert!(
                    event.revision > last_seen,
                    "subscription events must stay monotonic"
                );
                last_seen = event.revision;
            }
            FrameKind::Resync => {
                let resync: WireResync =
                    serde_json::from_slice(&payload).expect("a resync barrier");
                break resync;
            }
            other => panic!("unexpected frame {other:?} before the resync barrier"),
        }
    };
    assert_eq!(resync.subscription, 9);
    assert_eq!(
        resync.revision, last_seen,
        "the barrier must name every event already delivered"
    );

    // Delivery loss now retires the old delta stream. It must not emit
    // updates against a baseline that the client never received.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !poller.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(2));
    }
    let retired = poller.is_finished();
    stop.store(true, Ordering::Release);
    poller.join().expect("the subscription poller");
    assert!(retired, "a resync barrier retires the old subscription");
    hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
        .expect("an event after old subscription retirement");
    assert!(
        receiver.try_recv().is_err(),
        "no stale-stream event after resync"
    );

    // A fresh atomic snapshot/subscription restores delivery on the same
    // healthy lane, with a new subscription id and baseline.
    let (notify, wake) = source_wake();
    let fresh = hub
        .snapshot_subscribe(NonZeroUsize::new(64).unwrap(), Some(wake))
        .expect("a replacement subscription");
    let fresh_revision = fresh.cursor.revision;
    let stop = Arc::new(AtomicBool::new(false));
    let poller = spawn_poller(fresh.subscription, 10, notify, stop.clone(), writer.clone());
    hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
        .expect("the replacement stream event");
    let bytes = receiver.recv_timeout(Duration::from_secs(1));
    stop.store(true, Ordering::Release);
    // Production latches the registry wake when a stream is dropped; a test
    // that flips the flag directly wakes the parked task through its source.
    hub.close().expect("closing the source");
    poller.join().expect("the replacement poller");
    let (kind, payload) = decoded(&bytes.expect("the replacement stream delivery"));
    assert_eq!(kind, FrameKind::Event);
    let event: WireSubscriptionEvent = serde_json::from_slice(&payload).unwrap();
    assert_eq!(event.subscription, 10);
    assert!(event.revision > fresh_revision && event.revision > resync.revision);
    assert!(
        !writer.is_closed(),
        "resnapshot does not close a healthy lane"
    );
    assert!(matches!(
        receiver.recv_timeout(Duration::from_millis(10)),
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn subscription_busy_is_retried_as_backpressure_not_terminal_loss() {
    let hub = EventHub::<(), BackendEvent>::new(
        ServiceId {
            backend: BackendId::parse("test").expect("a backend identity"),
            epoch: 1,
        },
        (),
    );
    let (notify, wake) = source_wake();
    let bootstrap = hub
        .snapshot_subscribe(NonZeroUsize::new(64).expect("a queue capacity"), Some(wake))
        .expect("a subscription");
    let (sender, receiver) = mpsc::sync_channel(16);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let poller = spawn_poller(
        bootstrap.subscription,
        9,
        notify,
        stop.clone(),
        writer.clone(),
    );

    let (entered, entered_reader) = mpsc::channel();
    let (release, release_reader) = mpsc::channel();
    let publisher = thread::spawn(move || {
        let published = hub.publish(|_| {
            entered.send(()).expect("the publisher entered");
            release_reader.recv().expect("the publisher release");
            BackendEvent::QueueRecoveriesChanged
        });
        (hub, published)
    });
    entered_reader
        .recv_timeout(Duration::from_secs(1))
        .expect("the publisher holds the hub lock");
    thread::sleep(Duration::from_millis(250));
    release.send(()).expect("release the publisher");
    let (hub, published) = publisher.join().expect("the publisher");
    published.expect("the published event");

    let decoded = loop {
        let bytes = receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("the event after observation contention");
        let frame = decoded(&bytes);
        if matches!(frame.0, FrameKind::Event) {
            break frame;
        }
    };
    let event: WireSubscriptionEvent =
        serde_json::from_slice(&decoded.1).expect("the delivered subscription event");
    assert_eq!(event.subscription, 9);
    assert_eq!(event.revision, 1);

    stop.store(true, Ordering::Release);
    hub.close().expect("closing the source");
    poller.join().expect("the subscription poller");
}

#[test]
fn an_idle_subscription_is_woken_by_its_source_instead_of_sampling_it() {
    let hub = EventHub::<(), BackendEvent>::new(
        ServiceId {
            backend: BackendId::parse("test").expect("a backend identity"),
            epoch: 1,
        },
        (),
    );
    let (notify, wake) = source_wake();
    let bootstrap = hub
        .snapshot_subscribe(NonZeroUsize::new(8).expect("a queue capacity"), Some(wake))
        .expect("a subscription");
    let (sender, receiver) = mpsc::sync_channel(8);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let poller = spawn_poller(
        bootstrap.subscription,
        9,
        notify,
        stop.clone(),
        writer.clone(),
    );

    // An empty observation parks on the source wake: nothing arrives while the
    // source stays quiet, and the next commit is delivered without a poll.
    assert!(matches!(
        receiver.recv_timeout(Duration::from_millis(50)),
        Err(RecvTimeoutError::Timeout)
    ));
    hub.publish(|_| BackendEvent::QueueRecoveriesChanged)
        .expect("a published event");

    let bytes = receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("the event published after the observation went idle");
    let (kind, payload) = decoded(&bytes);
    assert_eq!(kind, FrameKind::Event);
    let event: WireSubscriptionEvent =
        serde_json::from_slice(&payload).expect("a subscription event");
    assert_eq!(event.subscription, 9);
    assert_eq!(event.revision, 1);

    stop.store(true, Ordering::Release);
    hub.close().expect("closing the source");
    poller.join().expect("the subscription poller");
}

#[test]
fn a_diagnostic_reaches_only_subscriptions_whose_scope_contains_its_resource() {
    let workspace = WireWorkspaceKey {
        backend: "test".into(),
        workspace: "workspace".into(),
    };
    let other_workspace = WireWorkspaceKey {
        backend: "test".into(),
        workspace: "other".into(),
    };
    let session = WireSessionKey {
        workspace: workspace.clone(),
        session: "session".into(),
    };
    let other_session = WireSessionKey {
        workspace: other_workspace.clone(),
        session: "other".into(),
    };
    let file = WireFileKey {
        workspace: workspace.clone(),
        file: WireWorkspaceFileId::new("notes.txt").expect("a file id"),
    };
    let other_file = WireFileKey {
        workspace: other_workspace.clone(),
        file: WireWorkspaceFileId::new("notes.txt").expect("a file id"),
    };

    let workspace_sub = [WireSubscriptionResource::Workspace(workspace.clone())];
    let session_sub = [WireSubscriptionResource::Session(session.clone())];
    assert!(diagnostic_requested(
        &workspace_sub,
        &WireResourceKey::Workspace {
            workspace: workspace.clone(),
        }
    ));
    assert!(diagnostic_requested(
        &session_sub,
        &WireResourceKey::Workspace {
            workspace: workspace.clone(),
        }
    ));
    assert!(!diagnostic_requested(
        &session_sub,
        &WireResourceKey::Workspace {
            workspace: other_workspace.clone(),
        }
    ));
    assert!(diagnostic_requested(
        &session_sub,
        &WireResourceKey::Session {
            session: session.clone(),
        }
    ));
    assert!(!diagnostic_requested(
        &workspace_sub,
        &WireResourceKey::Session {
            session: other_session.clone(),
        }
    ));
    assert!(diagnostic_requested(
        &workspace_sub,
        &WireResourceKey::File { file: file.clone() }
    ));
    assert!(!diagnostic_requested(
        &workspace_sub,
        &WireResourceKey::File {
            file: other_file.clone(),
        }
    ));
    assert!(diagnostic_requested(
        &workspace_sub,
        &WireResourceKey::Backend {
            backend: WireBackendId {
                value: "test".into(),
            },
        }
    ));
}

#[test]
fn background_coalescing_collapses_delta_burst_and_bypasses_critical_and_active_wake() {
    use std::time::Instant;

    use morino_api::{
        SessionKey, WorkspaceKey,
        snapshots::{BackendSnapshot, SessionSnapshot},
    };
    use morino_domain::{
        ConversationState, RuntimeState, SessionId, SessionSummary,
        session::{
            conversation::ConversationPhase,
            message::{ContentBlock, MessageRole, NormalizedMessage},
            projection::StreamingMessage,
        },
        workspace::WorkspaceId,
    };
    use morino_wire::lifecycle::{WireClientPresence, WireSubscriptionEvent};
    use serde_json::json;

    let service = ServiceId {
        backend: BackendId::parse("coalesce-test").unwrap(),
        epoch: 1,
    };
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::new(),
    };
    let key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("s-bg"),
    };
    let make_snap = |rev: u64, text: &str, runtime: RuntimeState, phase: ConversationPhase| {
        let mut msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("assistant".into())],
            json!({}),
        );
        msg.observation_sequence = Some(1);
        let mut draft = StreamingMessage {
            message: Some(msg),
            ..Default::default()
        };
        draft.blocks.insert(0, ContentBlock::Text(text.into()));
        let mut conv: morino_domain::ConversationSnapshot = (&ConversationState::default()).into();
        conv.phase = phase;
        conv.streaming = Some(draft);
        SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            summary: SessionSummary {
                id: key.session.clone(),
                session_file: None,
                workspace_root: "/tmp/coalesce".into(),
                name: None,
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: runtime.clone(),
                unread_activity: false,
            },
            key: key.clone(),
            opening: None,
            generation: Some(1),
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: rev,
            transcript: morino_domain::session::provenance::TranscriptSnapshot {
                stream: rev,
                ..Default::default()
            },
            conversation: conv,
            settings: Default::default(),
            runtime,
            queue: vec![],
            queue_state: None,
        }
    };

    // Case 1: 10 pure streaming delta bursts under Background followed by 1 critical transition.
    let base = make_snap(1, "t0", RuntimeState::Running, ConversationPhase::Streaming);
    let hub = EventHub::<(), BackendEvent>::new(service.clone(), ());
    let (notify, wake) = source_wake();
    let subscribed = hub
        .snapshot_subscribe(NonZeroUsize::new(64).unwrap(), Some(wake))
        .unwrap();
    let patches = SubscriptionPatchState::new(&BackendSnapshot {
        cursor: morino_api::identity::EventCursor {
            service: service.clone(),
            revision: 1,
        },
        registry: Default::default(),
        sessions: vec![Arc::new(base)],
        terminal_agents: vec![],
        queue_recoveries: vec![],
    });
    let presence = crate::ipc::streams::presence::OriginPresenceHandle::new_active();
    presence.set(WireClientPresence::Background);
    let (sender, receiver) = mpsc::sync_channel(64);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let poller = {
        let notify = notify.clone();
        let stop = stop.clone();
        let writer = writer.clone();
        let presence = presence.clone();
        let workspace = workspace.clone();
        thread::spawn(move || {
            run_poller_for_test(
                subscribed.subscription,
                7,
                SubscriptionLog::disabled(),
                stop,
                notify,
                writer,
                vec![WireSubscriptionResource::Workspace(
                    WireWorkspaceKey::from(&workspace),
                )],
                patches,
                presence,
            );
        })
    };

    for i in 1..=10u64 {
        hub.publish(|_| {
            BackendEvent::SessionChanged(Arc::new(make_snap(
                1 + i,
                &format!("token-{i}"),
                RuntimeState::Running,
                ConversationPhase::Streaming,
            )))
        })
        .unwrap();
    }
    let started = Instant::now();
    hub.publish(|_| {
        BackendEvent::SessionChanged(Arc::new(make_snap(
            12,
            "token-final",
            RuntimeState::Idle,
            ConversationPhase::Settled,
        )))
    })
    .unwrap();

    let frame = receiver.recv_timeout(Duration::from_millis(200)).unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(200),
        "critical transition must bypass 350ms background window, took {elapsed:?}"
    );
    let (_, body) = morino_protocol::decode_payload(&frame, &Limits::default()).unwrap();
    let event: WireSubscriptionEvent = serde_json::from_slice(body).unwrap();
    assert_eq!(event.revision, 11);
    assert!(
        receiver.recv_timeout(Duration::from_millis(40)).is_err(),
        "superseded pure deltas for the same session must collapse instead of emitting separately"
    );
    stop.store(true, Ordering::Release);
    notify.notify_one();
    poller.join().unwrap();

    // Case 2: Background burst flushes immediately when switching back to Active.
    let base = make_snap(1, "t0", RuntimeState::Running, ConversationPhase::Streaming);
    let hub = EventHub::<(), BackendEvent>::new(service.clone(), ());
    let (notify, wake) = source_wake();
    let subscribed = hub
        .snapshot_subscribe(NonZeroUsize::new(64).unwrap(), Some(wake))
        .unwrap();
    let patches = SubscriptionPatchState::new(&BackendSnapshot {
        cursor: morino_api::identity::EventCursor {
            service,
            revision: 1,
        },
        registry: Default::default(),
        sessions: vec![Arc::new(base)],
        terminal_agents: vec![],
        queue_recoveries: vec![],
    });
    let presence = crate::ipc::streams::presence::OriginPresenceHandle::new_active();
    presence.set(WireClientPresence::Background);
    let (sender, receiver) = mpsc::sync_channel(64);
    let writer = Writer::for_test(sender, Limits::default());
    let stop = Arc::new(AtomicBool::new(false));
    let poller = {
        let notify = notify.clone();
        let stop = stop.clone();
        let writer = writer.clone();
        let presence = presence.clone();
        thread::spawn(move || {
            run_poller_for_test(
                subscribed.subscription,
                8,
                SubscriptionLog::disabled(),
                stop,
                notify,
                writer,
                vec![WireSubscriptionResource::Workspace(
                    WireWorkspaceKey::from(&workspace),
                )],
                patches,
                presence,
            );
        })
    };

    for i in 1..=5u64 {
        hub.publish(|_| {
            BackendEvent::SessionChanged(Arc::new(make_snap(
                1 + i,
                &format!("bg-{i}"),
                RuntimeState::Running,
                ConversationPhase::Streaming,
            )))
        })
        .unwrap();
    }
    assert!(receiver.recv_timeout(Duration::from_millis(60)).is_err());
    let t_resume = Instant::now();
    presence.set(WireClientPresence::Active);
    let frame = receiver.recv_timeout(Duration::from_millis(120)).unwrap();
    assert!(
        t_resume.elapsed() < Duration::from_millis(120),
        "switching Background -> Active must flush immediately"
    );
    let (_, body) = morino_protocol::decode_payload(&frame, &Limits::default()).unwrap();
    let event: WireSubscriptionEvent = serde_json::from_slice(body).unwrap();
    assert_eq!(event.revision, 5);
    assert!(receiver.recv_timeout(Duration::from_millis(40)).is_err());
    stop.store(true, Ordering::Release);
    notify.notify_one();
    poller.join().unwrap();
}

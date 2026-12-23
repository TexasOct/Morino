//! Event-ready wake coalescing and generation filtering.

use std::sync::{Mutex, mpsc::TrySendError};

use octarium_agent_protocol::AgentObservation;

use super::{super::CHANNEL_CAPACITY, *};

#[test]
fn a_late_event_wakes_after_a_confirmed_empty_poll_without_a_new_request() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 1);
    let wake_rx = coalescing_wake(&mut supervisor);
    assert!(supervisor.poll().is_empty());

    let producer = supervisor.event_tx.clone();
    let expected = stderr_event(&session, 1, "late");
    let producer_event = expected.clone();
    std::thread::spawn(move || producer.try_send(producer_event).unwrap())
        .join()
        .unwrap();
    wake_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(supervisor.poll(), vec![expected]);
}

#[test]
fn callback_runs_only_after_the_event_is_receivable() {
    let session = SessionId::new("a");
    let queue = Arc::new(EventQueue::new(1, usize::MAX));
    let expected = stderr_event(&session, 1, "queued");
    let observed = expected.clone();
    let probe = Arc::clone(&queue);
    let sender = EventSender {
        producer: Default::default(),
        logger: None,
        rebind: None,
        emission_receipts: None,
        producer_owner_alive: Arc::new(AtomicBool::new(true)),
        queue_response_pins: Default::default(),
        queue: Arc::clone(&queue),
        wake: Arc::new(Mutex::new(Some(Arc::new(move || {
            assert_eq!(probe.try_recv(), Ok(observed.clone()));
        })))),
    };
    sender.try_send(expected).unwrap();
}

#[test]
fn every_successful_send_invokes_the_wake_but_a_capacity_one_receiver_coalesces() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 1);
    let callback_count = Arc::new(AtomicUsize::new(0));
    let (wake_tx, wake_rx) = mpsc::sync_channel(1);
    let count = Arc::clone(&callback_count);
    supervisor.set_event_ready_wake(Some(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let _ = wake_tx.try_send(());
    })));
    supervisor
        .event_tx
        .send(stderr_event(&session, 1, "first"))
        .unwrap();
    supervisor
        .event_tx
        .try_send(stderr_event(&session, 1, "second"))
        .unwrap();
    assert_eq!(callback_count.load(Ordering::SeqCst), 2);
    assert_eq!(wake_rx.try_recv(), Ok(()));
    assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(supervisor.poll().len(), 2);
}

#[test]
fn failed_enqueue_does_not_wake_and_retry_wakes_only_after_delivery() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 1);
    let wake_rx = coalescing_wake(&mut supervisor);
    for index in 0..CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(stderr_event(&session, 1, &index.to_string()))
            .unwrap();
    }
    assert_eq!(wake_rx.try_recv(), Ok(()));
    assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty));
    let unsent = match supervisor
        .event_tx
        .try_send(stderr_event(&session, 1, "retry"))
    {
        Err(error) => match *error {
            TrySendError::Full(event) => event,
            error => panic!("expected full queue, got {error:?}"),
        },
        result => panic!("expected full queue, got {result:?}"),
    };
    assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty));
    let reaped = Arc::new(AtomicBool::new(false));
    let sender = supervisor.event_tx.clone();
    let reaped_for_reader = Arc::clone(&reaped);
    let reader = std::thread::spawn(move || send_until_reaped(&sender, &reaped_for_reader, unsent));
    assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty));
    // A single freed slot permits the reader's retry; no other poll request
    // or maintenance tick is needed to notify this delivery.
    supervisor.event_rx.try_recv().unwrap();
    assert!(reader.join().unwrap());
    assert_eq!(wake_rx.recv_timeout(Duration::from_secs(1)), Ok(()));
    assert_eq!(wake_rx.try_recv(), Err(TryRecvError::Empty));
    reaped.store(true, Ordering::Release);
}

#[test]
fn disconnected_sender_and_removed_or_replaced_wakes_are_safe() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("a");
    let first = coalescing_wake(&mut supervisor);
    let producer = supervisor.event_tx.clone();
    supervisor.set_event_ready_wake(None);
    producer
        .try_send(stderr_event(&session, 1, "no wake"))
        .unwrap();
    assert_eq!(first.try_recv(), Err(TryRecvError::Disconnected));
    let second = coalescing_wake(&mut supervisor);
    producer
        .try_send(stderr_event(&session, 1, "new wake"))
        .unwrap();
    assert_eq!(second.try_recv(), Ok(()));
    assert_eq!(supervisor.poll().len(), 0); // No live generation.

    let closed = Arc::new(EventQueue::new(1, usize::MAX));
    closed.close();
    let disconnected = EventSender {
        producer: Default::default(),
        logger: None,
        rebind: None,
        emission_receipts: None,
        producer_owner_alive: Arc::new(AtomicBool::new(true)),
        queue_response_pins: Default::default(),
        queue: closed,
        wake: Arc::clone(&supervisor.event_tx.wake),
    };
    assert!(
        disconnected
            .try_send(stderr_event(&session, 1, "dropped"))
            .is_err()
    );
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn stale_generation_events_are_dropped() {
    let (mut supervisor, session, _command_rx) = supervisor_with_runtime(2, 1);
    let wake_rx = coalescing_wake(&mut supervisor);
    supervisor
        .event_tx
        .send(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: session,
            generation: 1,
            kind: RuntimeEventKind::Exited { code: Some(1) },
        })
        .unwrap();
    assert_eq!(wake_rx.try_recv(), Ok(()));
    assert!(supervisor.poll().is_empty());
    assert_eq!(supervisor.runtimes.len(), 1);
}

#[cfg(unix)]
#[test]
fn a_pi_reader_wakes_after_empty_poll_when_its_record_arrives_later() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::delayed_record_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("late-reader");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &directory.path().join("ready"),
        Duration::from_secs(5)
    ));
    let wake_rx = coalescing_wake(&mut supervisor);
    assert!(supervisor.poll().is_empty());
    std::fs::write(directory.path().join("continue"), "go").unwrap();
    wake_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(supervisor.poll().iter().any(|event| {
        event.session_id == session
            && event.generation == generation
            && matches!(
                &event.kind,
                RuntimeEventKind::Record(DecodedRecord::Response(response))
                    if response.id.as_deref() == Some("late-record")
            )
    }));
    let _ = supervisor.stop(&session, Duration::from_secs(2));
}

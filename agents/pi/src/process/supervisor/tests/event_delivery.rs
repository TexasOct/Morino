//! Event delivery, response custody, full-queue backpressure and superseded exits.

use std::path::Path;

use octarium_agent_protocol::{self as agent_protocol, QueueCustody as _};

use super::*;

#[test]
fn retained_old_response_crosses_replacement_only_after_actual_reader_delivery_and_join() {
    // Channel-backed producer control, not an OS-process/reap claim. IDs
    // still come from the production supervisor's transport admission.
    let (mut supervisor, session, old_commands) = supervisor_with_runtime(1, 2);
    assert!(supervisor.reserve(&session, 1));
    let foreign = SessionId::new("foreign-custody");
    assert!(!supervisor.reserve(&foreign, 1));
    assert!(!supervisor.drained(&foreign, 1));
    agent_protocol::QueueCustody::release(&mut supervisor, &foreign, 1);
    let request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"old"}))
        .unwrap();
    old_commands.recv_timeout(Duration::from_secs(1)).unwrap();
    let old_event = RuntimeEvent {
        observation: agent_protocol::AgentObservation::synthetic(),
        session_id: session.clone(),
        generation: 1,
        kind: response_record(&request),
    };
    let expected = old_event.clone();
    let producer = supervisor.event_tx.clone();
    let (release_tx, release_rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        release_rx.recv().unwrap();
        producer.try_send(old_event).unwrap();
    });
    let mut old = supervisor.runtimes.remove(&session).unwrap();
    old.worker.reaped.store(true, Ordering::Release);
    old.worker.readers.push(WorkerHandle::Thread(reader));
    old.worker.report = Some(ExitReport::Exited { code: Some(0) });
    supervisor.stopping.insert(session.clone(), old.into());
    let (replacement, replacement_commands) = channel_runtime(2, 2);
    supervisor.runtimes.insert(session.clone(), replacement);
    let replacement_request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"new"}))
        .unwrap();
    replacement_commands
        .recv_timeout(Duration::from_secs(1))
        .unwrap();
    assert!(supervisor.poll().is_empty());
    assert!(!supervisor.drained(&session, 1));
    assert!(!supervisor.drained(&session, 2));
    release_tx.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(1);
    let mut observed = Vec::new();
    while !supervisor.drained(&session, 1) && Instant::now() < until {
        observed.extend(supervisor.poll());
        std::thread::yield_now();
    }
    assert_eq!(observed, vec![expected]);
    assert!(supervisor.drained(&session, 1));
    assert!(!supervisor.drained(&foreign, 1));
    agent_protocol::QueueCustody::release(&mut supervisor, &foreign, 1);
    assert!(supervisor.drained(&session, 1));
    assert_eq!(
        supervisor.pending_command(&session, &replacement_request),
        Some("prompt")
    );
    assert!(supervisor.poll().is_empty());
    agent_protocol::QueueCustody::release(&mut supervisor, &session, 1);
    assert!(!supervisor.drained(&session, 1));
}

#[test]
fn protected_response_backpressures_a_full_queue_after_reap_without_a_side_queue() {
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    assert!(supervisor.reserve(&session, 1));
    assert!(supervisor.reserve(&session, 1));
    let request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"owned"}))
        .unwrap();
    commands.recv_timeout(Duration::from_secs(1)).unwrap();
    while supervisor
        .event_tx
        .try_send(stderr_event(&session, 1, "full"))
        .is_ok()
    {}
    let sender = supervisor.event_tx.clone();
    let event = RuntimeEvent {
        observation: agent_protocol::AgentObservation::synthetic(),
        session_id: session.clone(),
        generation: 1,
        kind: response_record(&request),
    };
    let expected = event.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        done_tx
            .send(send_until_reaped(&sender, &AtomicBool::new(true), event))
            .unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(done_rx.try_recv(), Err(TryRecvError::Empty));
    agent_protocol::QueueCustody::release(&mut supervisor, &session, 1);
    assert!(
        supervisor.event_tx.protects_generation(&session, 1),
        "second owner must retain the reader pin"
    );
    let mut observed = supervisor.poll();
    assert!(done_rx.recv_timeout(Duration::from_secs(1)).unwrap());
    reader.join().unwrap();
    observed.extend(supervisor.poll());
    assert_eq!(
        observed.iter().filter(|event| **event == expected).count(),
        1
    );
    assert!(
        !supervisor.drained(&session, 1),
        "a live runtime is not a join/drain barrier"
    );
    agent_protocol::QueueCustody::release(&mut supervisor, &session, 1);
    assert!(!supervisor.event_tx.protects_generation(&session, 1));
}

#[test]
fn full_event_queue_counts_all_buffered_stderr_records_after_reap() {
    let supervisor = RuntimeSupervisor::new("pi");
    let sender = supervisor.event_tx.clone();
    let _receiver = &supervisor.event_rx;
    let session_id = SessionId::new("stderr-count");
    for index in 0..super::super::CHANNEL_CAPACITY {
        sender
            .try_send(stderr_event(&session_id, 1, &index.to_string()))
            .unwrap();
    }
    let reaped = std::sync::atomic::AtomicBool::new(true);
    let delivered = send_until_reaped(
        &sender,
        &reaped,
        RuntimeEvent {
            observation: agent_protocol::AgentObservation::synthetic(),
            session_id,
            generation: 1,
            kind: RuntimeEventKind::Stderr("first".into()),
        },
    );
    assert!(!delivered);
    assert_eq!(1 + count_stderr_records(b"second\nthird\ntrailing"), 4);
    assert_eq!(count_stderr_records(b"second\nthird\n"), 2);
}

#[cfg(unix)]
#[test]
fn full_queue_counts_buffered_stderr_records_and_orders_exit() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::queued_stderr_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("queued-stderr");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    assert!(fake_process::wait_for_marker_path(
        &fake_process::ready_path(directory.path()),
        Duration::from_secs(5)
    ));
    for index in 0..super::super::CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(RuntimeEvent {
                observation: agent_protocol::AgentObservation::synthetic(),
                session_id: SessionId::new(format!("filler-{index}")),
                generation: 1,
                kind: RuntimeEventKind::Stderr("occupied".into()),
            })
            .unwrap();
    }
    std::fs::write(directory.path().join("continue"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !supervisor.runtimes.get(&session).is_some_and(|runtime| {
        runtime.worker.finished_without_consuming() && runtime.worker.io_finished()
    }) {
        assert!(
            Instant::now() < deadline,
            "Pi and its readers were not reaped"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut session_events = Vec::new();
    while !session_events
        .iter()
        .any(|event: &RuntimeEvent| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        session_events.extend(
            supervisor
                .poll()
                .into_iter()
                .filter(|event| event.session_id == session && event.generation == generation),
        );
        assert!(Instant::now() < deadline, "exit was not delivered");
        if !session_events
            .iter()
            .any(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let exit_index = session_events
        .iter()
        .position(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
        .unwrap();
    let truncation_index = session_events.iter().position(|event| matches!(
        &event.kind,
        RuntimeEventKind::Stderr(message)
            if message.contains("at least ")
                && message.contains("already-read records or diagnostics could not be delivered")
    ));
    assert!(truncation_index.is_some_and(|index| index < exit_index));
    assert!(matches!(
        &session_events[truncation_index.unwrap()].kind,
        RuntimeEventKind::Stderr(message)
            if message
                .split("at least ")
                .nth(1)
                .and_then(|count| count.split_whitespace().next())
                .and_then(|count| count.parse::<usize>().ok())
                .is_some_and(|count| count > 0)
    ));
    assert!(matches!(
        session_events[exit_index].kind,
        RuntimeEventKind::Exited { code: Some(0) }
    ));
}

#[test]
fn capacity_rejects_new_sessions_without_losing_owed_exits() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    for index in 0..super::super::MAX_RUNTIME_SLOTS {
        let session = SessionId::new(format!("session-{index}"));
        supervisor.completions.insert(
            session.clone(),
            vec![RuntimeEvent {
                observation: agent_protocol::AgentObservation::synthetic(),
                session_id: session,
                generation: 1,
                kind: RuntimeEventKind::Exited { code: Some(0) },
            }],
        );
    }
    let new_session = SessionId::new("unrelated");
    let error = supervisor
        .start(new_session, Path::new("."), Path::new("."), None)
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<super::super::RuntimeStartError>(),
        Some(&super::super::RuntimeStartError::Capacity {
            capacity: super::super::MAX_RUNTIME_SLOTS
        })
    );
    assert_eq!(
        supervisor.completions.len(),
        super::super::MAX_RUNTIME_SLOTS
    );
    assert_eq!(supervisor.poll().len(), super::super::MAX_RUNTIME_SLOTS);
}

#[cfg(unix)]
#[test]
fn restart_without_poll_coalesces_only_superseded_exits() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::immediate_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("restarted");
    let other = SessionId::new("other");
    let other_gen = fake_process::start(&mut supervisor, directory.path(), &other);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        supervisor.retire_exited(&other);
        supervisor.reap_stopping();
        if supervisor.completions.contains_key(&other) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    for expected in 1..=300 {
        let generation = loop {
            match supervisor.start(session.clone(), directory.path(), directory.path(), None) {
                Ok(generation) => break generation,
                Err(error)
                    if error.downcast_ref::<super::super::RuntimeStartError>()
                        == Some(&super::super::RuntimeStartError::Stopping {
                            session_id: session.clone(),
                            generation: expected - 1,
                        }) =>
                {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(error) => panic!("unexpected start failure: {error}"),
            }
            assert!(Instant::now() < deadline, "cleanup did not finish");
        };
        assert_eq!(generation, expected);
        loop {
            supervisor.retire_exited(&session);
            supervisor.reap_stopping();
            if supervisor.completions.contains_key(&session) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(supervisor.completions.len(), 2);
        assert_eq!(
            supervisor.completions[&session].last().unwrap().generation,
            expected
        );
    }
    let events = supervisor.poll();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
            .count(),
        2
    );
    assert!(
        events
            .iter()
            .any(|event| event.session_id == session && event.generation == 300)
    );
    assert!(
        events
            .iter()
            .any(|event| event.session_id == other && event.generation == other_gen)
    );
}

#[cfg(unix)]
#[test]
fn reaped_reader_waiting_on_full_queue_preserves_record_and_exit() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::queued_record_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("blocked-reader");
    let generation = fake_process::start(&mut supervisor, directory.path(), &session);
    let (reader_release_tx, reader_release_rx) = std::sync::mpsc::channel::<()>();
    let readers = &mut supervisor
        .runtimes
        .get_mut(&session)
        .unwrap()
        .worker
        .readers;
    let reader = readers.remove(0);
    // Hold one completion slot through the restart assertions even if the
    // real reader finishes after reap by reporting a discarded tail.
    readers.insert(
        0,
        WorkerHandle::Thread(std::thread::spawn(move || {
            let outcome = reader.join();
            // Dropping the sender on test panic also releases this wait.
            let _ = reader_release_rx.recv();
            match outcome {
                Ok(outcome) => outcome,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })),
    );
    assert!(fake_process::wait_for_marker_path(
        &directory.path().join("ready"),
        Duration::from_secs(5)
    ));
    for index in 0..super::super::CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(RuntimeEvent {
                observation: agent_protocol::AgentObservation::synthetic(),
                session_id: session.clone(),
                generation,
                kind: RuntimeEventKind::Stderr(format!("queued-{index}")),
            })
            .unwrap();
    }
    std::fs::write(directory.path().join("continue"), "go").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !supervisor.runtimes[&session]
        .worker
        .finished_without_consuming()
    {
        assert!(Instant::now() < deadline, "child was not reaped");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(matches!(
        supervisor.status(&session),
        super::super::RuntimeStatus::Stopping { .. }
    ));
    assert!(
        supervisor
            .start(session.clone(), directory.path(), directory.path(), None)
            .is_err()
    );
    for _ in 0..300 {
        let error = supervisor
            .start(session.clone(), directory.path(), directory.path(), None)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<super::super::RuntimeStartError>(),
            Some(&super::super::RuntimeStartError::Stopping {
                session_id: session.clone(),
                generation,
            })
        );
    }
    assert_eq!(supervisor.runtimes.len(), 1);
    assert!(supervisor.stopping.is_empty());
    assert_eq!(supervisor.runtimes[&session].worker.readers.len(), 2);
    reader_release_tx.send(()).unwrap();
    let mut delivered = supervisor.poll();
    while !delivered
        .iter()
        .any(|event| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        delivered.extend(supervisor.poll());
        assert!(Instant::now() < deadline, "reader did not drain after poll");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(delivered.len() > super::super::CHANNEL_CAPACITY);
    let truncation = delivered.iter().find_map(|event| match &event.kind {
        RuntimeEventKind::Stderr(message) if message.contains("truncated after process exit") => {
            message
                .split_whitespace()
                .find_map(|word| word.parse::<usize>().ok())
        }
        _ => None,
    });
    // The producer may have completed delivery just before reap, or its
    // record may be in the explicitly reported discarded tail.
    assert!(
        truncation.is_none_or(|count| count > 0),
        "truncation diagnostics must report a positive record count"
    );
    assert!(
        delivered.iter().any(|event| matches!(
            &event.kind,
            RuntimeEventKind::Record(DecodedRecord::Response(response))
                if response.id.as_deref() == Some("queued-record")
        )) || truncation.is_some()
    );
    assert!(matches!(
        delivered.last().unwrap().kind,
        RuntimeEventKind::Exited { code: Some(0) }
    ));
    assert!(supervisor.stopping.is_empty());
    let replacement = fake_process::start(&mut supervisor, directory.path(), &session);
    assert_eq!(replacement, generation + 1);
    supervisor.release(&session);
}

#[cfg(unix)]
#[test]
fn full_queue_after_reap_reserves_reader_until_records_are_delivered() {
    let directory = tempfile::tempdir().unwrap();
    let script = fake_process::immediate_script(directory.path());
    let mut supervisor = RuntimeSupervisor::new(script);
    let session = SessionId::new("full-exit");
    let first = fake_process::start(&mut supervisor, directory.path(), &session);
    for index in 0..super::super::CHANNEL_CAPACITY {
        supervisor
            .event_tx
            .try_send(RuntimeEvent {
                observation: agent_protocol::AgentObservation::synthetic(),
                session_id: session.clone(),
                generation: first,
                kind: RuntimeEventKind::Stderr(format!("queued-{index}")),
            })
            .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !supervisor.runtimes[&session]
        .worker
        .finished_without_consuming()
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    // The reader may finish between two try_recv calls in the first poll.
    // Wait for the exit, then verify the entire ordered sequence; neither
    // an early 257th item nor a delayed one may be lost.
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|event: &RuntimeEvent| matches!(event.kind, RuntimeEventKind::Exited { .. }))
    {
        events.extend(supervisor.poll());
        assert!(Instant::now() < deadline, "exit not delivered");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(events.len(), super::super::CHANNEL_CAPACITY + 1);
    for (index, event) in events
        .iter()
        .take(super::super::CHANNEL_CAPACITY)
        .enumerate()
    {
        assert_eq!(
            event.kind,
            RuntimeEventKind::Stderr(format!("queued-{index}"))
        );
    }
    assert_eq!(
        events.last().unwrap().kind,
        RuntimeEventKind::Exited { code: Some(0) }
    );
}

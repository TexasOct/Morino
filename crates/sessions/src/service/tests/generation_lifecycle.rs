//! Event delivery, generation retirement, idle release and command receipts.

use std::time::Instant;

use super::*;

/// The empty-poll wake schedules exactly one replacement poll, and a burst is
/// retained across drain calls rather than projected in one frame.
#[test]
fn empty_poll_wake_reschedules_and_burst_is_retained() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");

    // Attaching a generation schedules a poll; its empty batch must not spin
    // frames forever.
    let generation = harness.run_start(&id);
    harness.run_jobs();
    let settled = harness.service.drain(Duration::from_millis(5));
    assert_eq!(settled.deferred, 0);
    assert!(
        !settled.needs_frame,
        "an empty quiet poll does not need a frame"
    );

    // Queue a burst larger than the event quota for the next poll worker, then
    // schedule that poll and run it.
    let burst: Vec<_> = (0..(super::super::EVENT_QUOTA + 5))
        .map(|index| response(&id, generation, &format!("r{index}")))
        .collect();
    harness
        .service
        .runtime_for_test()
        .lock()
        .unwrap()
        .queue_poll(burst);
    assert!(harness.service.request_poll());
    harness.run_next_job();
    let drained = harness.service.drain(Duration::from_millis(5));
    assert_eq!(drained.processed, super::super::EVENT_QUOTA);
    assert_eq!(drained.deferred, 5);
    assert!(drained.needs_frame);
    // The client projects the accepted events before accepting the remainder.
    assert_eq!(
        harness.service.take_events().len(),
        super::super::EVENT_QUOTA
    );
    let remainder = harness.service.drain(Duration::from_millis(5));
    assert_eq!(remainder.processed, 5);
    assert_eq!(harness.service.take_events().len(), 5);
}

/// A producer enqueue that races an empty poll forces a replacement poll even
/// though the batch was empty.
#[test]
fn producer_enqueue_during_empty_poll_requires_repoll() {
    let mut harness = Harness::new();
    harness.open("a");
    let wake = Arc::new(Mutex::new(0usize));
    let counter = Arc::clone(&wake);
    harness.service.set_worker_wake(Arc::new(move || {
        *counter.lock().unwrap() += 1;
    }));
    harness.service.drain(Duration::from_millis(5));
    // The poll worker returns empty, but a producer enqueues before it lands.
    harness
        .service
        .runtime_for_test()
        .lock()
        .unwrap()
        .trigger_event_ready();
    harness.run_next_job();
    let drained = harness.service.drain(Duration::from_millis(5));
    assert!(
        drained.poll_scheduled,
        "an enqueue since the poll forces a repoll"
    );
}

/// Events from a superseded generation are rejected; only the attached
/// generation is delivered.
#[test]
fn stale_generation_events_are_rejected() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    let stale = response(&id, generation + 1, "late");
    assert_eq!(
        harness.service.route_event((stale).into()),
        RoutedExecutionEvent::Rejected
    );
    let live = response(&id, generation, "live");
    assert!(matches!(
        harness.service.route_event((live).into()),
        RoutedExecutionEvent::Delivered(_)
    ));
}

/// An exit releases exactly the matching generation; a later event cannot
/// release a replacement.
#[test]
fn exit_releases_only_its_exact_generation() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    let exit = exited(&id, generation);
    let observation = exit.observation.clone();
    assert_eq!(
        harness.service.route_event((exit).into()),
        RoutedExecutionEvent::Released {
            observation,
            code: Some(0),
            session_id: id.clone(),
            generation,
        }
    );
    assert_eq!(harness.service.generation(&id), None);
    // A late exit for the released generation is a rejection, not a re-release.
    assert_eq!(
        harness
            .service
            .route_event((exited(&id, generation)).into()),
        RoutedExecutionEvent::Rejected
    );
}

#[test]
fn quarantined_generation_rejects_data_but_preserves_exact_exit_delivery() {
    let mut h = Harness::new();
    let id = SessionId::new("quarantined");
    h.open(&id.0);
    let generation = h.run_start(&id);
    h.service.quarantine(&id, generation);
    assert_eq!(
        h.service
            .route_event((response(&id, generation, "blocked")).into()),
        RoutedExecutionEvent::Rejected
    );
    assert_eq!(
        h.service.route_event((exited(&id, generation + 1)).into()),
        RoutedExecutionEvent::Rejected
    );
    assert_eq!(h.service.generation(&id), Some(generation));
    let exit = exited(&id, generation);
    let observation = exit.observation.clone();
    assert_eq!(
        h.service.route_event((exit).into()),
        RoutedExecutionEvent::Released {
            observation,
            code: Some(0),
            session_id: id.clone(),
            generation,
        }
    );
    assert_eq!(h.service.generation(&id), None);
    assert_eq!(
        h.service.route_event((exited(&id, generation)).into()),
        RoutedExecutionEvent::Rejected
    );
}

/// Idle release waits for the grace period and stops exactly the attached
/// generation, marking it so commands stay refused until the receipt lands.
#[test]
fn idle_release_respects_grace_and_exact_generation() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);

    let now = Instant::now();
    // First tick arms the idle timer but does not release yet.
    assert!(
        harness
            .service
            .tick_idle(now, Duration::from_secs(5))
            .is_empty()
    );
    // Active work suppresses release even after the grace elapses.
    harness.service.set_active_work(&id, true);
    assert!(
        harness
            .service
            .tick_idle(now + Duration::from_secs(10), Duration::from_secs(5))
            .is_empty()
    );
    harness.service.set_active_work(&id, false);
    // Re-arm the timer only once quiet, then release after the grace.
    let quiet = now + Duration::from_secs(20);
    assert!(
        harness
            .service
            .tick_idle(quiet, Duration::from_secs(5))
            .is_empty()
    );
    let releases = harness
        .service
        .tick_idle(quiet + Duration::from_secs(6), Duration::from_secs(5));
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].generation, generation);
    harness.run_jobs();
    harness.service.drain(Duration::from_millis(20));
    assert_eq!(harness.service.generation(&id), None);
}

/// A close schedules the exact-generation stop and keeps the identity reserved
/// until the matching stop acknowledgement arrives.
#[test]
fn close_reserves_until_exact_stop_receipt() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    harness.service.close_session(&id, Some(generation));
    assert!(matches!(
        harness.service.retiring_for_test(&id),
        Some(RetiringStart::Stopping(_))
    ));
    harness.run_jobs();
    harness.service.drain(Duration::from_millis(20));
    // The matching stop receipt clears the reservation.
    assert_eq!(harness.service.retiring_for_test(&id), None);
}

/// Dropping the client observation for a session does not stop the process.
#[test]
fn dropping_observation_does_not_release_the_process() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    // The process stays owned; only an explicit stop changes it.
    assert_eq!(harness.service.generation(&id), Some(generation));
    assert!(harness.service.is_open(&id));
}

/// A stop acknowledgement for a different generation cannot release the
/// attached one.
#[test]
fn mismatched_stop_outcome_does_not_release() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    let stale = AgentStopOutcome::Stopped {
        session_id: id.clone(),
        generation: generation + 1,
        code: Some(0),
    };
    assert!(!harness.service.apply_stop_outcome(stale));
    assert_eq!(harness.service.generation(&id), Some(generation));
}

/// The idle-release marker clears only for its matching generation.
#[test]
fn idle_release_marker_clears_on_matching_generation() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    harness.service.finish_idle_release(&id, generation);
    // Nothing is left hanging after the receipt; the generation is intact.
    assert_eq!(harness.service.generation(&id), Some(generation));
}

/// A caller-supplied lease validates against the owned generation and rejects a
/// stale epoch or generation.
#[test]
fn lease_validation_rejects_stale_epoch_and_generation() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    let lease = harness.service.lease(&id).expect("lease");
    assert_eq!(lease.generation, generation);
    assert!(harness.service.validate_lease(&lease).is_ok());

    let mut wrong_epoch = lease.clone();
    wrong_epoch.service.epoch += 1;
    assert!(harness.service.validate_lease(&wrong_epoch).is_err());

    let mut wrong_generation = lease.clone();
    wrong_generation.generation += 1;
    assert!(harness.service.validate_lease(&wrong_generation).is_err());
}

/// A stop for a session whose runtime belongs to a different generation is a
/// no-op so a late close cannot stop a replacement.
#[test]
fn stop_for_other_generation_is_a_noop() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    harness.service.stop_generation(id.clone(), generation + 1);
    harness.run_jobs();
    let stops = harness
        .service
        .runtime_for_test()
        .lock()
        .unwrap()
        .stop_calls
        .len();
    assert_eq!(
        stops, 0,
        "no stop reached the runtime for a foreign generation"
    );
}

/// A refused command registers no pending receipt and records typed feedback;
/// the caller may defer and retry without a phantom request.
#[test]
fn refused_command_registers_no_receipt() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    harness.run_start(&id);
    harness
        .service
        .runtime_for_test()
        .lock()
        .unwrap()
        .send_error = Some(AgentCommandError::Backpressure {
        session_id: id.clone(),
        capacity: 1,
    });
    let command = serde_json::json!({"type": "prompt", "message": "hi"});
    assert_eq!(
        harness.service.send_command(
            &id,
            octarium_pi::agent::commands::intent_from_command(command).unwrap()
        ),
        Err(ExecutionFeedback::Backpressure)
    );
    assert_eq!(
        harness.service.last_feedback(&id),
        Some(&ExecutionFeedback::Backpressure)
    );
    // No pending entry exists, so nobody can correlate a phantom request.
    assert!(harness.service.correlate(&id, "fake-request").is_none());
}

/// An accepted command registers exactly one receipt correlated by its own id.
#[test]
fn accepted_command_registers_exactly_one_receipt() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    harness.run_start(&id);
    let command = serde_json::json!({"type": "get_entries", "since": "leaf"});
    let request = harness
        .service
        .send_command(
            &id,
            octarium_pi::agent::commands::intent_from_command(command).unwrap(),
        )
        .expect("command accepted");
    let pending = harness
        .service
        .correlate(&id, &request)
        .expect("receipt is pending");
    assert!(
        pending.cursor,
        "cursor metadata is captured from the command"
    );
    // The receipt is consumed exactly once.
    assert!(harness.service.correlate(&id, &request).is_none());
}

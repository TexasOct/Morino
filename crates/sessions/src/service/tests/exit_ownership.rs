//! Deterministic ownership & exit-window race regression tests.

use std::time::{Duration, Instant};

use octarium_api::{
    ErrorCode,
    identity::{RuntimeLease, SessionKey},
};

use super::*;

#[test]
fn exit_window_with_pending_exited_reconciles_instead_of_stale_generation() {
    for already_polled in [false, true] {
        let mut h = Harness::new();
        let id = SessionId::new(format!("exit-window-{already_polled}"));
        h.open(&id.0);
        let g1 = h.run_start(&id);
        h.run_jobs();
        h.service.drain(Duration::from_millis(20));
        let _ = h.service.take_events();
        let lease = h.service.lease(&id).expect("attached lease");

        {
            let mut runtime = h.service.runtime_for_test().lock().unwrap();
            runtime.running.remove(&id);
            runtime.queue_poll(vec![exited(&id, g1)]);
        }

        if already_polled {
            assert!(h.service.request_poll());
            assert_eq!(h.run_jobs(), 1);
            let _ = h.service.receive_poll_batch();
            assert_eq!(h.service.queued_events(), 1);
        }

        let release_capture = h.service.try_release_capture(&id);
        assert!(
            matches!(
                &release_capture,
                Err(super::super::CaptureAttemptError::Draining { generation, .. })
                    if *generation == g1
            ),
            "already_polled={already_polled}: unrouted exit of retained G1 must report Draining({g1}), got {release_capture:?}"
        );

        let queue_validation = h.service.try_validate_queue_lifecycle(&lease);
        assert!(
            matches!(
                &queue_validation,
                Err(super::super::CaptureAttemptError::Draining { generation, .. })
                    if *generation == g1
            ),
            "already_polled={already_polled}: unrouted exit of retained G1 must report Draining({g1}), got {queue_validation:?}"
        );

        // Drain the FIFO exit and verify G1 cleanly detaches.
        if !already_polled {
            let _ = h.service.request_poll();
            h.run_jobs();
        }
        h.service.drain(Duration::from_millis(20));
        if !already_polled && h.service.queued_events() == 0 {
            let _ = h.service.request_poll();
            h.run_jobs();
            h.service.drain(Duration::from_millis(20));
        }
        let events = h.service.take_events();
        assert!(
            events.into_iter().any(|ev| {
                matches!(
                    h.service.route_event(ev),
                    RoutedExecutionEvent::Released { generation, .. } if generation == g1
                )
            }),
            "already_polled={already_polled}: Exited(G1) must route cleanly"
        );
        assert_eq!(h.service.generation(&id), None);
    }
}

#[test]
fn real_replacement_generation_strictly_returns_stale_generation_and_preserves_new_runtime() {
    let mut h = Harness::new();
    let id = SessionId::new("real-replacement");
    h.open(&id.0);
    let g1 = h.run_start(&id);
    let g2 = g1 + 100;
    let lease_g1 = RuntimeLease {
        service: service_id(),
        session: SessionKey {
            workspace: workspace_key(),
            session: id.clone(),
        },
        generation: g1,
    };

    {
        let mut runtime = h.service.runtime_for_test().lock().unwrap();
        runtime.running.insert(id.clone(), g2);
    }

    assert!(matches!(
        h.service.try_release_capture(&id),
        Err(super::super::CaptureAttemptError::Refused(err)) if err.code == ErrorCode::StaleGeneration
    ));
    assert!(matches!(
        h.service.try_validate_queue_lifecycle(&lease_g1),
        Err(super::super::CaptureAttemptError::Refused(err)) if err.code == ErrorCode::StaleGeneration
    ));
    assert_eq!(
        h.service
            .runtime_for_test()
            .lock()
            .unwrap()
            .running
            .get(&id),
        Some(&g2),
        "replacement runtime G2 must remain untouched"
    );
    assert!(
        h.service
            .runtime_for_test()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
}

#[test]
fn late_exited_after_replacement_is_rejected_and_preserves_new_generation() {
    let mut h = Harness::new();
    let id = SessionId::new("late-exit-after-replacement");
    h.open(&id.0);
    let g1 = h.run_start(&id);
    {
        let mut runtime = h.service.runtime_for_test().lock().unwrap();
        runtime.running.remove(&id);
    }
    assert!(h.service.note_exited(&id, g1));
    assert_eq!(h.service.generation(&id), None);

    let g2 = h.run_start(&id);
    assert_ne!(g2, g1);

    let outcome = h.service.route_event(exited(&id, g1).into());
    assert!(matches!(outcome, RoutedExecutionEvent::Rejected));
    assert_eq!(h.service.generation(&id), Some(g2));
}

#[test]
fn missing_exit_evidence_is_uncertain_and_bounded() {
    let mut h = Harness::new();
    let id = SessionId::new("missing-exit-evidence");
    h.open(&id.0);
    let g1 = h.run_start(&id);
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));

    // Physical runtime vanishes with zero Exited event anywhere.
    {
        let mut runtime = h.service.runtime_for_test().lock().unwrap();
        runtime.running.remove(&id);
    }

    h.service.stop_generation(id.clone(), g1);
    assert!(h.run_jobs() >= 1);
    h.service.drain(Duration::from_millis(20));
    h.service.tick_releases(Instant::now());

    assert!(
        matches!(
            h.service.release_result(&id, g1),
            Some(Err(err)) if err.code == ErrorCode::NotRunning
        ),
        "vanished runtime with zero exit evidence must fail boundedly as NotRunning, never false Ok(())"
    );
    assert_eq!(
        h.service.generation(&id),
        Some(g1),
        "must not silently detach without terminal evidence"
    );
}

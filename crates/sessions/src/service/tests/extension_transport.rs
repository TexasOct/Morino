//! Extension-response transport admission and its exact reservations.

use std::time::Instant;

use octarium_api::ErrorCode;

use super::*;

#[test]
fn exhausted_start_identity_refuses_new_work_without_reusing_an_old_token() {
    let mut h = Harness::new();
    let first = SessionId::new("last-start-token");
    let second = SessionId::new("exhausted-start-token");
    h.open(&first.0);
    h.open(&second.0);
    h.service.next_start_token = u64::MAX - 1;
    assert_eq!(
        h.service
            .ensure_runtime(&first, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    assert_eq!(h.service.sessions[&first].host.start_token, Some(u64::MAX));
    for _ in 0..2 {
        assert_eq!(
            h.service
                .ensure_runtime(&second, RecordedSelection::default()),
            Err(ExecutionFeedback::StartFailed(
                "runtime startup identity exhausted".into()
            ))
        );
        assert!(!h.service.is_starting(&second));
        assert_eq!(h.service.generation(&second), None);
        assert_eq!(h.service.next_start_token, u64::MAX);
        assert_eq!(h.jobs.lock().unwrap().len(), 1);
    }
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    assert_eq!(h.service.generation(&first), Some(1));
    assert_eq!(h.service.generation(&second), None);
    assert_eq!(h.service.test_runtime().lock().unwrap().start_calls, 1);
    assert_eq!(
        h.service
            .ensure_runtime(&first, RecordedSelection::default()),
        Ok(ExecutionReady::Attached)
    );
}

#[test]
fn extension_expired_deadline_cannot_override_retained_start_reservation() {
    let mut h = Harness::new();
    let id = SessionId::new("expired-start-reservation");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    h.service
        .send_command(
            &id,
            octarium_pi::agent::commands::intent_from_command(
                serde_json::json!({"type":"get_state"}),
            )
            .unwrap(),
        )
        .unwrap();
    let before = h.service.sessions[&id].host.pending.len();
    // Controlled attached-start reservation, as in the existing lifecycle control.
    h.service.sessions.get_mut(&id).unwrap().host.start_token = Some(55);
    let deadline = Instant::now() - Duration::from_secs(1);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), Some(deadline))
            .unwrap_err()
            .code,
        ErrorCode::Starting
    );
    assert_eq!(h.service.generation(&id), Some(generation));
    assert_eq!(h.service.sessions[&id].host.start_token, Some(55));
    assert_eq!(h.service.sessions[&id].host.pending.len(), before);
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .extension_responses
            .is_empty()
    );
}

#[test]
fn extension_transport_is_dedicated_and_retains_all_unrelated_issued_receipts() {
    let mut h = Harness::new();
    let id = SessionId::new("extension-transport");
    h.open(&id.0);
    h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    h.service
        .test_runtime()
        .lock()
        .unwrap()
        .distinct_command_ids = true;
    for kind in ["get_state", "get_entries", "set_model"] {
        h.service
            .send_command(
                &id,
                octarium_pi::agent::commands::intent_from_command(serde_json::json!({"type":kind}))
                    .unwrap(),
            )
            .unwrap();
    }
    let before: Vec<_> = h.service.sessions[&id]
        .host
        .pending
        .iter()
        .map(|(id, p)| (id.clone(), p.kind.clone(), p.context, p.cursor, p.deadline))
        .collect();
    let deadline = Instant::now() + Duration::from_secs(30);
    h.service
        .deliver_extension_response(&lease, typed_extension_reply().into(), Some(deadline))
        .unwrap();
    let host = &h.service.sessions[&id].host;
    assert_eq!(host.pending.len(), before.len());
    for (request, kind, context, cursor, deadline) in before {
        let receipt = &host.pending[&request];
        assert_eq!(
            (
                &receipt.kind,
                receipt.context,
                receipt.cursor,
                receipt.deadline
            ),
            (&kind, context, cursor, deadline)
        );
    }
    assert_eq!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .extension_responses
            .len(),
        1
    );
    assert!(
        host.pending
            .values()
            .all(|p| p.kind != "extension_ui_response")
    );
}

#[test]
fn extension_transport_checks_status_and_deadline_inside_actual_admission_lock() {
    let mut h = Harness::new();
    let id = SessionId::new("extension-admission");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    let runtime = h.service.test_runtime();
    let guard = runtime.lock().unwrap();
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    drop(guard);
    runtime
        .lock()
        .unwrap()
        .running
        .insert(id.clone(), generation + 1);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::StaleGeneration
    );
    runtime.lock().unwrap().running.remove(&id);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::NotRunning
    );
    runtime
        .lock()
        .unwrap()
        .running
        .insert(id.clone(), generation);
    runtime
        .lock()
        .unwrap()
        .reserved
        .insert(id.clone(), generation);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Stopping
    );
    runtime.lock().unwrap().reserved.clear();
    // Retained generation is valid, but status work crosses the absolute deadline.
    runtime.lock().unwrap().extension_status_delay = Duration::from_millis(10);
    let deadline = Instant::now() + Duration::from_millis(2);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), Some(deadline))
            .unwrap_err()
            .code,
        ErrorCode::DeadlineExceeded
    );
    runtime.lock().unwrap().extension_status_delay = Duration::ZERO;
    for (error, expected) in [
        (
            AgentCommandError::Backpressure {
                session_id: id.clone(),
                capacity: 1,
            },
            ErrorCode::Backpressure,
        ),
        (
            AgentCommandError::Disconnected {
                session_id: id.clone(),
            },
            ErrorCode::NotRunning,
        ),
        (
            AgentCommandError::Stopping {
                session_id: id.clone(),
            },
            ErrorCode::Stopping,
        ),
        (
            AgentCommandError::NotRunning {
                session_id: id.clone(),
            },
            ErrorCode::NotRunning,
        ),
        (AgentCommandError::InvalidCommand, ErrorCode::InvalidInput),
    ] {
        runtime.lock().unwrap().send_error = Some(error);
        assert_eq!(
            h.service
                .deliver_extension_response(&lease, typed_extension_reply().into(), None)
                .unwrap_err()
                .code,
            expected
        );
    }
    assert!(runtime.lock().unwrap().extension_responses.is_empty());
    assert!(h.service.sessions[&id].host.pending.is_empty());
    let poisoned = runtime.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoned.lock().unwrap();
        panic!("extension poison fixture");
    })
    .join();
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert!(h.service.sessions[&id].host.pending.is_empty());
}

#[test]
fn extension_transport_refuses_authoritative_idle_release_start_queue_and_close_intent() {
    let mut h = Harness::new();
    let id = SessionId::new("extension-lifecycle");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    let idle = h.service.tick_idle(Instant::now(), Duration::ZERO);
    assert_eq!(idle.len(), 1);
    assert_eq!(idle[0].generation, generation);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Stopping
    );
    let mut h = Harness::new();
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    h.service.sessions.get_mut(&id).unwrap().host.start_token = Some(55);
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Starting
    );
    h.service.sessions.get_mut(&id).unwrap().host.start_token = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    let _owner = admitted_queue_owner(&mut h, &lease, deadline);
    h.service.send_queue_phase(&lease, false, deadline).unwrap();
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    h.service.close_session(&id, Some(generation));
    assert_eq!(
        h.service
            .deliver_extension_response(&lease, typed_extension_reply().into(), None)
            .unwrap_err()
            .code,
        ErrorCode::Stopping
    );
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .extension_responses
            .is_empty()
    );
}

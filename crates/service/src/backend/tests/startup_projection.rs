//! Actual public resource projection, distinct from runtime scheduling facts.
use std::time::Instant;

use octarium_domain::RuntimeState;
use octarium_sessions::service::START_TIMEOUT;

use super::*;

#[test]
fn no_prompt_start_feedback_does_not_fabricate_a_resource_state_transition() {
    let mut h = harness();
    let key = h.session_key("session-1");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, RecordedSelection::default())
        .unwrap();
    let pending = public_snapshot(&mut h, &key);
    assert!(h.worker.state.services.runtime.is_starting(&key.session));
    assert_eq!(pending.runtime, RuntimeState::Dormant);
    assert_eq!(pending.generation, None);
    h.worker
        .state
        .services
        .runtime
        .tick_startups(Instant::now() + START_TIMEOUT + Duration::from_secs(1));
    let failed = public_snapshot(&mut h, &key);
    assert!(matches!(
        h.worker.state.services.runtime.last_feedback(&key.session),
        Some(octarium_sessions::service::ExecutionFeedback::StartFailed(
            _
        ))
    ));
    assert_eq!(failed.runtime, RuntimeState::Dormant);
    assert_eq!(failed.generation, None);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

/// Distinct canonical behavior; this does not satisfy the old Running contract.
#[test]
fn canonical_attachment_snapshot_stays_starting_before_readiness() {
    let mut h = harness();
    let key = h.session_key("session-1");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .running
        .insert(key.session.clone(), 1);
    h.worker
        .state
        .services
        .runtime
        .attach_started_runtime(&key.session, 1)
        .unwrap();
    h.worker.inner.pump();
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(snapshot.runtime, RuntimeState::Starting);
    assert_eq!(snapshot.generation, Some(1));
}

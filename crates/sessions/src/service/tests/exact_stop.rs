//! Exact-generation stop ownership, deadline and terminal outcomes.

use octarium_api::ErrorCode;

use super::*;

#[test]
fn exact_stop_owns_one_operation_and_deadline_across_duplicate_scheduling() {
    let mut h = Harness::new();
    let id = SessionId::new("single-stop");
    h.open(&id.0);
    let generation = h.run_start(&id);
    h.service.stop_generation(id.clone(), generation);
    let original_deadline = h.service.stops[&(id.clone(), generation)].deadline;
    h.service.stop_generation(id.clone(), generation);
    assert_eq!(
        h.service.stops[&(id.clone(), generation)].deadline,
        original_deadline
    );
    assert!(h.service.release_result(&id, generation).is_none());
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    assert_eq!(h.service.release_result(&id, generation), Some(Ok(())));
    assert_eq!(h.service.generation(&id), None);
    h.service.stop_generation(id.clone(), generation);
    h.run_jobs();
    assert_eq!(h.service.test_runtime().lock().unwrap().stop_calls.len(), 1);
    assert_eq!(h.service.release_result(&id, generation), Some(Ok(())));
}

#[test]
fn exact_stop_waits_up_to_ten_seconds_without_renewing_the_deadline() {
    let mut h = Harness::new();
    let id = SessionId::new("slow-stop");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let before = Instant::now();
    h.service.stop_generation(id.clone(), generation);
    let after = Instant::now();
    let deadline = h.service.stops[&(id.clone(), generation)].deadline;
    assert!(deadline >= before + Duration::from_secs(10));
    assert!(deadline <= after + Duration::from_secs(10));

    // Hold the worker: neither the old timeout nor a nearly exhausted budget
    // may turn an outstanding stop into a terminal failure.
    for remaining in [Duration::from_millis(9250), Duration::from_millis(1)] {
        h.service.tick_releases(deadline - remaining);
        assert!(h.service.release_result(&id, generation).is_none());
    }
    h.service.stop_generation(id.clone(), generation);
    assert_eq!(
        h.service.stops[&(id.clone(), generation)].deadline,
        deadline
    );
    h.service.tick_releases(deadline);
    assert!(
        matches!(h.service.release_result(&id, generation), Some(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert_eq!(h.service.generation(&id), Some(generation));
}

#[test]
fn exact_stop_timeout_is_terminal_without_retry_or_late_success() {
    let mut h = Harness::new();
    let id = SessionId::new("timeout-stop");
    h.open(&id.0);
    let generation = h.run_start(&id);
    h.service.test_runtime().lock().unwrap().stop_outcome = Some(AgentStopOutcome::TimedOut {
        session_id: id.clone(),
        generation,
    });
    h.service.stop_generation(id.clone(), generation);
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    assert!(
        matches!(h.service.release_result(&id, generation), Some(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    let count = h.service.test_runtime().lock().unwrap().stop_calls.len();
    h.service.stop_generation(id.clone(), generation);
    h.run_jobs();
    assert_eq!(
        h.service.test_runtime().lock().unwrap().stop_calls.len(),
        count
    );
    assert!(!h.service.apply_stop_outcome(AgentStopOutcome::Stopped {
        session_id: id.clone(),
        generation,
        code: None
    }));
    assert!(
        matches!(h.service.release_result(&id, generation), Some(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert_eq!(h.service.generation(&id), Some(generation));
}

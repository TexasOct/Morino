//! Original UI-controller worker cases at the actual headless scheduling owner.
use std::{sync::atomic::AtomicUsize, time::Instant};

use octarium_agent_protocol::{RecordedSelection, SessionIntent};
use octarium_domain::SessionId;

use super::{
    super::{LIFECYCLE_QUOTA, START_TIMEOUT},
    Arc, Duration, Harness,
};
use crate::{
    runtime::AgentStopOutcome,
    service::{ExecutionFeedback, ExecutionReady, RetiringStart},
};

#[test]
fn lifecycle_completion_quota_defers_excess_and_requests_a_frame() {
    let mut probe = Harness::new();
    let runtime = probe.service.test_runtime();
    for index in 0..LIFECYCLE_QUOTA + 2 {
        let id = SessionId::new(format!("unopened-{index}"));
        {
            let mut runtime = runtime.lock().unwrap();
            runtime.running.insert(id.clone(), 1);
            runtime.stop_outcome = Some(AgentStopOutcome::Stopped {
                session_id: id.clone(),
                generation: 1,
                code: None,
            });
        }
        probe.service.stop_generation(id, 1);
        probe
            .run_next_job()
            .then_some(())
            .expect("actual registered stop worker");
    }
    let result = probe.service.drain(Duration::from_secs(1));
    assert_eq!(result.processed, 0);
    assert!(result.needs_frame);
    assert_eq!(probe.service.deferred_stops.len(), 1);
    let result = probe.service.drain(Duration::from_secs(10));
    assert!(result.needs_frame);
    let result = probe.service.drain(Duration::from_secs(10));
    assert!(!result.needs_frame);
}

/// Execution half only; the historical Running resource contract remains OPEN.
#[test]
fn matching_attachment_preserves_start_token_and_generation_authority() {
    let mut probe = Harness::new();
    let id = SessionId::new("session-1");
    probe.open(&id.0);
    probe
        .service
        .ensure_runtime(&id, RecordedSelection::default())
        .unwrap();
    let token = probe.service.sessions[&id].host.start_token.unwrap();
    let runtime = probe.service.test_runtime();
    runtime.lock().unwrap().running.insert(id.clone(), 1);
    probe.service.attach_started_runtime(&id, 1).unwrap();
    assert_eq!(probe.service.sessions[&id].host.start_token, None);
    assert_eq!(probe.service.sessions[&id].host.start_deadline, None);
    probe
        .service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .start_token = Some(token);
    probe
        .service
        .sessions
        .get_mut(&id)
        .unwrap()
        .host
        .start_deadline = Some(Instant::now());
    probe
        .service
        .tick_startups(Instant::now() + Duration::from_secs(30));
    assert_eq!(probe.service.sessions[&id].host.start_token, None);
    assert!(probe.service.last_feedback(&id).is_none());
    assert!(!probe.service.retiring_starts.contains_key(&id));
    assert_eq!(probe.service.generation(&id), Some(1));
    assert!(probe.run_next_job());
    probe.service.receive_lifecycle(Duration::from_secs(10));
    assert_eq!(probe.service.sessions[&id].host.start_token, None);
    assert_eq!(probe.service.generation(&id), Some(1));
    assert!(runtime.lock().unwrap().stop_calls.is_empty());
    assert_eq!(token, 1);
}

/// Original no-prompt startup deadline/late-generation case at its authority.
#[test]
fn a_start_worker_past_its_deadline_leaves_starting_and_retires_its_late_generation() {
    let mut probe = Harness::new();
    let id = SessionId::new("session-1");
    probe.open("session-1");
    probe
        .service
        .ensure_runtime(&id, RecordedSelection::default())
        .expect("the start request is accepted");
    assert_eq!(probe.jobs.lock().unwrap().len(), 1, "start job is queued");
    assert!(probe.service.is_starting(&id) && probe.service.generation(&id).is_none());
    let token = probe.service.sessions[&id]
        .host
        .start_token
        .expect("a start is in flight");
    let admitted_at = Instant::now();
    probe
        .service
        .tick_startups(admitted_at + Duration::from_secs(20));
    assert!(
        probe.service.is_starting(&id),
        "cold starts get more than twenty seconds"
    );
    assert_eq!(probe.service.sessions[&id].host.start_token, Some(token));
    assert!(probe.service.last_feedback(&id).is_none());
    assert_eq!(probe.jobs.lock().unwrap().len(), 1);
    assert_eq!(probe.service.test_runtime().lock().unwrap().start_calls, 0);
    probe
        .service
        .tick_startups(admitted_at + START_TIMEOUT + Duration::from_secs(1));
    assert_eq!(
        probe.service.sessions[&id].host.start_token, None,
        "the timed-out token is cleared"
    );
    assert!(matches!(
        probe.service.last_feedback(&id),
        Some(ExecutionFeedback::StartFailed(_))
    ));
    assert!(
        !probe.service.is_starting(&id)
            && probe.service.generation(&id).is_none()
            && matches!(
                probe.service.last_feedback(&id),
                Some(ExecutionFeedback::StartFailed(_))
            ),
        "the tab leaves Starting with a typed failure"
    );
    assert_eq!(
        probe.service.retiring_starts.get(&id),
        Some(&RetiringStart::Pending(token)),
        "the unreaped identity stays reserved"
    );
    assert_eq!(
        probe
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Err(ExecutionFeedback::Stopping),
        "no replacement may start while the old identity is unreaped"
    );
    assert!(probe.run_next_job());
    probe.service.receive_lifecycle(Duration::from_secs(10));
    let runtime = probe.service.test_runtime();
    let late = runtime.lock().unwrap().running[&id];
    assert!(
        probe.service.generation(&id).is_none(),
        "a post-timeout generation is never attached"
    );
    assert_eq!(
        probe.service.retiring_starts.get(&id),
        Some(&RetiringStart::Stopping(late))
    );
    probe.run_jobs();
    probe.service.receive_lifecycle(Duration::from_secs(10));
    assert!(!probe.service.retiring_starts.contains_key(&id));
    assert!(
        runtime.lock().unwrap().ordinary_commands.is_empty(),
        "an unattached generation receives no seed commands"
    );
    assert_eq!(
        probe
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting),
        "once reaped, a fresh start is allowed"
    );
}

#[test]
fn installing_wake_while_runtime_is_locked_does_not_block() {
    let mut probe = Harness::new();
    let runtime = probe.service.test_runtime();
    let guard = runtime.lock().unwrap();
    let wake = Arc::new(AtomicUsize::new(0));
    let callback = Arc::clone(&wake);
    probe.service.set_worker_wake(Arc::new(move || {
        callback.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    assert_eq!(probe.jobs.lock().unwrap().len(), 1);
    drop(guard);
    assert!(probe.run_next_job());
    let event_callback = runtime.lock().unwrap().event_ready_wake.clone().unwrap();
    event_callback();
    assert!(wake.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[test]
fn an_empty_poll_batch_clears_the_in_flight_marker() {
    let mut probe = Harness::new();
    assert!(probe.service.request_poll());
    assert!(
        !probe.service.request_poll(),
        "only one poll is in flight at a time"
    );
    probe
        .service
        .test_runtime()
        .lock()
        .expect("fake runtime")
        .queue_poll(Vec::new());
    assert_eq!(probe.run_jobs(), 1);

    let result = probe.service.drain(Duration::ZERO);
    assert_eq!(result.processed, 0);
    assert_eq!(result.deferred, 0);
    assert!(!result.needs_frame, "an empty poll cannot spin frames");
    assert!(!result.poll_scheduled);
    assert!(
        !probe.service.poll_in_flight,
        "an empty batch must still clear the in-flight marker"
    );
    assert!(
        probe.service.request_poll(),
        "polling resumes on the next drain"
    );
}

/// A fenced settings setter waits briefly for an internal runtime-lock turn
/// instead of surfacing Busy before admission. The lock is never released by the
/// retry itself; only the structuring test releases it.
#[test]
fn settings_setter_waits_out_internal_runtime_lock_before_admission() {
    let mut probe = Harness::new();
    let id = SessionId::new("setter-contention");
    probe.open(&id.0);
    probe.run_start(&id);
    let runtime = probe.service.test_runtime();
    let guard = runtime.lock().expect("fake runtime");
    let Harness {
        mut service, _root, ..
    } = probe;
    let worker =
        std::thread::spawn(move || service.send_settings_setter(&id, SessionIntent::ReadSelection));
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        !worker.is_finished(),
        "admission cannot bypass the held runtime lock"
    );
    drop(guard);
    let receipt = worker.join().expect("setter worker").expect("admitted");
    assert!(!receipt.is_empty());
    drop(_root);
}

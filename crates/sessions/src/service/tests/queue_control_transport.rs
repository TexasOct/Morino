//! Queue-control transport receipts, deadlines and generation rechecks.

use morino_agent_protocol::AgentLaunchRequest;
use morino_api::ErrorCode;

use super::*;

#[test]
fn queue_control_transport_owns_exact_receipts_deadline_and_idle_protection() {
    let mut h = Harness::new();
    let id = SessionId::new("queue-transport");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    assert_eq!(lease.generation, generation);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let _owner = admitted_queue_owner(&mut h, &lease, deadline);
    h.service.send_queue_phase(&lease, false, deadline).unwrap();
    let host = &h.service.sessions[&id].host;
    let issued = host
        .pending
        .iter()
        .find(|(_, p)| p.kind == "clear_queue")
        .unwrap()
        .0
        .clone();
    assert_eq!(host.pending[&issued].deadline, deadline);
    assert_eq!(host.queue_control_deadline, Some(deadline));
    assert!(
        h.service
            .tick_idle(
                std::time::Instant::now() + Duration::from_secs(60),
                Duration::ZERO
            )
            .is_empty()
    );
    assert_eq!(
        h.service
            .ensure_runtime(&id, RecordedSelection::default())
            .unwrap_err(),
        ExecutionFeedback::Busy
    );
    assert_eq!(
        h.service
            .send_command(
                &id,
                morino_pi::agent::commands::intent_from_command(
                    serde_json::json!({"type":"prompt","message":"new"})
                )
                .unwrap()
            )
            .unwrap_err(),
        ExecutionFeedback::Busy
    );
    assert_eq!(
        h.service
            .send_queue_phase(&lease, true, deadline)
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );
    assert!(
        !h.service
            .queue_response_matches(&id, &issued, Some("abort"))
    );
    assert!(
        h.service
            .queue_response_matches(&id, &issued, Some("clear_queue"))
    );
    let receipt = h.service.correlate(&id, &issued).unwrap();
    assert_eq!(receipt.kind, "clear_queue");
    assert_eq!(receipt.deadline, deadline);
    assert!(h.service.correlate(&id, &issued).is_none());
    h.service.send_queue_phase(&lease, true, deadline).unwrap();
    let host = &h.service.sessions[&id].host;
    let abort = host
        .pending
        .iter()
        .find(|(_, p)| p.kind == "abort")
        .unwrap()
        .0
        .clone();
    assert_eq!(host.pending[&abort].deadline, deadline);
    assert_eq!(
        h.service
            .send_queue_phase(&lease, true, deadline)
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );
    assert_eq!(h.service.correlate(&id, &abort).unwrap().kind, "abort");
    h.service.finish_queue_control(&lease, deadline);
    assert!(!h.service.queue_control_pending(&id));
    assert_eq!(h.service.generation(&id), Some(generation));
    assert!(
        h.service
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
}

#[test]
fn queue_control_transport_rechecks_actual_generation_and_refusal_inserts_no_receipt() {
    use super::super::AgentRuntimeHost;
    let mut h = Harness::new();
    let id = SessionId::new("queue-replacement");
    h.open(&id.0);
    let generation = h.run_start(&id);
    let lease = h.service.lease(&id).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let _owner = admitted_queue_owner(&mut h, &lease, deadline);
    let runtime = h.service.test_runtime();
    runtime.lock().unwrap().send_error = Some(AgentCommandError::Backpressure {
        session_id: id.clone(),
        capacity: 1,
    });
    assert_eq!(
        h.service
            .send_queue_phase(&lease, false, deadline)
            .unwrap_err()
            .code,
        ErrorCode::Backpressure
    );
    assert!(!h.service.queue_control_pending(&id));
    assert!(h.service.sessions[&id].host.pending.is_empty());
    runtime.lock().unwrap().send_error = None;
    let stopped = runtime.lock().unwrap().stop(&id, Duration::ZERO);
    assert!(
        matches!(stopped, AgentStopOutcome::Stopped { generation: actual, .. } if actual == generation)
    );
    let replacement = runtime
        .lock()
        .unwrap()
        .start(AgentLaunchRequest {
            fresh_membership_epoch: None,
            session: id.clone(),
            workspace: h._root.path().to_path_buf(),
            storage_root: Some(h._root.path().to_path_buf()),
            resume: None,
            selection: RecordedSelection::default(),
            mcp_servers: Vec::new(),
        })
        .unwrap()
        .generation;
    assert_ne!(replacement, generation);
    assert_eq!(
        h.service
            .send_queue_phase(&lease, false, deadline)
            .unwrap_err()
            .code,
        ErrorCode::StaleGeneration
    );
    assert!(!h.service.queue_control_pending(&id));
    assert!(h.service.sessions[&id].host.pending.is_empty());
    assert_eq!(runtime.lock().unwrap().running.get(&id), Some(&replacement));
}

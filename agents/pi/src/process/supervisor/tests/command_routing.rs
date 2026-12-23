//! Command routing, request identity, pending ownership and admission errors.

use octarium_agent_protocol::AgentObservation;

use super::*;

#[test]
fn pending_commands_are_scoped_to_the_owning_session() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let a = SessionId::new("a");
    let b = SessionId::new("b");
    let (a_handle, a_rx) = channel_runtime(1, 2);
    let (b_handle, _b_rx) = channel_runtime(1, 2);
    supervisor.runtimes.insert(a.clone(), a_handle);
    supervisor.runtimes.insert(b.clone(), b_handle);

    let request_id = supervisor
        .send_command(&a, json!({"type":"prompt","message":"hello"}))
        .unwrap();
    assert_eq!(supervisor.pending_command(&a, &request_id), Some("prompt"));
    assert_eq!(supervisor.pending_command(&b, &request_id), None);
    let sent = a_rx.recv().unwrap();
    assert_eq!(sent["message"], "hello");
}

#[test]
fn request_ids_stay_unique_across_sessions() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let a = SessionId::new("a");
    let b = SessionId::new("b");
    let (a_handle, a_rx) = channel_runtime(1, 2);
    let (b_handle, b_rx) = channel_runtime(1, 2);
    supervisor.runtimes.insert(a.clone(), a_handle);
    supervisor.runtimes.insert(b.clone(), b_handle);

    let a_id = supervisor
        .send_command(&a, json!({"type":"prompt","message":"a"}))
        .unwrap();
    let b_id = supervisor
        .send_command(&b, json!({"type":"prompt","message":"b"}))
        .unwrap();
    assert_ne!(a_id, b_id);
    assert_eq!(supervisor.pending_command(&a, &a_id), Some("prompt"));
    assert_eq!(supervisor.pending_command(&b, &a_id), None);
    assert_eq!(supervisor.pending_command(&b, &b_id), Some("prompt"));
    assert_eq!(a_rx.recv().unwrap()["id"], json!(a_id));
    assert_eq!(b_rx.recv().unwrap()["id"], json!(b_id));
}

#[test]
fn typed_requests_preserve_ids_delivery_and_pending_semantics() {
    use crate::protocol::{PiCommand, PiRequest};
    let (mut supervisor, session, command_rx) = supervisor_with_runtime(1, 1);
    let id = supervisor
        .send_command(&session, serde_json::to_value(PiCommand::GetState).unwrap())
        .unwrap();
    assert_eq!(id, "gui-1");
    assert_eq!(
        command_rx.recv().unwrap(),
        json!({"type":"get_state","id":"gui-1"})
    );
    assert_eq!(supervisor.pending_command(&session, &id), Some("get_state"));
    let request = PiRequest {
        id: Some("chosen".into()),
        command: PiCommand::Abort,
    };
    assert_eq!(
        supervisor
            .send_command(&session, serde_json::to_value(request).unwrap())
            .unwrap(),
        "chosen"
    );
    let error = supervisor
        .send_command(
            &session,
            serde_json::to_value(PiCommand::ClearQueue).unwrap(),
        )
        .unwrap_err();
    assert!(error.is_backpressure());
    assert_eq!(supervisor.pending.len(), 2);
    assert_eq!(
        command_rx.recv().unwrap(),
        json!({"type":"abort","id":"chosen"})
    );
    assert_eq!(
        supervisor.pending_command(&session, "chosen"),
        Some("abort")
    );
    assert_eq!(
        supervisor
            .send_command(
                &session,
                serde_json::to_value(PiCommand::ClearQueue).unwrap()
            )
            .unwrap(),
        "gui-4"
    );
}

#[test]
fn a_full_command_queue_reports_backpressure_without_registering_pending() {
    let (mut supervisor, session, command_rx) = supervisor_with_runtime(1, 1);

    let first = supervisor
        .send_command(&session, json!({"type":"prompt","message":"first"}))
        .unwrap();
    assert_eq!(supervisor.pending_command(&session, &first), Some("prompt"));
    assert_eq!(supervisor.pending.len(), 1);

    let error = supervisor
        .send_command(&session, json!({"type":"prompt","message":"second"}))
        .unwrap_err();
    assert!(error.is_backpressure());
    assert_eq!(
        error,
        RuntimeCommandError::Backpressure {
            session_id: session.clone(),
            capacity: 1,
        }
    );
    // The dropped command must not leave a phantom request behind.
    assert_eq!(supervisor.pending.len(), 1);

    assert_eq!(command_rx.recv().unwrap()["message"], "first");
    assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn a_disconnected_command_queue_reports_disconnected_without_registering_pending() {
    let (mut supervisor, session, command_rx) = supervisor_with_runtime(1, 2);
    drop(command_rx);

    let error = supervisor
        .send_command(&session, json!({"type":"abort"}))
        .unwrap_err();
    assert!(error.is_disconnected());
    assert_eq!(error.session_id(), Some(&session));
    assert!(supervisor.pending.is_empty());

    assert!(matches!(error, RuntimeCommandError::Disconnected { .. }));
}

#[test]
fn commands_for_unknown_sessions_report_not_running() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("missing");

    let error = supervisor
        .send_command(&session, json!({"type":"abort"}))
        .unwrap_err();
    assert!(error.is_not_running());
    assert!(error.session_id().is_some_and(|id| id == &session));
    assert!(supervisor.pending.is_empty());
}

#[test]
fn a_non_object_command_is_rejected_without_touching_the_queue() {
    let (mut supervisor, session, command_rx) = supervisor_with_runtime(1, 2);

    let error = supervisor
        .send_command(&session, json!("not-an-object"))
        .unwrap_err();
    assert_eq!(error, RuntimeCommandError::InvalidCommand);
    assert!(error.session_id().is_none());
    assert!(supervisor.pending.is_empty());
    assert!(matches!(command_rx.try_recv(), Err(TryRecvError::Empty)));
}

#[test]
fn responses_resolve_pending_requests_for_the_live_generation_only() {
    let (mut supervisor, session, _command_rx) = supervisor_with_runtime(2, 2);
    let request_id = supervisor
        .send_command(&session, json!({"type":"prompt","message":"hello"}))
        .unwrap();

    supervisor
        .event_tx
        .send(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: session.clone(),
            generation: 1,
            kind: response_record(&request_id),
        })
        .unwrap();
    assert!(supervisor.poll().is_empty());
    assert_eq!(
        supervisor.pending_command(&session, &request_id),
        Some("prompt")
    );

    supervisor
        .event_tx
        .send(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: session.clone(),
            generation: 2,
            kind: response_record(&request_id),
        })
        .unwrap();
    assert_eq!(supervisor.poll().len(), 1);
    assert!(supervisor.pending.is_empty());
}

#[test]
fn releasing_a_session_clears_its_pending_requests() {
    let (mut supervisor, session, _command_rx) = supervisor_with_runtime(1, 1);
    supervisor
        .send_command(&session, json!({"type":"prompt","message":"hello"}))
        .unwrap();
    assert_eq!(supervisor.pending.len(), 1);

    supervisor.release(&session);
    assert!(!supervisor.is_running(&session));
    assert!(supervisor.pending.is_empty());
    assert_eq!(
        supervisor.stop(&session, Duration::from_millis(10)),
        RuntimeStopOutcome::TimedOut {
            session_id: session.clone(),
            generation: 1
        }
    );
    assert_eq!(
        supervisor
            .stop(&session, Duration::from_millis(10))
            .result(),
        RuntimeStopResult::TimedOut
    );
}

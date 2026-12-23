//! Optional neutral bounded poll over channel-backed supervisors. Quotas are
//! source records; each record can fan out to at most its declared envelope
//! bound. No subprocess or provider is involved.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use octarium_agent_protocol::{
    AccountedPollBatch, AgentCommandError, AgentEnvelope, AgentEvent, AgentLaunchRequest,
    AgentObservation, AgentRuntimeHost, AgentStartError, AgentStartResult, AgentStatus,
    AgentStopOutcome, BoundedPoll, BoundedPollBatch, ExtensionReply, NativeSessionIdentity,
    NativeSessionRef, Receipt, SessionIntent,
};
use octarium_domain::session::{
    event::SessionEvent, message::ContentBlock, subagents::SessionLiveness,
};

use super::*;
use crate::protocol::PiEvent;

fn observed(
    kind: RuntimeEventKind,
    session: &SessionId,
    generation: u64,
    observation: &AgentObservation,
) -> RuntimeEvent {
    RuntimeEvent {
        observation: observation.clone(),
        session_id: session.clone(),
        generation,
        kind,
    }
}

fn bounded(supervisor: &mut RuntimeSupervisor, quota: usize) -> Vec<AgentEnvelope> {
    <RuntimeSupervisor as BoundedPoll>::poll(supervisor, quota)
}

fn accounted(
    supervisor: &mut RuntimeSupervisor,
    max_records: usize,
    max_source_bytes: usize,
) -> AccountedPollBatch {
    AgentRuntimeHost::accounted_poll(supervisor)
        .expect("Pi supports accounted poll")
        .poll_accounted(max_records, max_source_bytes)
}

fn stderr_envelope(
    session: &SessionId,
    generation: u64,
    observation: &AgentObservation,
    line: &str,
) -> AgentEnvelope {
    AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation: observation.clone(),
        kind: AgentEvent::Stderr(line.into()),
    }
}

fn response_kind(id: &str, command: Option<&str>) -> RuntimeEventKind {
    let mut kind = response_record(id);
    let RuntimeEventKind::Record(DecodedRecord::Response(response)) = &mut kind else {
        unreachable!("response fixture");
    };
    response.command = command.map(str::to_owned);
    kind
}

fn pi_record(event: PiEvent) -> RuntimeEventKind {
    RuntimeEventKind::Record(DecodedRecord::Event(Box::new(event)))
}

/// Host that only implements the required unbounded poll.
struct UnboundedOnlyHost {
    polls: Arc<AtomicUsize>,
}

impl AgentRuntimeHost for UnboundedOnlyHost {
    fn extension_response_typed(
        &mut self,
        _session: &SessionId,
        _reply: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::InvalidCommand)
    }

    fn status(&self, _session: &SessionId) -> AgentStatus {
        AgentStatus::NotRunning
    }

    fn start(&mut self, _request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        Err(AgentStartError::Unavailable {
            reason: "test-only host".into(),
            hint: None,
        })
    }

    fn send(
        &mut self,
        session: &SessionId,
        _intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        Err(AgentCommandError::NotRunning {
            session_id: session.clone(),
        })
    }

    fn stop(&mut self, session: &SessionId, _timeout: Duration) -> AgentStopOutcome {
        AgentStopOutcome::NotRunning {
            session_id: session.clone(),
        }
    }

    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.polls.fetch_add(1, Ordering::SeqCst);
        Vec::new()
    }
}

#[test]
fn bounded_capability_is_explicitly_absent_by_default_and_pi_declares_two() {
    let polls = Arc::new(AtomicUsize::new(0));
    let mut host = UnboundedOnlyHost {
        polls: Arc::clone(&polls),
    };
    assert!(
        AgentRuntimeHost::bounded_poll(&mut host).is_none(),
        "the default is unsupported, not an unbounded fallback"
    );
    assert!(
        AgentRuntimeHost::accounted_poll(&mut host).is_none(),
        "the independent accounted port also defaults to unsupported"
    );
    assert_eq!(polls.load(Ordering::SeqCst), 0);

    let (mut supervisor, _, _commands) = supervisor_with_runtime(1, 2);
    assert_eq!(
        AgentRuntimeHost::bounded_poll(&mut supervisor)
            .expect("Pi supports the optional bounded port")
            .max_envelopes_per_record(),
        2,
        "one tool source record fans out to its event and annotation"
    );
    assert_eq!(
        AgentRuntimeHost::accounted_poll(&mut supervisor)
            .expect("Pi supports the optional accounted port")
            .max_envelopes_per_record(),
        2,
        "the accounted port forwards the same conservative bound"
    );
    assert!(bounded(&mut supervisor, 0).is_empty());
}

#[test]
fn zero_quota_is_a_strict_no_op_and_delivers_originals_once_later() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let deferred_observation = AgentObservation::synthetic();
    let receiver_observation = AgentObservation::synthetic();
    let completion_observation = AgentObservation::synthetic();
    let deferred = observed(
        RuntimeEventKind::Stderr("deferred".into()),
        &session,
        1,
        &deferred_observation,
    );
    let receiver = observed(
        RuntimeEventKind::Stderr("receiver".into()),
        &session,
        1,
        &receiver_observation,
    );
    let completion = observed(
        RuntimeEventKind::Exited { code: Some(9) },
        &session,
        1,
        &completion_observation,
    );
    supervisor
        .pending
        .insert((session.clone(), "raw-held".into()), "prompt".into());
    supervisor
        .agent_pending
        .insert((session.clone(), 2, "agent-held".into()), "prompt".into());
    supervisor.defer_runtime_event(deferred.clone(), deferred.diagnostic_bytes());
    supervisor.event_tx.try_send(receiver.clone()).unwrap();
    supervisor
        .completions
        .insert(session.clone(), vec![completion.clone()]);
    supervisor
        .queue_response_custody
        .insert((session.clone(), 1), false);

    let before = (
        supervisor.deferred_events.clone(),
        supervisor.deferred_event_bytes,
        supervisor.pending.clone(),
        supervisor.agent_pending.clone(),
        supervisor.completions.clone(),
        supervisor.queue_response_custody.clone(),
    );
    assert!(bounded(&mut supervisor, 0).is_empty());
    assert_eq!(
        before,
        (
            supervisor.deferred_events.clone(),
            supervisor.deferred_event_bytes,
            supervisor.pending.clone(),
            supervisor.agent_pending.clone(),
            supervisor.completions.clone(),
            supervisor.queue_response_custody.clone(),
        ),
        "zero must not reap, correlate, normalize or drain anything"
    );

    let delivered = [
        bounded(&mut supervisor, 1),
        bounded(&mut supervisor, 1),
        bounded(&mut supervisor, 1),
    ]
    .concat();
    assert_eq!(
        delivered,
        vec![
            stderr_envelope(&session, 1, &deferred_observation, "deferred"),
            stderr_envelope(&session, 1, &receiver_observation, "receiver"),
            AgentEnvelope {
                session_id: session.clone(),
                generation: 1,
                observation: completion_observation.clone(),
                kind: AgentEvent::Exited { code: Some(9) },
            },
        ],
        "each original observation is delivered exactly once"
    );
    assert_eq!(supervisor.pending.len(), 1);
    assert_eq!(supervisor.agent_pending.len(), 1);
    assert!(!supervisor.queue_response_custody[&(session, 1)]);
}

#[test]
fn stale_prefix_consumes_quota_and_empty_partial_batch_is_not_exhaustion_proof() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let first_observation = AgentObservation::synthetic();
    let second_observation = AgentObservation::synthetic();
    let stale_observation = AgentObservation::synthetic();
    for id in ["first", "second"] {
        supervisor
            .pending
            .insert((session.clone(), id.into()), "prompt".into());
        supervisor
            .agent_pending
            .insert((session.clone(), 1, id.into()), "prompt".into());
    }
    supervisor
        .event_tx
        .try_send(observed(
            RuntimeEventKind::Stderr("stale".into()),
            &session,
            2,
            &stale_observation,
        ))
        .unwrap();
    supervisor
        .event_tx
        .try_send(observed(
            response_kind("first", Some("prompt")),
            &session,
            1,
            &first_observation,
        ))
        .unwrap();
    supervisor
        .event_tx
        .try_send(observed(
            response_kind("second", Some("prompt")),
            &session,
            1,
            &second_observation,
        ))
        .unwrap();

    assert!(
        bounded(&mut supervisor, 1).is_empty(),
        "the stale record alone exhausted the examined budget"
    );
    assert_eq!(supervisor.pending.len(), 2);
    assert_eq!(supervisor.agent_pending.len(), 2);

    let first = bounded(&mut supervisor, 1);
    assert_eq!(first.len(), 1);
    assert!(matches!(
        &first[0].kind,
        AgentEvent::Response(response) if response.id.as_deref() == Some("first")
    ));
    assert_eq!(first[0].observation, first_observation);
    assert_eq!(supervisor.pending.len(), 1);
    assert_eq!(supervisor.agent_pending.len(), 1);

    let second = bounded(&mut supervisor, 1);
    assert_eq!(second.len(), 1);
    assert!(matches!(
        &second[0].kind,
        AgentEvent::Response(response) if response.id.as_deref() == Some("second")
    ));
    assert_eq!(second[0].observation, second_observation);
    assert!(supervisor.pending.is_empty());
    assert!(supervisor.agent_pending.is_empty());
    assert!(
        bounded(&mut supervisor, 1).is_empty(),
        "no fresh wake is needed to finish the drain"
    );
}

#[test]
fn tool_records_emit_their_pair_together_in_normalized_order() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let start_observation = AgentObservation::synthetic();
    let update_observation = AgentObservation::synthetic();
    let end_observation = AgentObservation::synthetic();
    let after_observation = AgentObservation::synthetic();
    let start = observed(
        pi_record(PiEvent::ToolStart {
            tool_call_id: "call-1".into(),
            tool_name: "bash".into(),
            args: json!({"command": "echo hi"}),
        }),
        &session,
        1,
        &start_observation,
    );
    let update = observed(
        pi_record(PiEvent::ToolUpdate {
            tool_call_id: "call-1".into(),
            tool_name: "bash".into(),
            partial_result: json!({"content": [{"type": "text", "text": "partial"}]}),
        }),
        &session,
        1,
        &update_observation,
    );
    let end = observed(
        pi_record(PiEvent::ToolEnd {
            tool_call_id: "call-1".into(),
            tool_name: "bash".into(),
            result: json!({"content": [{"type": "text", "text": "done"}]}),
            is_error: false,
            execution_duration: None,
        }),
        &session,
        1,
        &end_observation,
    );
    let after = observed(
        RuntimeEventKind::Stderr("after".into()),
        &session,
        1,
        &after_observation,
    );
    for event in [&start, &update, &end, &after] {
        supervisor.event_tx.try_send(event.clone()).unwrap();
    }

    let started = bounded(&mut supervisor, 1);
    assert_eq!(started.len(), 2, "one source record, one complete pair");
    assert!(matches!(
        &started[0].kind,
        AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, tool_name, .. })
            if tool_call_id == "call-1" && tool_name == "bash"
    ));
    match &started[1].kind {
        AgentEvent::Session(SessionEvent::ToolPresentationUpdated {
            tool_call_id,
            tool_name,
            presentation,
        }) => {
            assert_eq!(tool_call_id, "call-1");
            assert_eq!(tool_name, "bash");
            assert_eq!(presentation.command.as_deref(), Some("echo hi"));
        }
        kind => panic!("expected the Start presentation annotation, got {kind:?}"),
    }
    for envelope in &started {
        assert_eq!(envelope.session_id, session);
        assert_eq!(envelope.generation, 1);
        assert_eq!(envelope.observation, start_observation);
    }

    let updated = bounded(&mut supervisor, 1);
    assert_eq!(updated.len(), 2);
    assert!(matches!(
        &updated[0].kind,
        AgentEvent::Session(SessionEvent::ToolUpdate { tool_call_id, tool_name, .. })
            if tool_call_id == "call-1" && tool_name == "bash"
    ));
    assert!(matches!(
        &updated[1].kind,
        AgentEvent::Session(SessionEvent::ToolOutputUpdated {
            blocks,
            final_output: false,
            ..
        }) if blocks == &vec![ContentBlock::Text("partial".into())]
    ));
    for envelope in &updated {
        assert_eq!(envelope.observation, update_observation);
    }

    let ended = bounded(&mut supervisor, 1);
    assert_eq!(ended.len(), 2);
    assert!(
        matches!(
            &ended[0].kind,
            AgentEvent::Session(SessionEvent::ToolOutputUpdated {
                blocks,
                final_output: true,
                ..
            }) if blocks == &vec![ContentBlock::Text("done".into())]
        ),
        "the final output annotation precedes the end that settles it"
    );
    assert!(matches!(
        &ended[1].kind,
        AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, tool_name, .. })
            if tool_call_id == "call-1" && tool_name == "bash"
    ));
    for envelope in &ended {
        assert_eq!(envelope.observation, end_observation);
    }

    let remaining = bounded(&mut supervisor, 1);
    assert_eq!(
        remaining,
        vec![stderr_envelope(&session, 1, &after_observation, "after")],
        "the next unrelated record stayed queued"
    );
}

#[test]
fn accounted_poll_reports_exact_examined_totals_and_delivers_the_pair_once() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let observation = AgentObservation::synthetic();
    let record = observed(
        pi_record(PiEvent::ToolStart {
            tool_call_id: "call-1".into(),
            tool_name: "bash".into(),
            args: json!({"command": "echo hi"}),
        }),
        &session,
        1,
        &observation,
    );
    let charge = 9;
    supervisor.event_tx.queue.try_send(record, charge).unwrap();

    let insufficient = accounted(&mut supervisor, 4, charge - 1);
    assert!(insufficient.envelopes.is_empty());
    assert_eq!(insufficient.examined_records, 0);
    assert_eq!(insufficient.examined_source_bytes, 0);
    assert!(!insufficient.drained);
    assert_eq!(
        insufficient.refused_head_source_bytes,
        Some(charge),
        "the whole refused head charge is the witness"
    );
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        charge,
        "the refused head keeps its original charge pending"
    );

    for (max_records, max_source_bytes) in [(0, charge), (4, 0)] {
        let zero = accounted(&mut supervisor, max_records, max_source_bytes);
        assert!(zero.envelopes.is_empty());
        assert_eq!(zero.examined_records, 0);
        assert_eq!(zero.examined_source_bytes, 0);
        assert!(!zero.drained);
        assert_eq!(zero.refused_head_source_bytes, None);
        assert_eq!(supervisor.event_rx.queued_bytes(), charge);
    }

    let delivered = accounted(&mut supervisor, 1, charge);
    assert_eq!(
        delivered.envelopes.len(),
        2,
        "one record, one complete pair"
    );
    assert!(matches!(
        &delivered.envelopes[0].kind,
        AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, tool_name, .. })
            if tool_call_id == "call-1" && tool_name == "bash"
    ));
    assert!(matches!(
        &delivered.envelopes[1].kind,
        AgentEvent::Session(SessionEvent::ToolPresentationUpdated {
            tool_call_id,
            tool_name,
            ..
        }) if tool_call_id == "call-1" && tool_name == "bash"
    ));
    for envelope in &delivered.envelopes {
        assert_eq!(envelope.session_id, session);
        assert_eq!(envelope.generation, 1);
        assert_eq!(envelope.observation, observation);
    }
    assert_eq!(
        delivered.examined_records, 1,
        "one source record was examined"
    );
    assert_eq!(
        delivered.examined_source_bytes, charge,
        "the producer's original charge is reported exactly"
    );
    assert!(
        !delivered.drained,
        "an exact quota reached before observing empty is not exhaustion proof"
    );
    assert_eq!(
        delivered.refused_head_source_bytes, None,
        "an admitted head is not a refusal witness"
    );

    let empty = accounted(&mut supervisor, 1, charge);
    assert!(empty.envelopes.is_empty(), "the pair is never duplicated");
    assert_eq!(empty.examined_records, 0);
    assert_eq!(empty.examined_source_bytes, 0);
    assert!(
        empty.drained,
        "the subsequent call observes the drained source"
    );
    assert_eq!(empty.refused_head_source_bytes, None);
}

fn seeded_response(
    command: Option<&str>,
    observation: &AgentObservation,
) -> (RuntimeSupervisor, SessionId) {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    supervisor
        .pending
        .insert((session.clone(), "request".into()), "prompt".into());
    supervisor
        .agent_pending
        .insert((session.clone(), 1, "request".into()), "prompt".into());
    supervisor
        .event_tx
        .try_send(observed(
            response_kind("request", command),
            &session,
            1,
            observation,
        ))
        .unwrap();
    (supervisor, session)
}

#[test]
fn response_correlation_consumes_matching_receipts_and_retains_wrong_commands() {
    let observation = AgentObservation::synthetic();
    let (mut legacy, session) = seeded_response(Some("prompt"), &observation);
    let (mut bounded_host, _) = seeded_response(Some("prompt"), &observation);
    let legacy_output = AgentRuntimeHost::poll(&mut legacy);
    let bounded_output = bounded(&mut bounded_host, 1);
    assert_eq!(legacy_output, bounded_output);
    assert_eq!(legacy_output.len(), 1);
    for supervisor in [&legacy, &bounded_host] {
        assert!(
            !supervisor
                .pending
                .contains_key(&(session.clone(), "request".into()))
        );
        assert!(
            !supervisor
                .agent_pending
                .contains_key(&(session.clone(), 1, "request".into()))
        );
    }
    assert!(bounded(&mut bounded_host, 1).is_empty());

    let wrong_observation = AgentObservation::synthetic();
    let (mut legacy, session) = seeded_response(Some("bash"), &wrong_observation);
    let (mut bounded_host, _) = seeded_response(Some("bash"), &wrong_observation);
    let legacy_output = AgentRuntimeHost::poll(&mut legacy);
    let bounded_output = bounded(&mut bounded_host, 1);
    assert_eq!(legacy_output, bounded_output);
    assert_eq!(legacy_output.len(), 1);
    for supervisor in [&legacy, &bounded_host] {
        assert!(
            !supervisor
                .pending
                .contains_key(&(session.clone(), "request".into())),
            "raw custody is claimed by the accepted receipt"
        );
        assert_eq!(
            supervisor
                .agent_pending
                .get(&(session.clone(), 1, "request".into()))
                .map(String::as_str),
            Some("prompt"),
            "a foreign command must not retire the agent receipt"
        );
    }
}

#[test]
fn bounded_prefix_then_ordinary_poll_preserves_sequence_fanout_and_quota_bound() {
    let observation = AgentObservation::synthetic();
    let start_observation = AgentObservation::synthetic();
    let response_observation = AgentObservation::synthetic();
    let tail_observation = AgentObservation::synthetic();
    let events = [
        observed(
            RuntimeEventKind::Stderr("head".into()),
            &SessionId::new("a"),
            1,
            &observation,
        ),
        observed(
            pi_record(PiEvent::ToolStart {
                tool_call_id: "call-1".into(),
                tool_name: "read".into(),
                args: json!({"path": "/tmp/file"}),
            }),
            &SessionId::new("a"),
            1,
            &start_observation,
        ),
        observed(
            response_kind("request", Some("prompt")),
            &SessionId::new("a"),
            1,
            &response_observation,
        ),
        observed(
            RuntimeEventKind::Stderr("tail".into()),
            &SessionId::new("a"),
            1,
            &tail_observation,
        ),
    ];
    let (mut legacy, session, _commands) = supervisor_with_runtime(1, 2);
    let (mut mixed, _, _commands) = supervisor_with_runtime(1, 2);
    for supervisor in [&mut legacy, &mut mixed] {
        supervisor
            .pending
            .insert((session.clone(), "request".into()), "prompt".into());
        supervisor
            .agent_pending
            .insert((session.clone(), 1, "request".into()), "prompt".into());
        for event in &events {
            supervisor.event_tx.try_send(event.clone()).unwrap();
        }
    }

    let full = AgentRuntimeHost::poll(&mut legacy);
    let prefix = bounded(&mut mixed, 2);
    assert!(
        prefix.len() <= 2 * 2,
        "the conservative multiplier bounds the batch"
    );
    assert_eq!(prefix, full[..prefix.len()], "the prefix is unchanged");
    let rest = AgentRuntimeHost::poll(&mut mixed);
    assert_eq!(
        [prefix, rest].concat(),
        full,
        "no duplicate or missing event across the two drains"
    );
    assert!(legacy.agent_pending.is_empty());
    assert!(mixed.agent_pending.is_empty());
    assert!(legacy.pending.is_empty());
    assert!(mixed.pending.is_empty());
}

#[test]
fn liveness_identity_and_exit_cleanup_match_the_ordinary_endpoint() {
    let liveness = SessionLiveness {
        active: true,
        subagents_registered: false,
    };
    let current_observation = AgentObservation::synthetic();
    let foreign_observation = AgentObservation::synthetic();
    let exit_observation = AgentObservation::synthetic();
    let events = [
        observed(
            pi_record(PiEvent::SessionLiveness {
                session_id: "native".into(),
                value: liveness,
                raw: json!({}),
            }),
            &SessionId::new("a"),
            1,
            &current_observation,
        ),
        observed(
            pi_record(PiEvent::SessionLiveness {
                session_id: "foreign".into(),
                value: liveness,
                raw: json!({}),
            }),
            &SessionId::new("a"),
            1,
            &foreign_observation,
        ),
        observed(
            RuntimeEventKind::Exited { code: Some(0) },
            &SessionId::new("a"),
            1,
            &exit_observation,
        ),
    ];
    let (mut legacy, session, _commands) = supervisor_with_runtime(1, 2);
    let (mut bounded_host, _, _commands) = supervisor_with_runtime(1, 2);
    for supervisor in [&mut legacy, &mut bounded_host] {
        supervisor.native_sessions.insert(
            (session.clone(), 1),
            NativeSessionIdentity::new(
                SessionId::new("native"),
                NativeSessionRef::opaque("test", "native"),
            ),
        );
        supervisor
            .agent_pending
            .insert((session.clone(), 1, "ended".into()), "prompt".into());
        supervisor
            .agent_pending
            .insert((session.clone(), 2, "kept".into()), "prompt".into());
        for event in &events {
            supervisor.event_tx.try_send(event.clone()).unwrap();
        }
    }

    let full = AgentRuntimeHost::poll(&mut legacy);
    let drained = [
        bounded(&mut bounded_host, 1),
        bounded(&mut bounded_host, 1),
        bounded(&mut bounded_host, 1),
    ]
    .concat();
    assert_eq!(drained, full);
    assert!(matches!(
        &full[0].kind,
        AgentEvent::Session(SessionEvent::SessionLiveness(value)) if *value == liveness
    ));
    assert_eq!(full[1].kind, AgentEvent::ForeignSession);
    assert_eq!(full[2].kind, AgentEvent::Exited { code: Some(0) });
    for (envelope, observation) in full.iter().zip([
        &current_observation,
        &foreign_observation,
        &exit_observation,
    ]) {
        assert_eq!(&envelope.observation, observation);
        assert_eq!(envelope.session_id, session);
        assert_eq!(envelope.generation, 1);
    }
    for supervisor in [&legacy, &bounded_host] {
        assert!(
            !supervisor
                .agent_pending
                .contains_key(&(session.clone(), 1, "ended".into())),
            "Exited keeps its existing generation cleanup"
        );
        assert!(
            supervisor
                .agent_pending
                .contains_key(&(session.clone(), 2, "kept".into())),
            "a later generation receipt is not retired"
        );
    }
}

fn bounded_status(supervisor: &mut RuntimeSupervisor, quota: usize) -> BoundedPollBatch {
    <RuntimeSupervisor as BoundedPoll>::poll_with_status(supervisor, quota)
}

#[test]
fn agent_override_normalizes_once_and_forwards_the_exhaustion_status() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let observation = AgentObservation::synthetic();
    supervisor
        .event_tx
        .try_send(observed(
            RuntimeEventKind::Stderr("forwarded".into()),
            &session,
            1,
            &observation,
        ))
        .unwrap();

    let zero = bounded_status(&mut supervisor, 0);
    assert!(zero.envelopes.is_empty());
    assert!(!zero.drained);

    let exact = bounded_status(&mut supervisor, 1);
    assert_eq!(
        exact.envelopes,
        vec![stderr_envelope(&session, 1, &observation, "forwarded")]
    );
    assert!(
        !exact.drained,
        "an exact-quota batch is not exhaustion proof"
    );

    let empty = bounded_status(&mut supervisor, 1);
    assert!(empty.envelopes.is_empty());
    assert!(
        empty.drained,
        "the override forwards the raw exhaustion result"
    );
}

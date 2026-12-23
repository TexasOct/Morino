//! Additive bounded raw Pi poll: examined quota, conservative empty proof and
//! completion ownership. Channel-backed controls only; no subprocess/provider.

use std::{path::Path, sync::atomic::Ordering};

use octarium_agent_protocol::{
    self as agent_protocol, AgentObservation, NativeSessionIdentity, QueueCustody as _,
};

use super::{
    super::{CHANNEL_CAPACITY, DEFERRED_EVENT_BYTES},
    *,
};
use crate::protocol::RpcResponse;

fn event(session: &SessionId, generation: u64, label: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: session.clone(),
        generation,
        kind: RuntimeEventKind::Stderr(label.to_owned()),
    }
}

fn exit_event(session: &SessionId, generation: u64, code: i32) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: session.clone(),
        generation,
        kind: RuntimeEventKind::Exited { code: Some(code) },
    }
}

fn response_event(session: &SessionId, generation: u64, request: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: session.clone(),
        generation,
        kind: response_record(request),
    }
}

/// Park one received event with an explicit charge, mirroring the handshake.
fn defer(supervisor: &mut RuntimeSupervisor, event: &RuntimeEvent) {
    let bytes = event.diagnostic_bytes();
    supervisor.defer_runtime_event(event.clone(), bytes);
}

/// The deferred events in delivery order, without their charges.
fn deferred(supervisor: &RuntimeSupervisor) -> Vec<RuntimeEvent> {
    supervisor
        .deferred_events
        .iter()
        .map(|(event, _)| event.clone())
        .collect()
}

/// The charges the deferred events were admitted with, in delivery order.
fn deferred_charges(supervisor: &RuntimeSupervisor) -> Vec<usize> {
    supervisor
        .deferred_events
        .iter()
        .map(|(_, bytes)| *bytes)
        .collect()
}

/// A successful `get_state` reply carrying the native identity Pi reported.
fn get_state_event(
    session: &SessionId,
    generation: u64,
    request: &str,
    native_id: &str,
    session_file: &Path,
) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: session.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
            id: Some(request.to_owned()),
            command: Some("get_state".into()),
            success: true,
            data: Some(json!({
                "sessionId": native_id,
                "sessionFile": session_file,
            })),
            error: None,
            raw: json!({"type":"response"}),
        })),
    }
}

#[test]
fn bounded_poll_delivers_deferred_prefix_then_receiver_fifo_without_loss() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let deferred = [
        event(&session, 1, "deferred-0"),
        event(&session, 1, "deferred-1"),
    ];
    let receiver = [
        event(&session, 1, "receiver-0"),
        event(&session, 1, "receiver-1"),
        event(&session, 1, "receiver-2"),
    ];
    for event in &receiver {
        supervisor.event_tx.try_send(event.clone()).unwrap();
    }
    for event in &deferred {
        defer(&mut supervisor, event);
    }

    assert!(supervisor.poll_bounded(0).is_empty());
    assert_eq!(supervisor.deferred_events.len(), 2);
    assert_eq!(supervisor.poll_bounded(2), deferred.to_vec());
    assert_eq!(supervisor.poll_bounded(2), receiver[..2].to_vec());
    assert_eq!(
        supervisor.poll_bounded(2),
        vec![receiver[2].clone()],
        "the final event is not duplicated or lost"
    );
    assert!(supervisor.poll_bounded(2).is_empty());
}

#[test]
fn confirm_native_start_rejects_a_full_deferred_queue_before_sending() {
    let cap = CHANNEL_CAPACITY;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    let prefix: Vec<_> = (0..cap)
        .map(|index| event(&session, 1, &format!("deferred-prefix-{index}")))
        .collect();
    for event in &prefix {
        defer(&mut supervisor, event);
    }
    let original = response_event(&session, 1, "unmatched-request");
    supervisor.event_tx.try_send(original.clone()).unwrap();

    let first = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        first.to_string(),
        "Pi native identity handshake event capacity exceeded"
    );
    assert_eq!(
        supervisor.deferred_events.len(),
        cap,
        "a full deferred queue is rejected before any event is appended"
    );

    let second = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        second.to_string(),
        "Pi native identity handshake event capacity exceeded"
    );
    assert_eq!(
        supervisor
            .deferred_events
            .iter()
            .map(|(event, _)| event.clone())
            .collect::<Vec<_>>(),
        prefix
    );
    assert!(matches!(
        commands.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    assert!(supervisor.pending.is_empty());
    assert_eq!(supervisor.event_rx.try_recv().unwrap(), original);
    assert!(matches!(
        supervisor.event_rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn confirm_native_start_fills_the_last_deferred_slot_then_rejects() {
    let cap = CHANNEL_CAPACITY;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    let prefix: Vec<_> = (0..cap - 1)
        .map(|index| event(&session, 1, &format!("deferred-prefix-{index}")))
        .collect();
    for event in &prefix {
        defer(&mut supervisor, event);
    }
    let first = response_event(&session, 1, "unmatched-first");
    let second = response_event(&session, 1, "unmatched-second");
    supervisor.event_tx.try_send(first.clone()).unwrap();
    supervisor.event_tx.try_send(second.clone()).unwrap();

    let error = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Pi native identity handshake event capacity exceeded"
    );
    let command = commands.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(command["type"], "get_state");
    assert!(matches!(
        commands.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    let mut expected = prefix;
    expected.push(first);
    assert_eq!(deferred(&supervisor), expected);
    assert_eq!(supervisor.event_rx.try_recv().unwrap(), second);
    assert!(matches!(
        supervisor.event_rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn cached_native_identity_skips_the_deferred_capacity_check() {
    let cap = CHANNEL_CAPACITY;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    for index in 0..cap {
        defer(
            &mut supervisor,
            &event(&session, 1, &format!("deferred-prefix-{index}")),
        );
    }
    let native = NativeSessionIdentity::new(
        SessionId::new("cached-native"),
        agent_protocol::NativeSessionRef::opaque("test", "cached"),
    );
    supervisor
        .native_sessions
        .insert((session.clone(), 1), native.clone());

    assert_eq!(
        supervisor.confirm_native_start(&session, 1, None).unwrap(),
        native
    );
    assert_eq!(supervisor.deferred_events.len(), cap);
    assert!(matches!(
        commands.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
}

#[test]
fn zero_budget_preserves_pending_deferred_queue_completions_and_custody() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let deferred = event(&session, 1, "deferred");
    let receiver = event(&session, 1, "receiver");
    let completion = exit_event(&session, 1, 7);
    supervisor
        .pending
        .insert((session.clone(), "held".into()), "prompt".into());
    supervisor
        .completions
        .insert(session.clone(), vec![completion.clone()]);
    supervisor
        .queue_response_custody
        .insert((session.clone(), 1), false);
    supervisor.defer_runtime_event(deferred.clone(), deferred.diagnostic_bytes());
    supervisor.event_tx.try_send(receiver.clone()).unwrap();

    let pending_before = supervisor.pending.clone();
    let completions_before = supervisor.completions.clone();
    let custody_before = supervisor.queue_response_custody.clone();
    let deferred_bytes_before = supervisor.deferred_event_bytes;
    assert!(supervisor.poll_bounded(0).is_empty());
    assert_eq!(supervisor.deferred_events.len(), 1);
    assert_eq!(supervisor.deferred_event_bytes, deferred_bytes_before);
    assert_eq!(supervisor.pending, pending_before);
    assert_eq!(supervisor.completions, completions_before);
    assert_eq!(supervisor.queue_response_custody, custody_before);

    assert_eq!(supervisor.poll_bounded(1), vec![deferred]);
    assert_eq!(
        supervisor.deferred_event_bytes, 0,
        "the exact deferred pop returns its original charge"
    );
    assert_eq!(
        supervisor.completions, completions_before,
        "an exact-quota call is not an empty-queue proof"
    );
    assert_eq!(supervisor.queue_response_custody, custody_before);
    assert_eq!(supervisor.poll_bounded(1), vec![receiver]);
    assert_eq!(
        supervisor.completions, completions_before,
        "the seeded completion stays owned until an actual empty receive"
    );
    assert_eq!(supervisor.poll_bounded(1), vec![completion]);
    assert!(supervisor.completions.is_empty());
}

#[test]
fn stale_records_consume_quota_and_never_probe_past_the_limit() {
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 2);
    let request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"tail"}))
        .unwrap();
    commands.recv_timeout(Duration::from_secs(1)).unwrap();
    let valid = response_event(&session, 1, &request);
    supervisor
        .event_tx
        .try_send(event(&session, 2, "stale-0"))
        .unwrap();
    supervisor
        .event_tx
        .try_send(event(&session, 2, "stale-1"))
        .unwrap();
    supervisor.event_tx.try_send(valid.clone()).unwrap();

    assert!(
        supervisor.poll_bounded(2).is_empty(),
        "two stale records exhaust the examined budget before the valid tail"
    );
    assert_eq!(
        supervisor.pending_command(&session, &request),
        Some("prompt")
    );

    assert_eq!(supervisor.poll_bounded(1), vec![valid]);
    assert_eq!(supervisor.pending_command(&session, &request), None);
    assert!(supervisor.poll_bounded(1).is_empty());
}

#[test]
fn bounded_completion_suffix_requires_a_full_drain_before_custody_proof() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("completion-suffix");
    let diagnostic = event(&session, 3, "truncation diagnostic");
    let exit = exit_event(&session, 3, 0);
    supervisor
        .completions
        .insert(session.clone(), vec![diagnostic.clone(), exit.clone()]);
    supervisor
        .queue_response_custody
        .insert((session.clone(), 3), false);

    assert!(supervisor.poll_bounded(0).is_empty());
    assert_eq!(supervisor.completions[&session].len(), 2);
    assert_eq!(supervisor.poll_bounded(1), vec![diagnostic]);
    assert_eq!(supervisor.completions[&session], vec![exit.clone()]);
    assert!(
        !supervisor.drained(&session, 3),
        "a partial completion prefix is not an exhaustion proof"
    );
    assert!(supervisor.poll_bounded(0).is_empty());
    assert_eq!(supervisor.completions[&session].len(), 1);
    assert_eq!(supervisor.poll_bounded(1), vec![exit]);
    assert!(supervisor.completions.is_empty());
    assert!(supervisor.drained(&session, 3));
    assert!(supervisor.poll_bounded(1).is_empty());
}

#[test]
fn bounded_completions_deliver_each_original_once_in_per_session_order() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let first = SessionId::new("first");
    let second = SessionId::new("second");
    let first_originals = vec![
        event(&first, 1, "first-diagnostic"),
        exit_event(&first, 1, 0),
    ];
    let second_originals = vec![
        event(&second, 1, "second-diagnostic"),
        exit_event(&second, 1, 9),
        event(&second, 1, "second-after"),
    ];
    supervisor
        .completions
        .insert(first.clone(), first_originals.clone());
    supervisor
        .completions
        .insert(second.clone(), second_originals.clone());

    let mut delivered = Vec::new();
    for _ in 0..8 {
        let batch = supervisor.poll_bounded(1);
        assert!(batch.len() <= 1);
        if batch.is_empty() {
            break;
        }
        delivered.extend(batch);
    }
    assert!(supervisor.completions.is_empty());
    assert_eq!(delivered.len(), 5, "no completion is duplicated or lost");

    let first_delivered: Vec<_> = delivered
        .iter()
        .filter(|event| event.session_id == first)
        .cloned()
        .collect();
    let second_delivered: Vec<_> = delivered
        .iter()
        .filter(|event| event.session_id == second)
        .cloned()
        .collect();
    assert_eq!(first_delivered, first_originals);
    assert_eq!(second_delivered, second_originals);
    for original in first_originals.iter().chain(second_originals.iter()) {
        assert_eq!(
            delivered.iter().filter(|event| *event == original).count(),
            1,
            "every original appears exactly once"
        );
    }
}

#[test]
fn exact_quota_before_empty_receive_does_not_advance_custody_proof() {
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 4);
    assert!(supervisor.reserve(&session, 1));
    let mut requests = Vec::new();
    for index in 0..3 {
        let request = supervisor
            .send_command(
                &session,
                json!({"type":"prompt","message":format!("old-{index}")}),
            )
            .unwrap();
        commands.recv_timeout(Duration::from_secs(1)).unwrap();
        requests.push(request);
    }
    let removed = supervisor.runtimes.remove(&session).unwrap();
    drop(removed);
    assert!(!supervisor.drained(&session, 1));

    let stale = event(&session, 2, "unprotected-old-generation");
    let responses: Vec<_> = requests
        .iter()
        .map(|request| response_event(&session, 1, request))
        .collect();
    supervisor.event_tx.try_send(stale).unwrap();
    for response in &responses {
        supervisor.event_tx.try_send(response.clone()).unwrap();
    }

    assert!(
        supervisor.poll_bounded(1).is_empty(),
        "an unprotected old-generation record stays rejected"
    );
    assert!(!supervisor.drained(&session, 1));
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(supervisor.poll_bounded(1), vec![response.clone()]);
        assert!(
            !supervisor.drained(&session, 1),
            "exact quota exhaustion at response {index} is not an empty proof"
        );
    }
    for request in &requests {
        assert_eq!(supervisor.pending_command(&session, request), None);
    }
    assert!(supervisor.poll_bounded(1).is_empty());
    assert!(
        supervisor.drained(&session, 1),
        "the next call observes the actually empty queue"
    );

    agent_protocol::QueueCustody::release(&mut supervisor, &session, 1);
    assert!(!supervisor.drained(&session, 1));
}

#[test]
fn input_quota_exhaustion_retains_live_records_and_pending_completions() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let first = event(&session, 1, "queued-0");
    let second = event(&session, 1, "queued-1");
    let completion = exit_event(&session, 1, 3);
    supervisor.event_tx.try_send(first.clone()).unwrap();
    supervisor.event_tx.try_send(second.clone()).unwrap();
    supervisor
        .completions
        .insert(session.clone(), vec![completion.clone()]);
    let runtime = supervisor.runtimes.get_mut(&session).unwrap();
    runtime.worker.reaped.store(true, Ordering::Release);
    assert!(runtime.worker.finished_without_consuming());
    assert!(runtime.worker.io_finished());

    assert_eq!(supervisor.poll_bounded(1), vec![first]);
    assert!(
        supervisor.runtimes.contains_key(&session),
        "a finished live runtime must not retire before the queue is proven empty"
    );
    assert_eq!(supervisor.completions[&session], vec![completion.clone()]);

    assert_eq!(
        supervisor.poll_bounded(1),
        vec![second],
        "the unexamined live record keeps its generation and is not made stale"
    );
    assert!(supervisor.runtimes.contains_key(&session));
    assert_eq!(supervisor.completions[&session], vec![completion.clone()]);

    assert_eq!(supervisor.poll_bounded(1), vec![completion]);
    assert!(!supervisor.runtimes.contains_key(&session));
    assert!(supervisor.completions.is_empty());
}

#[test]
fn unlimited_poll_keeps_legacy_receive_then_completion_order() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let live = event(&session, 1, "live");
    let diagnostic = event(&session, 1, "completion-diagnostic");
    let exit = exit_event(&session, 1, 0);
    supervisor.event_tx.try_send(live.clone()).unwrap();
    supervisor
        .completions
        .insert(session, vec![diagnostic.clone(), exit.clone()]);
    assert_eq!(supervisor.poll(), vec![live, diagnostic, exit]);
}

#[test]
fn status_reports_stale_only_and_exact_quota_batches_as_not_drained() {
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 2);
    let request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"status"}))
        .unwrap();
    commands.recv_timeout(Duration::from_secs(1)).unwrap();
    let valid = response_event(&session, 1, &request);
    supervisor
        .event_tx
        .try_send(event(&session, 2, "stale"))
        .unwrap();
    supervisor.event_tx.try_send(valid.clone()).unwrap();

    let (empty, drained) = supervisor.poll_bounded_with_status(1);
    assert!(empty.is_empty());
    assert!(!drained, "a stale-only allowance is not exhaustion proof");
    let (delivered, drained) = supervisor.poll_bounded_with_status(1);
    assert_eq!(delivered, vec![valid.clone()]);
    assert!(
        !drained,
        "an exact-quota call that ends at the queue tail is not proof"
    );
    let (empty, drained) = supervisor.poll_bounded_with_status(1);
    assert!(empty.is_empty());
    assert!(drained, "the next call observes the actually empty queue");
}

#[test]
fn status_zero_is_strict_and_completion_suffix_requires_full_exhaustion() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("status-completions");
    let diagnostic = event(&session, 3, "diagnostic");
    let exit = exit_event(&session, 3, 0);
    supervisor
        .completions
        .insert(session.clone(), vec![diagnostic.clone(), exit.clone()]);

    let (empty, drained) = supervisor.poll_bounded_with_status(0);
    assert!(empty.is_empty());
    assert!(!drained);
    assert_eq!(supervisor.completions[&session].len(), 2);

    let (prefix, drained) = supervisor.poll_bounded_with_status(1);
    assert_eq!(prefix, vec![diagnostic]);
    assert!(
        !drained,
        "a completion suffix remains even though the receiver was empty"
    );
    let (completion, drained) = supervisor.poll_bounded_with_status(1);
    assert_eq!(completion, vec![exit]);
    assert!(drained, "the full retained completion output was drained");
}

#[test]
fn status_rejects_proof_when_the_final_reap_joins_a_generation() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("joined-at-final-reap");
    let (mut handle, _commands) = channel_runtime(7, 1);
    handle.worker.reaped.store(true, Ordering::Release);
    handle.worker.report = Some(ExitReport::Exited { code: Some(0) });
    supervisor.runtimes.insert(session.clone(), handle);

    let batch = supervisor.poll_accounted_raw(1, 64);
    assert_eq!(
        batch.events.len(),
        1,
        "the newly joined generation's exit delivered"
    );
    assert!(matches!(
        batch.events[0].kind,
        RuntimeEventKind::Exited { .. }
    ));
    assert!(
        !batch.drained,
        "a generation joined by the final reap may have queued a record late"
    );
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "late reaping alone is no byte refusal"
    );
    assert!(supervisor.stopping.is_empty());

    let batch = supervisor.poll_accounted_raw(1, 64);
    assert!(batch.events.is_empty());
    assert!(batch.drained, "only a later empty call observes exhaustion");
    assert_eq!(batch.examined_records, 0);
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(batch.refused_head_source_bytes, None);
}

#[test]
fn confirm_native_start_refuses_at_the_deferred_byte_allowance_until_an_exact_pop_reopens_it() {
    let cap = DEFERRED_EVENT_BYTES;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    let prefix_a = event(&session, 1, "deferred-prefix-a");
    let prefix_b = event(&session, 1, "deferred-prefix-b");
    supervisor.defer_runtime_event(prefix_a.clone(), cap - 8);
    supervisor.defer_runtime_event(prefix_b.clone(), 4);
    assert_eq!(supervisor.deferred_event_bytes, cap - 4);

    let first = event(&session, 1, "receiver-first");
    let second = event(&session, 1, "receiver-second");
    supervisor
        .event_tx
        .queue
        .try_send(first.clone(), 4)
        .unwrap();
    supervisor
        .event_tx
        .queue
        .try_send(second.clone(), 1)
        .unwrap();
    assert_eq!(supervisor.event_rx.queued_bytes(), 5);

    let error = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Pi native identity handshake deferred byte capacity exceeded"
    );
    let command = commands.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(command["type"], "get_state");
    assert_eq!(
        supervisor.deferred_event_bytes, cap,
        "the admission moved the first receiver event with its original charge"
    );
    assert_eq!(
        deferred(&supervisor),
        vec![prefix_a.clone(), prefix_b.clone(), first.clone()]
    );
    assert_eq!(deferred_charges(&supervisor), vec![cap - 8, 4, 4]);
    assert_eq!(
        supervisor
            .event_rx
            .recv_timeout_if(Duration::ZERO, |event, bytes| {
                assert_eq!(event, &second);
                assert_eq!(bytes, 1);
                false
            }),
        Ok(None),
        "the refused head is untouched"
    );
    assert_eq!(supervisor.event_rx.queued_bytes(), 1);

    let error = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Pi native identity handshake deferred byte capacity exceeded"
    );
    assert!(matches!(
        commands.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    assert_eq!(supervisor.deferred_event_bytes, cap);
    assert_eq!(supervisor.deferred_events.len(), 3);

    assert!(supervisor.poll_bounded(0).is_empty());
    assert_eq!(supervisor.deferred_events.len(), 3);
    assert_eq!(supervisor.deferred_event_bytes, cap);
    assert_eq!(supervisor.event_rx.queued_bytes(), 1);

    assert_eq!(supervisor.poll_bounded(1), vec![prefix_a.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 8);
    assert_eq!(supervisor.poll_bounded(1), vec![prefix_b.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 4);
    assert_eq!(supervisor.poll_bounded(1), vec![first.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 0);
    assert_eq!(supervisor.poll_bounded(1), vec![second.clone()]);
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);

    let reopened = event(&session, 1, "reopened");
    supervisor.defer_runtime_event(reopened.clone(), cap - 8);
    assert_eq!(
        supervisor.pop_deferred_runtime_event(),
        Some((reopened, cap - 8))
    );
    assert_eq!(
        supervisor.deferred_event_bytes, 0,
        "the pop released exactly its original charge"
    );
    let refill = event(&session, 1, "refill");
    supervisor.defer_runtime_event(refill.clone(), cap);
    assert_eq!(supervisor.deferred_event_bytes, cap);
    assert_eq!(supervisor.pop_deferred_runtime_event(), Some((refill, cap)));
    assert_eq!(supervisor.deferred_event_bytes, 0);
}

#[test]
fn matching_identity_reply_is_admitted_beyond_the_deferred_byte_allowance() {
    let cap = DEFERRED_EVENT_BYTES;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    let resolved = std::env::temp_dir().join("native.jsonl");
    let prefix = event(&session, 1, "deferred-prefix");
    supervisor.defer_runtime_event(prefix.clone(), cap - 4);
    let unrelated = event(&session, 1, "unrelated-before-reply");
    supervisor
        .event_tx
        .queue
        .try_send(unrelated.clone(), 4)
        .unwrap();
    supervisor
        .pending
        .insert((session.clone(), "held".into()), "prompt".into());

    // The emitted request id is only known once the command leaves, so a
    // responder rendezvous answers that command on the same receiver.
    let queue = Arc::clone(&supervisor.event_tx.queue);
    let reply_session = session.clone();
    let reply_path = resolved.clone();
    let responder = std::thread::spawn(move || {
        let command = commands.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(command["type"], "get_state");
        let request = command["id"].as_str().expect("the command carries an id");
        let reply = get_state_event(&reply_session, 1, request, "native-identity", &reply_path);
        queue
            .try_send(reply, 1024)
            .expect("the receiver budget admits the matching reply");
    });

    let native = supervisor.confirm_native_start(&session, 1, None).unwrap();
    responder.join().unwrap();

    assert_eq!(native.session_id, SessionId::new("native-identity"));
    assert_eq!(
        native.locator,
        agent_protocol::NativeSessionRef::file(resolved.clone())
    );
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        0,
        "the matching reply was consumed instead of parked"
    );
    assert_eq!(
        supervisor.deferred_event_bytes, cap,
        "the unrelated head kept its original charge"
    );
    assert_eq!(
        deferred(&supervisor),
        vec![prefix.clone(), unrelated.clone()]
    );
    assert_eq!(deferred_charges(&supervisor), vec![cap - 4, 4]);
    assert_eq!(
        supervisor.pending.len(),
        1,
        "only the correlated request was cleaned up"
    );
    assert!(
        supervisor
            .pending
            .contains_key(&(session.clone(), "held".into()))
    );

    assert_eq!(supervisor.poll_bounded(1), vec![prefix.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 4);
    assert_eq!(supervisor.poll_bounded(1), vec![unrelated.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 0);
    assert!(supervisor.poll_bounded(1).is_empty());
}

#[test]
fn a_mismatched_identity_reply_gets_no_deferred_byte_exemption() {
    let cap = DEFERRED_EVENT_BYTES;
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 1);
    let prefix = event(&session, 1, "deferred-prefix");
    supervisor.defer_runtime_event(prefix.clone(), cap - 4);
    let unrelated = event(&session, 1, "unrelated-before-mismatch");
    supervisor
        .event_tx
        .queue
        .try_send(unrelated.clone(), 4)
        .unwrap();
    let mismatched = get_state_event(
        &session,
        1,
        "not-the-emitted-request",
        "native-identity",
        &std::env::temp_dir().join("native.jsonl"),
    );
    supervisor
        .event_tx
        .queue
        .try_send(mismatched.clone(), 1)
        .unwrap();

    let error = supervisor
        .confirm_native_start(&session, 1, None)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Pi native identity handshake deferred byte capacity exceeded"
    );
    let command = commands.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(command["type"], "get_state");
    assert!(matches!(
        commands.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    assert_eq!(supervisor.deferred_event_bytes, cap);
    assert_eq!(deferred(&supervisor), vec![prefix, unrelated]);
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        1,
        "the mismatched reply keeps its source charge"
    );
    assert_eq!(
        supervisor
            .event_rx
            .recv_timeout_if(Duration::ZERO, |event, bytes| {
                assert_eq!(event, &mismatched);
                assert_eq!(bytes, 1);
                false
            }),
        Ok(None)
    );
    assert_eq!(
        supervisor.pending.len(),
        1,
        "a capacity error leaves the pending request in place"
    );
    assert_eq!(
        supervisor.pending.values().next().map(String::as_str),
        Some("get_state")
    );
}

#[test]
fn zero_count_or_byte_budget_is_a_strict_no_op_with_queued_originals() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let parked = event(&session, 1, "parked");
    let first = event(&session, 1, "queued-first");
    let second = event(&session, 1, "queued-second");
    supervisor.defer_runtime_event(parked.clone(), 2);
    supervisor
        .event_tx
        .queue
        .try_send(first.clone(), 3)
        .unwrap();
    supervisor
        .event_tx
        .queue
        .try_send(second.clone(), 5)
        .unwrap();
    let deferred_bytes_before = supervisor.deferred_event_bytes;

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(0, 64);
    assert!(events.is_empty());
    assert!(!drained);
    assert_eq!(bytes, 0);
    let batch = supervisor.poll_accounted_raw(0, 64);
    assert!(batch.events.is_empty());
    assert!(!batch.drained);
    assert_eq!(batch.examined_records, 0);
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "an inert zero count is not a byte refusal"
    );
    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(4, 0);
    assert!(events.is_empty());
    assert!(!drained);
    assert_eq!(bytes, 0);
    let batch = supervisor.poll_accounted_raw(4, 0);
    assert!(batch.events.is_empty());
    assert!(!batch.drained);
    assert_eq!(batch.examined_records, 0);
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "an inert zero byte allowance inspects no head"
    );
    assert_eq!(supervisor.deferred_events.len(), 1);
    assert_eq!(supervisor.deferred_event_bytes, deferred_bytes_before);
    assert_eq!(supervisor.event_rx.queued_bytes(), 8);

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(4, 10);
    assert_eq!(events, vec![parked, first, second]);
    assert_eq!(bytes, 10, "the reported charge is the producers' original");
    assert!(
        !drained,
        "an exact byte allowance ending at the tail is not proof"
    );
    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(1, 1);
    assert!(events.is_empty());
    assert!(drained);
    assert_eq!(bytes, 0);
}

#[test]
fn exact_byte_depletion_at_the_tail_is_not_an_empty_observation() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let first = event(&session, 1, "first");
    let second = event(&session, 1, "second");
    supervisor
        .event_tx
        .queue
        .try_send(first.clone(), 4)
        .unwrap();
    supervisor
        .event_tx
        .queue
        .try_send(second.clone(), 6)
        .unwrap();

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 4);
    assert_eq!(events, vec![first]);
    assert!(!drained);
    assert_eq!(bytes, 4);
    assert_eq!(supervisor.event_rx.queued_bytes(), 6);

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 6);
    assert_eq!(events, vec![second]);
    assert!(
        !drained,
        "an exact final byte batch is not proof the receiver is empty"
    );
    assert_eq!(bytes, 6);
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 1);
    assert!(events.is_empty());
    assert!(drained);
    assert_eq!(bytes, 0);
}

#[test]
fn receiver_head_byte_refusal_preserves_bytes_and_pending_then_a_larger_budget_drains() {
    let (mut supervisor, session, commands) = supervisor_with_runtime(1, 2);
    let request = supervisor
        .send_command(&session, json!({"type":"prompt","message":"held"}))
        .unwrap();
    commands.recv_timeout(Duration::from_secs(1)).unwrap();
    let response = response_event(&session, 1, &request);
    supervisor
        .event_tx
        .queue
        .try_send(response.clone(), 12)
        .unwrap();
    let pending_before = supervisor.pending.clone();

    let batch = supervisor.poll_accounted_raw(4, 11);
    assert!(batch.events.is_empty());
    assert!(!batch.drained);
    assert_eq!(batch.examined_records, 0, "a refused head is not examined");
    assert_eq!(
        batch.examined_source_bytes, 0,
        "a refused head is not examined"
    );
    assert_eq!(batch.refused_head_source_bytes, Some(12));
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        12,
        "the refused head keeps its charge"
    );
    assert_eq!(supervisor.pending, pending_before);
    assert_eq!(
        supervisor.pending_command(&session, &request),
        Some("prompt")
    );

    let batch = supervisor.poll_accounted_raw(4, 12);
    assert_eq!(batch.events, vec![response]);
    assert!(!batch.drained);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 12);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "positive delivery at the exact byte quota is no refusal"
    );
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);
    assert_eq!(supervisor.pending_command(&session, &request), None);

    let batch = supervisor.poll_accounted_raw(4, 12);
    assert!(batch.events.is_empty());
    assert!(batch.drained, "an actual empty receive is exhaustion proof");
    assert_eq!(batch.examined_records, 0);
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(batch.refused_head_source_bytes, None);
}

#[test]
fn partial_progress_reports_the_refused_head_charge_not_the_deficit() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let first = event(&session, 1, "first");
    let second = event(&session, 1, "second");
    supervisor
        .event_tx
        .queue
        .try_send(first.clone(), 4)
        .unwrap();
    supervisor
        .event_tx
        .queue
        .try_send(second.clone(), 6)
        .unwrap();

    let batch = supervisor.poll_accounted_raw(8, 9);
    assert_eq!(batch.events, vec![first]);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 4);
    assert_eq!(
        batch.refused_head_source_bytes,
        Some(6),
        "the witness is the refused head's charge, not the 1-byte deficit"
    );
    assert!(!batch.drained);
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        6,
        "the original next head stays retained"
    );

    let batch = supervisor.poll_accounted_raw(8, 6);
    assert_eq!(batch.events, vec![second]);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, 6);
    assert_eq!(batch.refused_head_source_bytes, None);
    assert!(!batch.drained);
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);
}

#[test]
fn refused_deferred_head_stops_before_the_receiver_can_be_bypassed() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let parked = event(&session, 1, "parked-large");
    let receiver = event(&session, 1, "receiver-small");
    supervisor.defer_runtime_event(parked.clone(), 9);
    supervisor
        .event_tx
        .queue
        .try_send(receiver.clone(), 1)
        .unwrap();

    let batch = supervisor.poll_accounted_raw(4, 8);
    assert!(batch.events.is_empty());
    assert!(!batch.drained);
    assert_eq!(batch.examined_records, 0);
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(batch.refused_head_source_bytes, Some(9));
    assert_eq!(deferred(&supervisor), vec![parked.clone()]);
    assert_eq!(supervisor.deferred_event_bytes, 9);
    assert_eq!(
        supervisor.event_rx.queued_bytes(),
        1,
        "the receiver head is not examined past a refused deferred front"
    );

    let batch = supervisor.poll_accounted_raw(4, 10);
    assert_eq!(batch.events, vec![parked, receiver]);
    assert_eq!(batch.examined_records, 2);
    assert_eq!(batch.examined_source_bytes, 10);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "restoring the deferred charge is no refusal"
    );
    assert!(
        !batch.drained,
        "restoring the deferred charge does not prove the receiver empty"
    );
    assert_eq!(supervisor.deferred_event_bytes, 0);
    assert_eq!(supervisor.event_rx.queued_bytes(), 0);
}

#[test]
fn stale_head_charge_is_examined_before_generation_filtering() {
    let (mut supervisor, session, _commands) = supervisor_with_runtime(1, 2);
    let stale = event(&session, 9, "stale");
    let live = event(&session, 1, "live");
    supervisor.event_tx.queue.try_send(stale, 7).unwrap();
    supervisor.event_tx.queue.try_send(live.clone(), 3).unwrap();

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 7);
    assert!(
        events.is_empty(),
        "the stale head is rejected after charging"
    );
    assert!(!drained);
    assert_eq!(bytes, 7, "the stale input spent its producer's charge");
    assert_eq!(supervisor.event_rx.queued_bytes(), 3);

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 3);
    assert_eq!(events, vec![live]);
    assert!(!drained);
    assert_eq!(bytes, 3);

    let (events, drained, bytes) = supervisor.poll_bounded_with_bytes(8, 1);
    assert!(events.is_empty());
    assert!(drained);
    assert_eq!(bytes, 0);
}

#[test]
fn completion_diagnostic_byte_refusal_keeps_the_exit_suffix_and_status_semantics() {
    let mut supervisor = RuntimeSupervisor::new("pi");
    let session = SessionId::new("completion-bytes");
    let diagnostic = event(&session, 3, "diagnostic");
    let exit = exit_event(&session, 3, 0);
    let charge = diagnostic.diagnostic_bytes();
    supervisor
        .completions
        .insert(session.clone(), vec![diagnostic.clone(), exit.clone()]);
    supervisor
        .queue_response_custody
        .insert((session.clone(), 3), false);

    let batch = supervisor.poll_accounted_raw(4, charge - 1);
    assert!(batch.events.is_empty());
    assert!(
        !batch.drained,
        "a refused completion withholds the exhaustion proof"
    );
    assert_eq!(
        batch.examined_records, 0,
        "the refused completion is not examined"
    );
    assert_eq!(batch.examined_source_bytes, 0);
    assert_eq!(batch.refused_head_source_bytes, Some(charge));
    assert_eq!(
        supervisor.completions[&session],
        vec![diagnostic.clone(), exit.clone()],
        "the diagnostic and its per-session suffix stay in place"
    );
    assert!(!supervisor.drained(&session, 3));

    let batch = supervisor.poll_accounted_raw(4, charge);
    assert_eq!(batch.events, vec![diagnostic]);
    assert_eq!(batch.examined_records, 1);
    assert_eq!(batch.examined_source_bytes, charge);
    assert_eq!(
        batch.refused_head_source_bytes, None,
        "exact depletion with a suffix is no byte refusal"
    );
    assert!(
        !batch.drained,
        "the exit suffix remains even at an exact completion byte allowance"
    );
    assert_eq!(supervisor.completions[&session], vec![exit.clone()]);
    assert!(!supervisor.drained(&session, 3));

    let batch = supervisor.poll_accounted_raw(4, 1);
    assert_eq!(
        batch.events,
        vec![exit],
        "the retained suffix keeps its order"
    );
    assert_eq!(batch.examined_records, 1);
    assert_eq!(
        batch.examined_source_bytes, 0,
        "an exit notice retains no diagnostic bytes"
    );
    assert_eq!(batch.refused_head_source_bytes, None);
    assert!(batch.drained);
    assert!(supervisor.completions.is_empty());
    assert!(supervisor.drained(&session, 3));
}

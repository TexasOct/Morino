//! Deterministic P3 prompt delivery state, duplicate suppression & queue recovery tests.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use morino_agent_protocol::{
    AgentCapabilities, AgentEnvelope, AgentEvent, AgentIdentity, AgentKey, AgentLaunchRequest,
    AgentObservation, AgentProfile, AgentResponse, Capability, ClearedQueue, ResponsePayload,
    SessionOperation, SessionRecoverySupport,
};
use morino_api::{CommandResult, ErrorCode, commands::PromptMode, identity::SessionKey};
use morino_domain::session::queue::{QueuePauseReason, QueueState};
use morino_pi::process::RuntimeEventKind;

use super::*;

struct P3RecoverableProfile;
impl AgentProfile for P3RecoverableProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("p3-recoverable"),
            display_name: "P3 Recoverable".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::StreamingDeltas)
            .with(Capability::QueueFollowUp)
            .with(Capability::QueueControl)
            .with(Capability::QueueResume)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: true,
            live_reattach: false,
        }
    }
}

fn harness_p3() -> Harness {
    harness_with_agent_policy(None, None, None, None, Arc::new(P3RecoverableProfile))
}

fn enter_pending_exit(h: &mut Harness, key: &SessionKey, generation: u64) {
    let rt_arc = h.worker.state.services.runtime.test_runtime();
    rt_arc.lock().unwrap().running.remove(&key.session);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Exited { code: Some(7) },
    });
}

#[test]
fn p3_unsent_prompt_survives_g1_crash_and_dispatches_once_on_g2_recovery() {
    let mut h = harness_p3();
    let key = open_and_attach(&mut h, "p3-unsent-crash");
    let g1 = h.worker.attached_generation(&key).unwrap();
    let img = image_a_payload("iVBORw0KGgo=");

    // Put G1 into physical exit (before Exited routes), then submit an unsent prompt
    // with text + image: it must wait for G1 drain -> recover onto G2 -> dispatch once.
    enter_pending_exit(&mut h, &key, g1);

    let prompt = h
        .backend
        .command(Command::PromptWithImages {
            session: key.clone(),
            text: "  preserved payload  ".into(),
            images: vec![img.clone()],
            mode: PromptMode::Prompt,
            client_message_id: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));

    for _ in 0..10 {
        h.run_jobs();
        h.worker.inner.pump();
        if matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(_)) {
            break;
        }
    }

    let g2 = match prompt.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) => {
            assert!(receipt.lease.generation > g1);
            receipt.lease.generation
        }
        other => panic!("unsent prompt must recover and deliver once on G2, got {other:?}"),
    };
    let sent_prompts: Vec<_> = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
        .map(|(_, _, cmd)| {
            (
                cmd["message"].as_str().unwrap_or_default().to_owned(),
                cmd["images"].as_array().map_or(0, Vec::len),
            )
        })
        .collect();
    assert_eq!(
        sent_prompts,
        vec![
            ("first prompt".to_owned(), 0),
            ("preserved payload".to_owned(), 1),
        ],
        "preserved unsent prompt must dispatch exactly once onto G2 with text & image"
    );
    assert_eq!(h.worker.attached_generation(&key), Some(g2));
}

#[test]
fn p3_delivered_prompt_is_never_auto_resent_after_crash_and_recovery() {
    let mut h = harness_p3();
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::from_millis(2); 3]);
    let key = open_and_attach(&mut h, "p3-no-replay-delivered");
    let g1 = h.worker.attached_generation(&key).unwrap();

    // Deliver a prompt on G1 and observe its Delivered receipt BEFORE G1 crashes.
    let delivered = admit_test_prompt(&mut h, &key, "do side effect once");
    h.worker.inner.run_once();
    h.worker.inner.pump();
    assert!(matches!(
        delivered.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    let sent_before: usize = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
        .count();
    assert_eq!(sent_before, 2);

    // G1 crashes while working -> auto-recovers onto G2.
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    enter_pending_exit(&mut h, &key, g1);
    for _ in 0..8 {
        let _ = h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        h.worker.inner.pump();
        if h.worker.attached_generation(&key).is_none() {
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(5));
    h.worker.inner.pump();
    h.settle_start(&key.session);
    let g2 = h.worker.attached_generation(&key).expect("recovered G2");
    assert!(g2 > g1);

    // Count of prompt dispatches must NOT increase when G2 attaches!
    let sent_after: usize = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
        .count();
    assert_eq!(
        sent_after, sent_before,
        "already-delivered prompt must never be automatically resent across recovery"
    );
}

#[test]
fn p3_unsent_prompt_replaced_by_another_live_generation_is_rejected_as_stale() {
    let mut h = harness_p3();
    let key = open_and_attach(&mut h, "p3-replaced-reject");
    let g1 = h.worker.attached_generation(&key).unwrap();

    // Hold FakeRuntime mutex so the prompt is admitted and stays buffered in G1.
    let prompt = {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        let _guard = rt_arc.lock().unwrap();
        let handle = admit_test_prompt(&mut h, &key, "must reject on real replacement");
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        handle
    };

    // Genuine replacement by a newer live generation G2 != G1:
    // G1's bound unsent prompt must be rejected with StaleGeneration, never migrated.
    {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        let mut rt = rt_arc.lock().unwrap();
        let mut req = AgentLaunchRequest::new(key.session.clone(), &h.project_root);
        req.storage_root = Some(h.worker.state.services.runtime.session_root().to_path_buf());
        let g2 = rt.start(req).unwrap().generation;
        assert!(g2 > g1);
        let _ = h
            .worker
            .state
            .services
            .runtime
            .attach_started_runtime(&key.session, g2);
    }
    h.worker.inner.advance_prompts(Instant::now());
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration
    ));
}

#[test]
fn p3_queue_disconnect_retains_explicit_recovery_and_survives_second_crash_without_auto_replay() {
    let mut h = harness_p3();

    // Case 1: ClearQueue interrupted by disconnect reports NotRunning and rejects late G1 reply.
    let clear_key = open_and_attach(&mut h, "p3-queue-clear-crash");
    let lease_clear = h
        .worker
        .state
        .services
        .runtime
        .lease(&clear_key.session)
        .unwrap();
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: clear_key.session.clone(),
        generation: lease_clear.generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::QueueStateChanged(QueueState::new(Some(QueuePauseReason::Stopped))),
    });
    h.drain_runtime();

    let clear = h
        .backend
        .command(Command::ClearQueue {
            lease: lease_clear.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(clear.try_poll().unwrap(), RequestPoll::Pending));
    let clear_receipt = h.issued("clear_queue");

    enter_pending_exit(&mut h, &clear_key, lease_clear.generation);
    h.drain_runtime();
    assert_eq!(h.worker.attached_generation(&clear_key), None);
    let receipt = queue_receipt(&clear);
    assert_eq!(
        receipt.clear.as_ref().unwrap_err().code,
        ErrorCode::NotRunning,
        "ClearQueue interrupted by crash must report NotRunning without fabricating success"
    );

    // Late G1 ClearQueue response after detachment is ignored without mutating state.
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: clear_key.session.clone(),
        generation: lease_clear.generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some(clear_receipt),
            command: Some(SessionOperation::ClearQueue),
            success: true,
            error: None,
            payload: ResponsePayload::ClearedQueue(ClearedQueue {
                steering: vec!["stale".into()],
                follow_up: vec![],
            }),
            selection_metadata: None,
            output: None,
        })),
    });
    h.drain_runtime();
    assert_eq!(h.worker.attached_generation(&clear_key), None);

    // Case 2: Queued follow-up item across disconnect & G2 recovery never auto-replays,
    // ignores stale G1 control receipts, and survives a second G2 crash cleanly.
    let key = open_and_attach(&mut h, "p3-queue-recovery-no-replay");
    let lease_g1 = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let queued = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "queued item one".into(),
            mode: PromptMode::FollowUp,
        })
        .unwrap();
    h.worker.inner.run_once();
    h.worker.inner.pump();
    assert!(matches!(
        queued.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));

    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation: lease_g1.generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::QueueStateChanged(QueueState::new(Some(QueuePauseReason::Stopped))),
    });
    h.drain_runtime();

    enter_pending_exit(&mut h, &key, lease_g1.generation);
    h.drain_runtime();
    assert_eq!(h.worker.attached_generation(&key), None);

    let recover = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.settle_start(&key.session);
    h.worker.inner.pump();
    let g2 = match recover.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) => lease.generation,
        other => panic!("expected G2 attachment, got {other:?}"),
    };
    assert!(g2 > lease_g1.generation);

    // Push a stale ClearQueue response carrying G1 generation: ignored cleanly!
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: key.session.clone(),
        generation: lease_g1.generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Response(Box::new(AgentResponse {
            id: Some("stale-clear-id".into()),
            command: Some(SessionOperation::ClearQueue),
            success: true,
            error: None,
            payload: ResponsePayload::ClearedQueue(ClearedQueue {
                steering: vec!["stale".into()],
                follow_up: vec![],
            }),
            selection_metadata: None,
            output: None,
        })),
    });
    h.drain_runtime();

    let prompts_on_g2 = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
        .count();
    assert_eq!(
        prompts_on_g2, 2,
        "only original prompt + G1 queued prompt, zero auto-replay on G2"
    );

    // G2 itself can crash without corrupting service state.
    enter_pending_exit(&mut h, &key, g2);
    h.drain_runtime();
    assert_eq!(h.worker.attached_generation(&key), None);
}

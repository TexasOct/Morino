//! Deterministic P4 multi-session isolation, 100x exit/recovery stress & fault-injection suite.

use std::{sync::Arc, time::Duration};

use octarium_agent_protocol::{
    AgentCapabilities, AgentEnvelope, AgentEvent, AgentIdentity, AgentKey, AgentObservation,
    AgentProfile, Capability, SessionRecoverySupport,
};
use octarium_api::{CommandResult, ErrorCode};
use octarium_domain::session::{event::SessionEvent, message::MessageDelta};

use super::*;

fn push_text_delta(h: &Harness, session: &SessionId, generation: u64, text: &str) {
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Session(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text {
                index: 0,
                delta: text.to_owned(),
            },
        }),
    });
}

struct P4RecoverableProfile;
impl AgentProfile for P4RecoverableProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("p4-recoverable"),
            display_name: "P4 Recoverable".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::StreamingDeltas)
            .with(Capability::QueueFollowUp)
            .with(Capability::QueueControl)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
            .with(Capability::OfflineModelCatalog)
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: true,
            live_reattach: false,
        }
    }
}

fn harness_p4() -> Harness {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(P4RecoverableProfile));
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::ZERO; 3]);
    h
}

fn trigger_crash(h: &mut Harness, key: &octarium_api::identity::SessionKey, generation: u64) {
    {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        rt_arc.lock().unwrap().running.remove(&key.session);
    }
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(7) },
    });
}

fn drain_until_detached(h: &mut Harness, key: &octarium_api::identity::SessionKey) {
    for _ in 0..10 {
        let _ = h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        h.worker.inner.pump();
        if h.worker.attached_generation(key).is_none() {
            return;
        }
    }
    panic!("session {:?} did not detach cleanly", key.session);
}

#[test]
fn p4_multi_session_isolation_crash_slow_start_stale_cancel_and_high_output() {
    let mut h = harness_p4();
    let key_a = open_and_attach(&mut h, "p4-isolation-a");
    let key_b = open_and_attach(&mut h, "p4-isolation-b");
    let gen_a1 = h.worker.attached_generation(&key_a).unwrap();
    let gen_b1 = h.worker.attached_generation(&key_b).unwrap();
    let lease_a1 = h
        .worker
        .state
        .services
        .runtime
        .lease(&key_a.session)
        .unwrap();

    // 1. Session A bursts high output; Session B still admits and delivers promptly.
    for idx in 0..40 {
        push_text_delta(&h, &key_a.session, gen_a1, &format!("burst-{idx} "));
    }
    let b_prompt = admit_test_prompt(&mut h, &key_b, "b remains responsive");
    h.worker.inner.run_once();
    h.worker.inner.pump();
    assert!(matches!(
        b_prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) if receipt.lease.generation == gen_b1
    ));

    // 2. Session A crashes and enters recovery (slow start held pending) while A receives StopWork.
    trigger_crash(&mut h, &key_a, gen_a1);
    drain_until_detached(&mut h, &key_a);
    let ensure_a = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key_a.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(ensure_a.try_poll().unwrap(), RequestPoll::Pending));

    // Stale StopWork targeting A's dead G1 during A's slow G2 startup: fails cleanly, never touches B!
    let stale_stop_a = h
        .backend
        .command(Command::StopWork {
            lease: lease_a1.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.worker.inner.pump();
    assert!(matches!(
        stale_stop_a.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::NotRunning
    ));
    assert_eq!(h.worker.attached_generation(&key_b), Some(gen_b1));

    // Settle A onto G2: B's generation and message count remain untouched.
    h.settle_start(&key_a.session);
    h.worker.inner.pump();
    let gen_a2 = match ensure_a.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) => lease.generation,
        other => panic!("expected A G2 attach, got {other:?}"),
    };
    assert!(gen_a2 > gen_a1);
    assert_eq!(
        h.worker.attached_generation(&key_b),
        Some(gen_b1),
        "Session A recovery must never alter Session B generation"
    );

    let b_prompts = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key_b.session && cmd["type"] == "prompt")
        .count();
    assert_eq!(
        b_prompts, 2,
        "Session B only ran its initial prompt + b remains responsive"
    );
}

#[test]
fn p4_exit_timing_race_100x_regression_loop() {
    let mut h = harness_p4();
    let mut leaked_stale_generation = 0usize;
    let mut hung_requests = 0usize;
    let mut verified_cycles = 0usize;

    for i in 0..100 {
        let name = format!("p4-exit-race-{i}");
        let key = open_and_attach(&mut h, &name);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();

        // Physical exit before Exited routing (T1..T4 window).
        trigger_crash(&mut h, &key, lease.generation);

        match i % 3 {
            0 => {
                // Interleave StopWork with physical-exit window.
                let stop = h.backend.command(Command::StopWork { lease }).unwrap();
                h.worker.inner.run_once();
                for _ in 0..10 {
                    h.run_jobs();
                    h.worker.inner.pump();
                    if matches!(stop.try_poll().unwrap(), RequestPoll::Ready(_)) {
                        break;
                    }
                }
                match stop.try_poll().unwrap() {
                    RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration => {
                        leaked_stale_generation += 1;
                    }
                    RequestPoll::Ready(Err(_)) | RequestPoll::Ready(Ok(_)) => {}
                    RequestPoll::Pending => hung_requests += 1,
                }
            }
            1 => {
                // Interleave PrepareSessionClose with physical-exit window.
                let prep = h
                    .backend
                    .command(Command::PrepareSessionClose {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                for _ in 0..10 {
                    h.run_jobs();
                    h.worker.inner.pump();
                    if matches!(prep.try_poll().unwrap(), RequestPoll::Ready(_)) {
                        break;
                    }
                }
                match prep.try_poll().unwrap() {
                    RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
                        token, ..
                    })) => {
                        let commit = h
                            .backend
                            .command(Command::CommitSessionClose { token })
                            .unwrap();
                        h.worker.inner.run_once();
                        h.worker.inner.pump();
                        if !matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Ok(_))) {
                            hung_requests += 1;
                        }
                    }
                    RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration => {
                        leaked_stale_generation += 1;
                    }
                    RequestPoll::Pending => hung_requests += 1,
                    _ => {}
                }
            }
            _ => {
                // Interleave unsent Prompt during physical-exit window -> recovers & delivers once.
                let prompt = admit_test_prompt(&mut h, &key, &format!("race-prompt-{i}"));
                for _ in 0..12 {
                    h.run_jobs();
                    h.worker.inner.pump();
                    if matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(_)) {
                        break;
                    }
                }
                match prompt.try_poll().unwrap() {
                    RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) => {
                        assert!(receipt.lease.generation > lease.generation);
                        trigger_crash(&mut h, &key, receipt.lease.generation);
                        drain_until_detached(&mut h, &key);
                    }
                    RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration => {
                        leaked_stale_generation += 1;
                    }
                    RequestPoll::Pending => hung_requests += 1,
                    _ => {}
                }
            }
        }
        verified_cycles += 1;
    }

    assert_eq!(verified_cycles, 100);
    assert_eq!(
        leaked_stale_generation, 0,
        "100x exit race must never leak StaleGeneration"
    );
    assert_eq!(
        hung_requests, 0,
        "100x exit race must have zero hung requests"
    );
}

#[test]
fn p4_start_stop_crash_recovery_100x_loop() {
    let mut h = harness_p4();
    let key = open_and_attach(&mut h, "p4-100x-lifecycle");
    let native_id = h
        .worker
        .state
        .services
        .runtime
        .native_session_id(&key.session)
        .cloned()
        .expect("initial native id");
    let mut expected_prompts = 1usize; // "first prompt" from open_and_attach
    let mut reaps = 0usize;
    let mut hung = 0usize;
    let mut prev_gen = h.worker.attached_generation(&key).unwrap();

    for cycle in 0..100 {
        let p = admit_test_prompt(&mut h, &key, &format!("cycle-msg-{cycle}"));
        h.worker.inner.run_once();
        h.worker.inner.pump();
        match p.try_poll().unwrap() {
            RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) => {
                assert_eq!(receipt.lease.generation, prev_gen);
                expected_prompts += 1;
            }
            other => panic!("cycle {cycle} prompt failed: {other:?}"),
        }

        // Crash current generation and drain cleanly.
        trigger_crash(&mut h, &key, prev_gen);
        drain_until_detached(&mut h, &key);
        reaps += 1;

        // Recover explicitly via EnsureSessionRuntime.
        let rec = h
            .backend
            .command(Command::EnsureSessionRuntime {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.settle_start(&key.session);
        h.worker.inner.pump();
        match rec.try_poll().unwrap() {
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) => {
                assert!(lease.generation > prev_gen);
                prev_gen = lease.generation;
                h.settle_attached_settings(&key);
            }
            _ => hung += 1,
        }
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .native_session_id(&key.session)
                .cloned(),
            Some(native_id.clone()),
            "native session identity drifted at cycle {cycle}"
        );
    }

    let actual_starts = h
        .trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|(s, _, cmd)| s == &key.session && cmd["type"] == "prompt")
        .count();
    assert_eq!(reaps, 100);
    assert_eq!(hung, 0);
    assert_eq!(
        actual_starts, expected_prompts,
        "every prompt across 100 crash/recovery cycles dispatched exactly once"
    );
    assert!(prev_gen >= 101);
}

#[test]
fn p4_concurrent_sessions_fault_injection_bounded_metrics() {
    let mut h = harness_p4();
    let mut keys = Vec::new();
    for i in 0..4 {
        keys.push(open_and_attach(&mut h, &format!("p4-fault-{i}")));
    }

    let mut prompt_dispatches = 0usize;
    let mut reaps = 0usize;
    let mut max_backlog = 0usize;

    for round in 0..10 {
        for (idx, key) in keys.iter().enumerate() {
            let Some(gen_now) = h.worker.attached_generation(key) else {
                continue;
            };
            // Inject burst text delta + stale prior-gen response + real prompt.
            push_text_delta(&h, &key.session, gen_now, &format!("r{round}-s{idx} "));
            if gen_now > 1 {
                // Inject late out-of-order Exited from previous generation: must be ignored!
                h.trace.lock().unwrap().events.push(RuntimeEvent {
                    observation: AgentObservation::synthetic(),
                    session_id: key.session.clone(),
                    generation: gen_now - 1,
                    kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(9) },
                });
            }
            let prompt = admit_test_prompt(&mut h, key, &format!("round-{round}-session-{idx}"));
            h.worker.inner.run_once();
            h.worker.inner.pump();
            max_backlog = max_backlog.max(h.worker.state.services.runtime.queued_events());
            assert!(matches!(
                prompt.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
            ));
            prompt_dispatches += 1;

            // Alternate backpressure/disconnect fault on one session per round, then recover.
            if (round + idx) % 3 == 0 {
                h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
                    session_id: key.session.clone(),
                    generation: gen_now,
                    observation: AgentObservation::synthetic(),
                    kind: octarium_agent_protocol::AgentEvent::Diagnostic(
                        octarium_agent_protocol::AgentDiagnostic::Advisory {
                            code: "acp_backpressure_exceeded".into(),
                            detail: "injected backpressure fault".into(),
                        },
                    ),
                });
                trigger_crash(&mut h, key, gen_now);
                drain_until_detached(&mut h, key);
                reaps += 1;

                let rec = h
                    .backend
                    .command(Command::EnsureSessionRuntime {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                h.settle_start(&key.session);
                h.worker.inner.pump();
                assert!(matches!(
                    rec.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease }))
                        if lease.generation > gen_now
                ));
                h.settle_attached_settings(key);
            }
        }
    }

    assert_eq!(prompt_dispatches, 40);
    assert!(reaps > 0);
    assert!(
        max_backlog < 512,
        "event backlog stayed bounded: {max_backlog}"
    );
    for (idx, key) in keys.iter().enumerate() {
        let count = h
            .trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|(s, _, cmd)| {
                s == &key.session
                    && cmd["type"] == "prompt"
                    && cmd["message"]
                        .as_str()
                        .is_some_and(|m| m.starts_with("round-"))
            })
            .count();
        assert_eq!(
            count, 10,
            "session {idx} must have exactly 10 round prompts with 0 duplicates"
        );
        // Cleanly stop active generation to verify zero residual handles.
        let gen_now = h.worker.attached_generation(key).unwrap();
        trigger_crash(&mut h, key, gen_now);
        drain_until_detached(&mut h, key);
        assert_eq!(h.worker.attached_generation(key), None);
    }
}

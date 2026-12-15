//! Deterministic P2 generic session recovery, single-flight & cross-generation tests.

use std::{sync::Arc, time::Duration};

use octarium_agent_protocol::{
    AgentCapabilities, AgentIdentity, AgentKey, AgentProfile, Capability, ExitReason,
    SessionOperation, SessionRecoverySupport, response::CommandInventory,
};
use octarium_api::{CommandResult, ErrorCode};
use octarium_domain::session::{
    activity::ActivityState,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
    permission::{PermissionDecision, PermissionRequest},
};

use super::*;
use crate::sessions::service::ConnectionLifecycle;

struct RecoverableProfile;
impl AgentProfile for RecoverableProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("recoverable-fixture"),
            display_name: "Recoverable Fixture".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::StreamingDeltas)
            .with(Capability::Approvals)
            .with(Capability::QueueFollowUp)
            .with(Capability::QueueControl)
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

struct NonRecoverableProfile;
impl AgentProfile for NonRecoverableProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("ephemeral-fixture"),
            display_name: "Ephemeral Fixture".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::StreamingDeltas)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport::none()
    }
}

fn harness_recoverable() -> Harness {
    let h = harness_with_agent_policy(None, None, None, None, Arc::new(RecoverableProfile));
    h
}

fn crash_generation(h: &mut Harness, key: &octarium_api::identity::SessionKey, generation: u64) {
    {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        let mut rt = rt_arc.lock().unwrap();
        rt.running.remove(&key.session);
    }
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(7) },
    });
    for _ in 0..8 {
        let _ = h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        h.worker.inner.pump();
        if h.worker.attached_generation(key).is_none() {
            return;
        }
    }
    panic!("generation {generation} did not detach cleanly on crash");
}

#[test]
fn p2_concurrent_recovery_requests_share_single_start_and_preserve_native_id() {
    let mut h = harness_recoverable();
    let key = open_and_attach(&mut h, "p2-concurrent-recovery");
    let g1 = h.worker.attached_generation(&key).unwrap();
    let native_before = h
        .worker
        .state
        .services
        .runtime
        .native_session_id(&key.session)
        .cloned()
        .expect("native id bound on G1");

    crash_generation(&mut h, &key, g1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);

    let r1 = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    let r2 = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(r1.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(r2.try_poll().unwrap(), RequestPoll::Pending));

    h.settle_start(&key.session);
    h.worker.inner.pump();
    assert_eq!(
        h.trace.lock().unwrap().start_calls,
        2,
        "concurrent recovery intents must share one start worker"
    );

    let g2 = h.worker.attached_generation(&key).unwrap();
    assert!(g2 > g1);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .native_session_id(&key.session)
            .cloned(),
        Some(native_before),
        "native session identity must be preserved across recovery"
    );
    for req in [r1, r2] {
        assert!(matches!(
            req.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) if lease.generation == g2
        ));
    }
}

#[test]
fn p2_active_crash_auto_recovers_and_stops_after_three_failures_until_manual_retry() {
    let mut h = harness_recoverable();
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::from_millis(2); 3]);
    let key = open_and_attach(&mut h, "p2-auto-recovery-budget");
    let g1 = h.worker.attached_generation(&key).unwrap();

    // Mark active turn work on G1 and crash -> auto-recovery brings up G2.
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    crash_generation(&mut h, &key, g1);
    assert!(matches!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session),
        Ok(ConnectionLifecycle::Recovering { .. })
    ));

    std::thread::sleep(Duration::from_millis(5));
    h.worker.inner.pump();
    h.settle_start(&key.session);
    let g2 = h.worker.attached_generation(&key).expect("recovered G2");
    assert!(g2 > g1);

    // Finish a turn cleanly on G2 -> resets budget to 0.
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, false);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session)
            .unwrap(),
        ConnectionLifecycle::Ready(g2)
    );

    // Inject persistent transport_closed startup failure on attempts 1..=3.
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        let mut rt = rt_arc.lock().unwrap();
        rt.start_error = Some("transient transport closed".into());
        rt.start_error_reason = Some("transport_closed");
    }
    let starts_before = h.trace.lock().unwrap().start_calls;
    crash_generation(&mut h, &key, g2);

    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(5));
        h.worker.inner.pump();
        h.run_jobs();
        h.worker.inner.pump();
    }
    let starts_after_exhaust = h.trace.lock().unwrap().start_calls;
    assert_eq!(
        starts_after_exhaust - starts_before,
        3,
        "auto-recovery must attempt at most 3 retries"
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .next_recovery_deadline()
            .is_none(),
        "exhausted recovery must clear pending auto-retry deadlines"
    );
    assert!(matches!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session),
        Ok(ConnectionLifecycle::Failed(ExitReason::TransportClosed))
    ));

    // Additional idle ticks never spawn a 4th automatic retry.
    std::thread::sleep(Duration::from_millis(10));
    h.worker.inner.pump();
    h.run_jobs();
    assert_eq!(h.trace.lock().unwrap().start_calls, starts_after_exhaust);

    // Explicit manual EnsureSessionRuntime resets budget and attaches G3.
    {
        let rt_arc = h.worker.state.services.runtime.test_runtime();
        let mut rt = rt_arc.lock().unwrap();
        rt.start_error = None;
        rt.start_error_reason = None;
    }
    let manual = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.settle_start(&key.session);
    h.worker.inner.pump();
    let g3 = match manual.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) => lease.generation,
        other => panic!("manual recovery failed: {other:?}"),
    };
    assert!(g3 > g2);
}

#[test]
fn p2_idle_background_crash_recovers_on_demand_without_spawning_background_loops() {
    let mut h = harness_recoverable();
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::from_millis(2); 3]);
    let key = open_and_attach(&mut h, "p2-idle-crash");
    let g1 = h.worker.attached_generation(&key).unwrap();
    let prompt_id = h.issued("prompt");
    h.reply(&key, g1, &prompt_id, true, None);
    h.trace
        .lock()
        .unwrap()
        .neutral_events
        .push(octarium_agent_protocol::AgentEnvelope {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: g1,
            kind: octarium_agent_protocol::AgentEvent::Session(
                octarium_domain::session::event::SessionEvent::AgentSettled,
            ),
        });
    h.drain_runtime();
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, false);
    let starts_before = h.trace.lock().unwrap().start_calls;

    crash_generation(&mut h, &key, g1);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session)
            .unwrap(),
        ConnectionLifecycle::Disconnected(ExitReason::ProcessExited)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .next_recovery_deadline()
            .is_none()
    );
    std::thread::sleep(Duration::from_millis(10));
    h.worker.inner.pump();
    h.run_jobs();
    assert_eq!(
        h.trace.lock().unwrap().start_calls,
        starts_before,
        "idle background session must recover on demand rather than auto-looping"
    );

    let prompt = admit_test_prompt(&mut h, &key, "recover on demand");
    h.settle_start(&key.session);
    h.worker.inner.pump();
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) if receipt.lease.generation > g1
    ));
}

#[test]
fn p2_explicit_close_cancels_scheduled_and_inflight_recovery() {
    let mut h = harness_recoverable();
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::from_millis(2); 3]);
    let key = open_and_attach(&mut h, "p2-close-cancels-recovery");
    let g1 = h.worker.attached_generation(&key).unwrap();
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    crash_generation(&mut h, &key, g1);

    // Move recovery into in-flight worker job BEFORE running the job.
    std::thread::sleep(Duration::from_millis(5));
    h.worker.inner.pump();
    assert!(h.worker.state.services.runtime.is_starting(&key.session));

    let prep = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let token = match prep.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) => token,
        other => panic!("expected SessionClosePrepared during recovery, got {other:?}"),
    };
    let commit = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));

    // Late start completion must never re-install a closed session's runtime.
    h.run_jobs();
    h.worker.inner.pump();
    h.run_jobs();
    h.worker.inner.pump();
    assert_eq!(h.worker.attached_generation(&key), None);
    assert!(!h.worker.is_session_open(&key));
}

#[test]
fn p2_recovery_deduplicates_full_history_and_rejects_old_generation_authority() {
    let mut h = harness_recoverable();
    let key = open_and_attach(&mut h, "p2-dedup-isolation");
    let g1_lease = h
        .worker
        .state
        .services
        .runtime
        .lease(&key.session)
        .expect("G1 lease");
    let g1 = g1_lease.generation;

    // G1 emits live EntryAppended messages (in G1's scope) and a pending permission + queue item.
    h.trace.lock().unwrap().neutral_events.extend([
        octarium_agent_protocol::AgentEnvelope {
            session_id: key.session.clone(),
            generation: g1,
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            kind: octarium_agent_protocol::AgentEvent::Response(Box::new(
                octarium_agent_protocol::AgentResponse {
                    id: Some("g1-cmd".into()),
                    command: Some(SessionOperation::DiscoverCommands),
                    success: true,
                    error: None,
                    payload: octarium_agent_protocol::ResponsePayload::Commands(Ok(
                        CommandInventory {
                            revision: Some(1),
                            ..Default::default()
                        },
                    )),
                    selection_metadata: None,
                    output: None,
                },
            )),
        },
        octarium_agent_protocol::AgentEnvelope {
            session_id: key.session.clone(),
            generation: g1,
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            kind: octarium_agent_protocol::AgentEvent::Session(
                octarium_domain::session::event::SessionEvent::EntryAppended {
                    entry: SessionEntry {
                        meta: EntryMeta::new(
                            Some("acp-g1:u1".into()),
                            None,
                            None,
                            serde_json::json!({}),
                        ),
                        kind: SessionEntryKind::Message({
                            let mut m = NormalizedMessage::new(
                                MessageRole::User,
                                vec![ContentBlock::Text("hello".into())],
                                serde_json::json!({"g":1,"role":"user"}),
                            );
                            m.state = Some(ActivityState::Succeeded);
                            m
                        }),
                    },
                },
            ),
        },
        octarium_agent_protocol::AgentEnvelope {
            session_id: key.session.clone(),
            generation: g1,
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            kind: octarium_agent_protocol::AgentEvent::PermissionRequested(PermissionRequest::new(
                "perm-g1".into(),
                "bash".into(),
                "Run".into(),
                Vec::new(),
            )),
        },
    ]);
    h.drain_runtime();
    assert_eq!(
        h.worker
            .state
            .sessions
            .sessions
            .get(&key.session)
            .unwrap()
            .conversation()
            .timeline
            .iter()
            .filter(|item| matches!(item, crate::domain::TimelineItem::HistoryMessage(_)))
            .count(),
        1
    );

    crash_generation(&mut h, &key, g1);

    // Recover onto G2.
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
        other => panic!("expected G2 recovery, got {other:?}"),
    };
    assert!(g2 > g1);

    // G1 permission decision and G1 lease release are rejected on G2.
    let _permission_interest = h.backend.permission_consumer(&key.workspace).unwrap();
    let stale_perm = h
        .backend
        .command(Command::DecidePermission {
            lease: g1_lease.clone(),
            request: "perm-g1".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    let stale_release = h
        .backend
        .command(Command::ReleaseSession { lease: g1_lease })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        stale_perm.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration
    ));
    assert!(matches!(
        stale_release.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::StaleGeneration
    ));

    // Apply G2's Full replayed history batch with canonical replay scope IDs: must NOT duplicate!
    let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
    let mut replay_user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello".into())],
        serde_json::json!({"g":2,"role":"user"}),
    );
    replay_user.source_entry_id = Some("acp-history:u1".into());
    resource.conversation_mut().apply_history_batch(
        HistoryBatch {
            entries: vec![SessionEntry {
                meta: EntryMeta::new(
                    Some("acp-history:u1".into()),
                    None,
                    None,
                    serde_json::json!({}),
                ),
                kind: SessionEntryKind::Message(replay_user),
            }],
            leaf_id: Some("acp-history:u1".into()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        crate::domain::HistoryApplyMode::Full,
    );
    let history_msgs: Vec<_> = resource
        .conversation()
        .timeline
        .iter()
        .filter(|item| matches!(item, crate::domain::TimelineItem::HistoryMessage(_)))
        .collect();
    assert_eq!(
        history_msgs.len(),
        1,
        "Full replay after G1 crash must replace G1 provisional entry without duplicating: {history_msgs:?}"
    );
}

#[test]
fn p2_unsupported_recovery_agent_preserves_history_and_refuses_replacement_start() {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(NonRecoverableProfile));
    let key = open_and_attach(&mut h, "p2-non-recoverable");
    let g1 = h.worker.attached_generation(&key).unwrap();
    let starts_before = h.trace.lock().unwrap().start_calls;

    // Record confirmed history entry in resource before crash.
    {
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        let mut msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("saved answer".into())],
            serde_json::json!({"role":"assistant"}),
        );
        msg.source_entry_id = Some("entry-1".into());
        resource.conversation_mut().apply_history_batch(
            HistoryBatch {
                entries: vec![SessionEntry {
                    meta: EntryMeta::new(Some("entry-1".into()), None, None, serde_json::json!({})),
                    kind: SessionEntryKind::Message(msg),
                }],
                leaf_id: Some("entry-1".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            crate::domain::HistoryApplyMode::Full,
        );
    }

    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    crash_generation(&mut h, &key, g1);

    // No auto-recovery is scheduled.
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .supports_exact_recovery(&key.session)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .next_recovery_deadline()
            .is_none()
    );

    // Manual reconnect refuses cleanly without creating a replacement session, and history remains intact.
    let reconnect = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        reconnect.try_poll().unwrap(),
        RequestPoll::Ready(Err(err)) if err.code == ErrorCode::Unsupported
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, starts_before);
    assert_eq!(
        h.worker
            .state
            .sessions
            .sessions
            .get(&key.session)
            .unwrap()
            .conversation()
            .timeline
            .iter()
            .filter(|item| matches!(item, crate::domain::TimelineItem::HistoryMessage(_)))
            .count(),
        1
    );
}

struct ResumeNoReplayProfile;
impl AgentProfile for ResumeNoReplayProfile {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("resume-no-replay-fixture"),
            display_name: "Resume Without Replay Fixture".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::StreamingDeltas)
            .with(Capability::ModelSwitch)
            .with(Capability::ThinkingLevels)
    }
    fn recovery_support(&self) -> SessionRecoverySupport {
        SessionRecoverySupport {
            exact_native_load: true,
            history_replay: false,
            live_reattach: false,
        }
    }
}

#[test]
fn p2_resume_without_history_replay_preserves_confirmed_local_history() {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(ResumeNoReplayProfile));
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .negotiated_recovery = Some(SessionRecoverySupport {
        exact_native_load: true,
        history_replay: false,
        live_reattach: false,
    });
    h.worker
        .state
        .services
        .runtime
        .set_recovery_backoff([Duration::ZERO; 3]);
    let key = open_and_attach(&mut h, "resume-no-replay");
    let g1 = h.worker.attached_generation(&key).unwrap();

    // Seed confirmed local history before crash.
    {
        let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
        let mut msg = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("confirmed local reply".into())],
            serde_json::json!({"role":"assistant"}),
        );
        msg.source_entry_id = Some("local-entry-1".into());
        resource.conversation_mut().apply_history_batch(
            HistoryBatch {
                entries: vec![SessionEntry {
                    meta: EntryMeta::new(
                        Some("local-entry-1".into()),
                        None,
                        None,
                        serde_json::json!({}),
                    ),
                    kind: SessionEntryKind::Message(msg),
                }],
                leaf_id: Some("local-entry-1".into()),
                usage: None,
                hooks: Vec::new(),
                hook_retention: None,
            },
            crate::domain::HistoryApplyMode::Full,
        );
    }

    h.worker
        .state
        .services
        .runtime
        .set_active_work(&key.session, true);
    crash_generation(&mut h, &key, g1);

    std::thread::sleep(Duration::from_millis(5));
    h.worker.inner.pump();
    h.settle_start(&key.session);
    let g2 = h.worker.attached_generation(&key).expect("recovered G2");
    assert!(g2 > g1);

    // Respond with an empty ReadHistory batch simulating ACP session/resume (no replay).
    let state = h.issued("get_state");
    h.reply(&key, g2, &state, true, Some(effective_state(&key, "low")));
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        g2,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off","low","high"]})),
    );
    let history = h.issued("get_entries");
    h.reply(
        &key,
        g2,
        &history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );

    let resource = h.worker.state.sessions.sessions.get(&key.session).unwrap();
    assert!(resource.settings.synchronized);
    assert_eq!(
        resource
            .conversation()
            .timeline
            .iter()
            .filter(|item| matches!(item, crate::domain::TimelineItem::HistoryMessage(_)))
            .count(),
        1,
        "confirmed local history must not be wiped when session/resume omits replay"
    );
}

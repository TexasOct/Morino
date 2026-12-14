//! B5-37-A: actual settings ownership must retire unsent prompt observers.
use octarium_api::CommandResult;

use super::*;
use crate::pi::process::RuntimeEventKind;

mod empty_bootstrap;
mod observations;
mod queue_sources;
mod stderr;

#[test]
fn real_settings_uncertainty_refuses_new_and_buffered_unsent_prompts_without_delivery() {
    // Exercise both a diagnostic-bearing failed RPC and malformed state.
    for (unknown, malformed) in [(false, false), (false, true), (true, false)] {
        for buffered in [false, true] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "prompt-settings-ownership");
            let generation = h.worker.attached_generation(&key).unwrap();
            let before = h.command_count("prompt");
            let setter = h.thinking_setter(&key);
            let record = if unknown {
                RuntimeEventKind::Exited { code: Some(1) }
            } else {
                h.reply(&key, generation, &setter, true, None);
                let read = h.issued("get_state");
                RuntimeEventKind::Record(crate::pi::protocol::decode_record(serde_json::json!({
                    "type":"response", "id":read, "success":malformed,
                    "data": {},
                    "error":"real post-setter synchronization failed"
                })))
            };
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation,
                kind: record,
            });
            let runtime = h.worker.state.services.runtime.test_runtime();
            let prompt = if buffered {
                // Capture the actual producer batch, then admit an unsent
                // prompt under real transport contention before projecting it.
                h.worker.state.services.runtime.request_poll();
                h.run_jobs();
                let guard = runtime.lock().unwrap();
                let prompt = admit_test_prompt(&mut h, &key, "exact unsent\n");
                assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
                if unknown {
                    // The real poll has consumed Exited, while its Backend
                    // projection (and original settings outcome) is still held.
                    assert_eq!(guard.status(&key.session), RuntimeStatus::NotRunning);
                } else {
                    assert!(
                        matches!(guard.status(&key.session), RuntimeStatus::Running { generation: current } if current == generation)
                    );
                }
                drop(guard);
                // The vulnerable pump runs with a sendable transport.
                h.worker.inner.pump();
                prompt
            } else {
                h.drain_runtime();
                admit_test_prompt(&mut h, &key, "exact unsent\n")
            };
            h.drain_runtime();
            let failure = h.settings_snapshot(&key).failure.unwrap();
            assert_eq!(
                failure.code,
                if unknown {
                    ErrorCode::UnknownOutcome
                } else {
                    ErrorCode::SynchronizationFailed
                }
            );
            match prompt.try_poll().unwrap() {
                RequestPoll::Ready(Err(error)) if unknown && buffered => {
                    assert_eq!(error.code, ErrorCode::StaleGeneration);
                }
                RequestPoll::Ready(Err(error)) => {
                    assert_eq!(
                        error.code,
                        ErrorCode::Busy,
                        "unknown={unknown}, buffered={buffered}: {error:?}"
                    );
                    assert!(error.detail.contains("Refresh or retry"));
                }
                other => panic!("uncertain unsent original must terminate: {other:?}"),
            }
            assert_eq!(h.worker.deferred_prompt_version(&key), None);
            assert_eq!(h.command_count("prompt"), before);
            let starts = h.trace.lock().unwrap().starts.len();
            h.worker.inner.pump();
            assert_eq!(h.trace.lock().unwrap().starts.len(), starts);
            assert_eq!(h.command_count("prompt"), before);
        }
    }
}

#[test]
fn attached_prompt_terminal_owner_guards_preserve_original_refusals_without_replay() {
    for guard in ["close", "workspace", "replacement"] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "terminal-attached-prompt");
        let before = h.command_count("prompt");
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "kept");
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        // Capture requires the real transport mutex. Release contention before
        // executing preparation, without pumping the retained prompt retry.
        drop(held);
        match guard {
            "close" => {
                let prepare = h
                    .backend
                    .command(Command::PrepareSessionClose {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    prepare.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { .. }))
                ));
            }
            "workspace" => {
                let prepare = h
                    .backend
                    .command(Command::PrepareWorkspaceRelease {
                        workspace: h.workspace.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    prepare.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::Prepared(_)))
                ));
            }
            "replacement" => {
                runtime
                    .lock()
                    .unwrap()
                    .start(octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: key.session.clone(),
                        workspace: h.project_root.to_path_buf(),
                        storage_root: Some(h._dir.path().join("sessions").to_path_buf()),
                        resume: None,
                        selection: RecordedSelection::default(),
                    })
                    .unwrap();
            }
            _ => unreachable!(),
        }
        h.worker.inner.pump();
        let expected = if guard == "replacement" {
            ErrorCode::StaleGeneration
        } else {
            ErrorCode::Rejected
        };
        assert!(
            matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
        assert_eq!(h.command_count("prompt"), before);
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
        assert!(
            matches!(prompt_outcome(&mut h, prompt.id()), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == expected)
        );
    }
}

#[test]
fn synchronizing_is_not_failure_and_accepted_prompt_cannot_be_revoked_or_replayed() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "synchronizing-accepted-prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    assert!(h.settings_snapshot(&key).failure.is_none());
    let before = h.command_count("prompt");
    let accepted = admit_test_prompt(&mut h, &key, "already accepted");
    delivered_test_prompt(&accepted);
    assert_eq!(h.command_count("prompt"), before + 1);
    h.reply(&key, generation, &state, false, None);
    assert_eq!(
        h.settings_snapshot(&key).failure.unwrap().code,
        ErrorCode::SynchronizationFailed
    );
    delivered_test_prompt(&accepted);
    let refused = admit_test_prompt(&mut h, &key, "new unsent");
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        refresh.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let read = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &read,
        true,
        Some(effective_state(&key, "low")),
    );
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off","low"]})),
    );
    let history = h.issued("get_entries");
    h.reply(
        &key,
        generation,
        &history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );
    assert!(h.settings_snapshot(&key).failure.is_none());
    assert_eq!(
        h.command_count("prompt"),
        before + 1,
        "Refresh cannot replay either observer"
    );
    let retry = admit_test_prompt(&mut h, &key, "new unsent");
    assert_ne!(refused.id(), retry.id());
    delivered_test_prompt(&retry);
    assert_eq!(h.command_count("prompt"), before + 2);
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
}

#[test]
fn correlated_foreign_identity_quarantine_cannot_deliver_or_replay_unsent_prompt() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "quarantined-unsent-owner");
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let read = h.issued("get_state");
    let before = h.command_count("prompt");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(crate::pi::protocol::decode_record(serde_json::json!({
            "type":"response", "id":read, "success":true,
            "data":{"sessionId":"foreign-session", "model":{"provider":"p","id":"a"}, "thinkingLevel":"low"}
        }))),
    });
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "quarantined unsent");
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    h.worker.inner.pump();
    assert!(matches!(
        h.worker.state.sessions.sessions[&key.session].runtime_state(),
        crate::domain::RuntimeState::Crashed { .. }
    ));
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .extension_lifecycle_open(&key.session)
    );
    let refused = admit_test_prompt(&mut h, &key, "quarantined new admission");
    assert!(
        matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Stopping)
    );
    assert_eq!(h.command_count("prompt"), before);
    // The actual stop producer stays held; a foreign state projection is not
    // proof that the quarantined process has completed its stop.
    h.worker.inner.advance_prompts(
        std::time::Instant::now()
            + crate::sessions::service::START_TIMEOUT
            + Duration::from_secs(1),
    );
    let terminal = prompt.try_poll().unwrap();
    assert!(
        matches!(&terminal, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded),
        "original quarantined prompt outcome: {terminal:?}"
    );
    drop(guard);
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(h.worker.deferred_prompt_version(&key), None);
    assert!(
        matches!(prompt_outcome(&mut h, prompt.id()), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
}

#[test]
fn preprojection_flush_bypass_is_a_sendable_negative_control_for_the_pump_fence() {
    for bypass in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "sendable-preprojection-control");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let setter = h.thinking_setter(&key);
        h.reply(&key, lease.generation, &setter, true, None);
        let read = h.issued("get_state");
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(crate::pi::protocol::decode_record(serde_json::json!({
                "type":"response", "id":read, "success":false, "error":"captured real sync failure"
            }))),
        });
        h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let before = h.command_count("prompt");
        let original = admit_test_prompt(&mut h, &key, "sendable unsent");
        assert!(matches!(original.try_poll().unwrap(), RequestPoll::Pending));
        assert!(
            matches!(held.status(&key.session), RuntimeStatus::Running { generation } if generation == lease.generation)
        );
        drop(held);
        assert_eq!(
            h.worker.state.services.runtime.lease(&key.session),
            Some(lease.clone())
        );
        if bypass {
            // Deliberate test-only bypass of the Backend pump's projection
            // fence, through an existing crate-local service operation.
            h.worker
                .state
                .services
                .runtime
                .flush_deferred_prompt(&key.session);
            assert_eq!(h.command_count("prompt"), before + 1);
        }
        h.worker.inner.pump();
        assert_eq!(h.command_count("prompt"), before + usize::from(bypass));
        if bypass {
            assert_eq!(delivered_test_prompt(&original).lease, lease);
        } else {
            assert!(
                matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
            );
        }
    }
}

#[test]
fn pending_and_failed_explicit_refresh_keep_original_sync_until_confirmed_success() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "explicit-recovery-owner");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, lease.generation, &setter, true, None);
    let state = h.issued("get_state");
    h.reply(&key, lease.generation, &state, false, None);
    let prior = h.settings_snapshot(&key);
    let refused = admit_test_prompt(&mut h, &key, "unsent original");
    let sends = h.command_count("prompt");
    for fail in [true, false] {
        let refresh = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Refresh,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            refresh.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        let pending = h.settings_snapshot(&key);
        assert_eq!(
            pending.failure.as_ref().map(|f| (&f.code, &f.detail)),
            prior.failure.as_ref().map(|f| (&f.code, &f.detail))
        );
        assert_eq!(pending.confirmed_lease, prior.confirmed_lease);
        assert_eq!(pending.confirmed, prior.confirmed);
        assert_eq!(
            h.worker.state.services.runtime.lease(&key.session),
            Some(lease.clone())
        );
        let attempt = admit_test_prompt(&mut h, &key, "new request during held recovery");
        assert!(
            matches!(attempt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        assert_eq!(h.command_count("prompt"), sends);
        let read = h.issued("get_state");
        if fail {
            h.reply(&key, lease.generation, &read, false, None);
            let failed = h.settings_snapshot(&key);
            assert_eq!(
                failed.failure.as_ref().map(|f| (&f.code, &f.detail)),
                prior.failure.as_ref().map(|f| (&f.code, &f.detail))
            );
        } else {
            h.reply(
                &key,
                lease.generation,
                &read,
                true,
                Some(effective_state(&key, "low")),
            );
            let levels = h.issued("get_available_thinking_levels");
            h.reply(
                &key,
                lease.generation,
                &levels,
                true,
                Some(serde_json::json!({"levels":["off","low"]})),
            );
            // Settings recovery completes independently of history.
            assert!(
                !h.worker
                    .state
                    .services
                    .runtime
                    .history_pending(&key.session)
            );
            assert!(h.settings_snapshot(&key).failure.is_none());
        }
        assert!(
            matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        assert_eq!(h.command_count("prompt"), sends);
    }
    let fresh = admit_test_prompt(&mut h, &key, "unsent original");
    assert_ne!(refused.id(), fresh.id());
    assert_eq!(delivered_test_prompt(&fresh).lease, lease);
    assert_eq!(h.command_count("prompt"), sends + 1);
}

#[test]
fn real_changed_history_source_precedes_overlapping_settings_uncertainty() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "source-before-settings");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, lease.generation, &setter, true, None);
    let state = h.issued("get_state");
    let history = h
        .worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(
                serde_json::json!({"type":"get_entries"}),
            )
            .unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    for raw in [
        serde_json::json!({"type":"response","id":history,"success":true,"data":{"entries":[{"type":"message","id":"advanced","parentId":null,"message":{"role":"user","content":"new authoritative source"}}],"leafId":"advanced"}}),
        serde_json::json!({"type":"response","id":state,"success":false,"error":"overlapping Sync"}),
    ] {
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(crate::pi::protocol::decode_record(raw)),
        });
    }
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let original = admit_test_prompt(&mut h, &key, "captured source intent");
    let sends = h.command_count("prompt");
    assert!(matches!(original.try_poll().unwrap(), RequestPoll::Pending));
    drop(held);
    h.worker.inner.pump();
    assert!(
        matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
    );
    assert_eq!(
        h.settings_snapshot(&key).failure.unwrap().code,
        ErrorCode::SynchronizationFailed
    );
    assert_eq!(
        h.worker.state.services.runtime.lease(&key.session),
        Some(lease)
    );
    assert_eq!(h.command_count("prompt"), sends);
}

#[test]
fn real_unknown_outcome_survives_pending_and_failed_catalog_recovery() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "unknown-explicit-catalog-recovery");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let _setter = h.thinking_setter(&key);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Exited { code: Some(1) },
    });
    h.drain_runtime();
    let prior = h.settings_snapshot(&key).failure.unwrap();
    assert_eq!(prior.code, ErrorCode::UnknownOutcome);
    let original = admit_test_prompt(&mut h, &key, "unknown original");
    let sends = h.command_count("prompt");
    for fail in [true, false] {
        h.worker.state.services.offline_reader = if fail {
            Arc::new(|_| Err("actual recovery catalog failure".into()))
        } else {
            Arc::new(|_| Ok(local_catalog("a")))
        };
        let refresh = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Retry,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
        let pending = h.settings_snapshot(&key).failure.unwrap();
        assert_eq!(
            (&pending.code, &pending.detail),
            (&prior.code, &prior.detail)
        );
        let attempt = admit_test_prompt(&mut h, &key, "during recovery");
        assert!(
            matches!(attempt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        h.run_jobs();
        h.worker.inner.pump();
        if fail {
            assert!(
                matches!(refresh.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::ReadFailed)
            );
            let failed = h.settings_snapshot(&key).failure.unwrap();
            assert_eq!((&failed.code, &failed.detail), (&prior.code, &prior.detail));
        } else {
            assert!(matches!(
                refresh.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            assert!(h.settings_snapshot(&key).failure.is_none());
        }
        assert_eq!(h.command_count("prompt"), sends);
        assert!(
            matches!(original.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
    }
    let retry = admit_test_prompt(&mut h, &key, "unknown original");
    assert_ne!(retry.id(), original.id());
    h.settle_start(&key.session);
    assert_ne!(delivered_test_prompt(&retry).lease, lease);
    assert_eq!(h.command_count("prompt"), sends + 1);
}

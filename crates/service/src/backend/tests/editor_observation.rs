use std::{num::NonZeroUsize, panic::AssertUnwindSafe};

use octarium_agent_protocol::AgentObservation;
use octarium_api::{CommandResult, SubscriptionPoll, commands::PromptMode, events::BackendEvent};
use octarium_pi::{self as pi, process::RuntimeEventKind, protocol::DecodedRecord};
use serde_json::Value;

use super::*;

#[test]
fn editor_observation_exact_empty_identical_and_tolerant_codec_share_public_projection() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-codec");
    let initial = public_snapshot(&mut h, &key);
    assert!(initial.editor_text.is_none());
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let mut previous = 0;
    for text in [" \t exact é 🦀\n", " \t exact é 🦀\n", ""] {
        editor_arrival(&mut h, &key, text);
        let snapshot = projection_equivalence(&mut h, &key, &observation.subscription);
        let editor = snapshot.editor_text.unwrap();
        assert_eq!(editor.lease, lease);
        assert_eq!(editor.text, text);
        assert_eq!(editor.version.get(), previous + 1);
        previous = editor.version.get();
        assert_eq!(snapshot.revision, initial.revision);
        assert_eq!(
            format!("{:?}", snapshot.transcript),
            format!("{:?}", initial.transcript)
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .drafts()
                .prompt,
            text
        );
    }
    for raw in [
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text"}),
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":null}),
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":[]}),
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":123}),
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":false}),
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":{}}),
    ] {
        let DecodedRecord::Event(decoded) = pi::protocol::decode_record(raw.clone()) else {
            panic!("known event");
        };
        assert!(
            matches!(*decoded, pi::protocol::PiEvent::ExtensionEditorText { ref text, raw: ref retained } if text.is_empty() && *retained == raw)
        );
        editor_event(&mut h, &key, lease.generation, raw);
        let snapshot = projection_equivalence(&mut h, &key, &observation.subscription);
        let editor = snapshot.editor_text.unwrap();
        assert_eq!(editor.text, "");
        assert_eq!(editor.version.get(), previous + 1);
        previous += 1;
        assert_eq!(snapshot.revision, initial.revision);
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
    assert!(h.trace.lock().unwrap().extension_responses.is_empty());
}

#[test]
fn editor_observation_reads_overflow_and_unrelated_events_preserve_real_owners() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-read");
    editor_arrival(&mut h, &key, "retained");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let queue = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(queue.try_poll().unwrap(), RequestPoll::Pending));
    let queue_deadline = h.worker.state.queue.queue_controls[&key.session].deadline;
    let dialog = routed_extension(&mut h, &key, "independent", "confirm", Some(60_000));
    let before = public_snapshot(&mut h, &key);
    let sequence = h.worker.state.interaction.editor_text.sequence();
    let sends = h.trace.lock().unwrap().commands.clone();
    let starts = h.trace.lock().unwrap().start_calls;
    let jobs = h.jobs.lock().unwrap().len();
    let slow = h.backend.snapshot_subscribe(vec![], None).unwrap();
    for _ in 0..3 {
        let query = h
            .backend
            .query(Query::Session {
                session: key.clone(),
            })
            .unwrap();
        let request = query.id().clone();
        h.worker.inner.run_once();
        assert!(
            matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) if format!("{snapshot:?}") == format!("{before:?}"))
        );
        assert_eq!(request.service, h.backend.identity());
        assert_eq!(
            format!(
                "{:?}",
                h.backend
                    .snapshot_subscribe(vec![], None)
                    .unwrap()
                    .snapshot
                    .sessions[0]
            ),
            format!("{before:?}")
        );
        assert!(matches!(queue.try_poll().unwrap(), RequestPoll::Pending));
    }
    for _ in 0..257 {
        h.worker.publish_session(&key.session).unwrap();
    }
    assert!(matches!(
        slow.subscription.try_poll().unwrap(),
        SubscriptionPoll::ResyncRequired { .. }
    ));
    drop(slow);
    let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert_eq!(
        format!("{:?}", fresh.snapshot.sessions[0]),
        format!("{before:?}")
    );
    assert_eq!(h.worker.state.interaction.editor_text.sequence(), sequence);
    assert_eq!(
        h.worker.state.queue.queue_controls[&key.session].deadline,
        queue_deadline
    );
    assert_eq!(
        fresh.snapshot.sessions[0]
            .conversation
            .pending_extension_deadline,
        before.conversation.pending_extension_deadline
    );
    assert_eq!(
        fresh.snapshot.sessions[0].extension_request_version,
        Some(dialog)
    );
    assert_eq!(h.trace.lock().unwrap().commands, sends);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(h.jobs.lock().unwrap().len(), jobs);
    editor_event(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"extension_ui_request","method":"setStatus","key":"other","text":"unrelated"}),
    );
    assert_eq!(
        public_snapshot(&mut h, &key).editor_text,
        before.editor_text
    );
    assert!(matches!(queue.try_poll().unwrap(), RequestPoll::Pending));
}

#[test]
fn editor_observation_refused_routes_and_direct_reducer_never_allocate_or_publish() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-route");
    editor_arrival(&mut h, &key, "valid");
    let before = public_snapshot(&mut h, &key);
    let sequence = h.worker.state.interaction.editor_text.sequence();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let generation = before.generation.unwrap();
    for (owner, generation) in [
        (key.clone(), generation + 1),
        (h.session_key("foreign"), generation),
    ] {
        editor_event(
            &mut h,
            &owner,
            generation,
            serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"refused"}),
        );
    }
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .apply_session_event(
            (pi::protocol::PiEvent::ExtensionEditorText {
                text: "legacy-only".into(),
                raw: Value::Null,
            })
            .into(),
        );
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &key)),
        format!("{before:?}")
    );
    assert_eq!(h.worker.state.interaction.editor_text.sequence(), sequence);
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "legacy-only"
    );
}

#[test]
fn editor_observation_successful_preparations_cancel_and_multiple_owners_do_not_resurrect() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "editor-prepare");
        editor_arrival(&mut h, &key, "before prepare");
        let old = public_snapshot(&mut h, &key).editor_text.unwrap();
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let mut tokens = Vec::new();
        for _ in 0..2 {
            let command = if workspace {
                Command::PrepareWorkspaceRelease {
                    workspace: h.workspace.clone(),
                }
            } else {
                Command::PrepareSessionClose {
                    session: key.clone(),
                }
            };
            let handle = h.backend.command(command).unwrap();
            h.worker.inner.run_once();
            let RequestPoll::Ready(Ok(result)) = handle.try_poll().unwrap() else {
                panic!("successful preparation");
            };
            tokens.push(match result {
                CommandResult::Prepared(preparation) => preparation.token,
                CommandResult::SessionClosePrepared { token, .. } => token,
                _ => panic!("preparation token"),
            });
        }
        assert!(
            projection_equivalence(&mut h, &key, &observation.subscription)
                .editor_text
                .is_none()
        );
        for token in tokens {
            editor_arrival(&mut h, &key, "prepared refusal");
            assert!(public_snapshot(&mut h, &key).editor_text.is_none());
            assert_eq!(
                h.worker.state.interaction.editor_text.sequence(),
                old.version.get()
            );
            let command = if workspace {
                Command::CancelWorkspaceRelease { token }
            } else {
                Command::CancelSessionClose { token }
            };
            let handle = h.backend.command(command).unwrap();
            h.worker.inner.run_once();
            assert!(matches!(
                handle.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            assert!(public_snapshot(&mut h, &key).editor_text.is_none());
        }
        editor_arrival(&mut h, &key, "after cancel");
        let new = projection_equivalence(&mut h, &key, &observation.subscription)
            .editor_text
            .unwrap();
        assert_eq!(new.version.get(), old.version.get() + 1);
        assert_eq!(new.lease, old.lease);
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        assert_eq!(h.command_count("prompt"), 1);
    }
}

#[test]
fn editor_observation_failed_actual_preparation_capture_preserves_text_and_publication() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "editor-failed-prepare");
        editor_arrival(&mut h, &key, "must survive failure");
        let before = public_snapshot(&mut h, &key);
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let command = if workspace {
            Command::PrepareWorkspaceRelease {
                workspace: h.workspace.clone(),
            }
        } else {
            Command::PrepareSessionClose {
                session: key.clone(),
            }
        };
        let handle = h.backend.command(command).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        drop(held);
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
        let after = public_snapshot(&mut h, &key);
        assert_eq!(after.editor_text, before.editor_text);
        assert_eq!(
            h.worker.state.interaction.editor_text.sequence(),
            before.editor_text.as_ref().unwrap().version.get()
        );
        let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert_eq!(fresh.snapshot.sessions[0].editor_text, before.editor_text);
        while let SubscriptionPoll::Event(event) = observation.subscription.try_poll().unwrap() {
            if let BackendEvent::SessionChanged(snapshot) = event.value {
                assert_eq!(snapshot.editor_text, before.editor_text);
            }
        }
        editor_arrival(&mut h, &key, "eligible again");
        assert_eq!(
            public_snapshot(&mut h, &key)
                .editor_text
                .unwrap()
                .version
                .get(),
            before.editor_text.unwrap().version.get() + 1
        );
    }
}

#[test]
fn editor_observation_lifecycle_exit_idle_quarantine_close_and_resource_refusal_retire_once() {
    for transition in ["exit", "idle", "quarantine", "close", "resource"] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "editor-lifecycle");
        editor_arrival(&mut h, &key, "live");
        let before = public_snapshot(&mut h, &key);
        let generation = before.generation.unwrap();
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        match transition {
            "exit" => h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation,
                kind: RuntimeEventKind::Exited { code: None },
            }),
            "idle" => {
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
                        .tick_idle(std::time::Instant::now(), Duration::ZERO)
                        .len(),
                    1
                );
            }
            "quarantine" => h
                .worker
                .state
                .services
                .runtime
                .quarantine(&key.session, generation),
            "close" => h
                .worker
                .state
                .services
                .runtime
                .close_session(&key.session, Some(generation)),
            "resource" => {
                let resource = h.worker.state.sessions.get_mut(&key.session).unwrap();
                resource.request_close(std::time::Instant::now());
                resource
                    .confirm_stop_and_close(std::time::Instant::now())
                    .unwrap();
            }
            _ => unreachable!(),
        }
        h.drain_runtime();
        assert!(
            projection_equivalence(&mut h, &key, &observation.subscription)
                .editor_text
                .is_none()
        );
        editor_event(
            &mut h,
            &key,
            generation,
            serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"late"}),
        );
        assert!(public_snapshot(&mut h, &key).editor_text.is_none());
        assert_eq!(
            h.worker.state.interaction.editor_text.sequence(),
            before.editor_text.unwrap().version.get()
        );
        assert!(matches!(
            observation.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
    }
}

#[test]
fn editor_observation_close_reopen_replacement_and_retirement_keep_service_sequence() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-reopen");
    editor_arrival(&mut h, &key, "old");
    let old = public_snapshot(&mut h, &key).editor_text.unwrap();
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { token, .. })) =
        prepare.try_poll().unwrap()
    else {
        panic!("prepare close");
    };
    let close = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(close.try_poll().unwrap(), RequestPoll::Pending));
    h.drain_runtime();
    assert!(matches!(
        close.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .sessions
            .is_empty()
    );
    let key = open_and_attach(&mut h, "editor-reopen");
    assert!(public_snapshot(&mut h, &key).editor_text.is_none());
    editor_arrival(&mut h, &key, "new");
    let new = public_snapshot(&mut h, &key).editor_text.unwrap();
    assert!(new.lease.generation > old.lease.generation);
    assert_eq!(new.version.get(), old.version.get() + 1);
    let runtime = h.worker.state.services.runtime.test_runtime();
    runtime
        .lock()
        .unwrap()
        .running
        .insert(key.session.clone(), new.lease.generation + 1);
    h.worker
        .state
        .services
        .runtime
        .attach_started_runtime(&key.session, new.lease.generation + 1)
        .unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.worker.inner.pump();
    assert!(
        projection_equivalence(&mut h, &key, &observation.subscription)
            .editor_text
            .is_none()
    );
    editor_arrival(&mut h, &key, "replacement");
    let replacement = public_snapshot(&mut h, &key).editor_text.unwrap();
    assert_eq!(replacement.version.get(), new.version.get() + 1);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    h.worker.inner.pump();
    assert!(
        h.worker
            .state
            .interaction
            .editor_text
            .snapshot(&key.session)
            .is_none()
    );
    let mut invalidated = false;
    while let SubscriptionPoll::Event(event) = observation.subscription.try_poll().unwrap() {
        if let BackendEvent::SessionChanged(snapshot) = event.value {
            assert!(snapshot.editor_text.is_none());
            invalidated = true;
        }
    }
    assert!(invalidated);
    assert_eq!(
        h.worker.state.interaction.editor_text.sequence(),
        replacement.version.get()
    );
    assert_eq!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .err()
            .unwrap()
            .code,
        ErrorCode::Closed
    );
}

#[test]
fn editor_observation_first_attachment_pump_survives_opening_token_transition() {
    let mut h = harness();
    let key = h.session_key("editor-first-pump");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "first".into(),
            mode: PromptMode::Prompt,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    h.run_jobs();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let generation = runtime.lock().unwrap().running[&key.session];
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_millis(4));
    let before = public_snapshot(&mut h, &key);
    assert!(before.generation.is_none());
    h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation, kind: RuntimeEventKind::Record(pi::protocol::decode_record(serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"first attached event"}))) });
    h.run_jobs();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.worker.inner.pump();
    let after = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_ne!(
        after.opening.unwrap().incarnation,
        before.opening.unwrap().incarnation
    );
    let editor = after.editor_text.unwrap();
    assert_eq!(editor.text, "first attached event");
    assert_eq!(editor.lease.generation, generation);
    assert_eq!(
        editor.lease,
        h.worker.state.services.runtime.lease(&key.session).unwrap()
    );
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(_)))
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn editor_observation_checked_exhaustion_invalidates_only_eligible_affected_owner_once() {
    let mut h = harness();
    let first = open_and_attach(&mut h, "editor-max-first");
    let second = open_and_attach(&mut h, "editor-max-second");
    h.worker
        .state
        .interaction
        .editor_text
        .advance_clean_sequence(u64::MAX - 2);
    editor_arrival(&mut h, &first, "unaffected");
    editor_arrival(&mut h, &second, "final valid");
    let one = public_snapshot(&mut h, &first).editor_text.unwrap();
    let two = public_snapshot(&mut h, &second).editor_text.unwrap();
    assert_eq!(one.version.get(), u64::MAX - 1);
    assert_eq!(two.version.get(), u64::MAX);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    editor_event(
        &mut h,
        &first,
        one.lease.generation + 1,
        serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"stale"}),
    );
    assert_eq!(
        public_snapshot(&mut h, &first).editor_text,
        Some(one.clone())
    );
    assert_eq!(public_snapshot(&mut h, &second).editor_text, Some(two));
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    editor_arrival(&mut h, &second, "cannot allocate");
    assert!(
        projection_equivalence(&mut h, &second, &observation.subscription)
            .editor_text
            .is_none()
    );
    for _ in 0..2 {
        editor_arrival(&mut h, &second, "still refused");
    }
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert_eq!(public_snapshot(&mut h, &first).editor_text, Some(one));
    assert!(public_snapshot(&mut h, &second).editor_text.is_none());
    assert_eq!(h.worker.state.interaction.editor_text.sequence(), u64::MAX);
    assert_eq!(h.trace.lock().unwrap().start_calls, 2);
    assert_eq!(h.command_count("prompt"), 2);
}

#[test]
fn editor_observation_settings_and_history_keep_issued_receipts_and_original_deadline() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-settings");
    editor_arrival(&mut h, &key, "retained through synchronization");
    let original = public_snapshot(&mut h, &key).editor_text.unwrap();
    let generation = original.lease.generation;
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    let before = public_snapshot(&mut h, &key);
    let deadline = h.worker.state.sessions.sessions[&key.session]
        .settings
        .operation
        .as_ref()
        .unwrap()
        .deadline;
    let sends = h.trace.lock().unwrap().commands.clone();
    let starts = h.trace.lock().unwrap().start_calls;
    let jobs = h.jobs.lock().unwrap().len();
    for _ in 0..3 {
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{before:?}")
        );
        assert_eq!(
            h.backend
                .snapshot_subscribe(vec![], None)
                .unwrap()
                .snapshot
                .sessions[0]
                .editor_text,
            Some(original.clone())
        );
        let handle = h
            .backend
            .query(Query::History {
                session: key.clone(),
                since: None,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(QueryResult::History(_)))
        ));
    }
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .as_ref()
            .unwrap()
            .deadline,
        deadline
    );
    assert_eq!(h.trace.lock().unwrap().commands, sends);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(h.jobs.lock().unwrap().len(), jobs);
    h.reply(&key, generation, &state, true, Some(serde_json::json!({"sessionId":key.session.0,"model":{"provider":"p","id":"a","name":"A","reasoning":true},"thinkingLevel":"low"})));
    let levels = h.issued("get_available_thinking_levels");
    // Independent history work overlaps the settings confirmation.
    h.worker.refresh_settings_history(&key.session);
    let history = h.issued("get_entries");
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    let partial = public_snapshot(&mut h, &key);
    let sends = h.trace.lock().unwrap().commands.clone();
    for _ in 0..3 {
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{partial:?}")
        );
        let _ = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert!(
            h.worker
                .state
                .services
                .runtime
                .history_pending(&key.session)
        );
    }
    assert_eq!(h.trace.lock().unwrap().commands, sends);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .as_ref()
            .unwrap()
            .deadline,
        deadline
    );
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["low","high"]})),
    );
    h.reply(
        &key,
        generation,
        &history,
        true,
        Some(serde_json::json!({"entries":[],"leafId":null})),
    );
    let done = public_snapshot(&mut h, &key);
    assert!(!done.settings.pending);
    assert!(done.settings.failure.is_none());
    assert_eq!(done.editor_text, Some(original));
    assert_eq!(h.command_count("set_thinking_level"), 1);
    assert_eq!(h.command_count("get_entries"), 2); // automatic plus explicit independent history
}

#[test]
fn editor_retirement_held_admission_refuses_retained_batch_and_invalidates_once() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-retirement-held");
    editor_arrival(&mut h, &key, "old exact text");
    let old = public_snapshot(&mut h, &key).editor_text.unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let original = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
session_id: key.session.clone(),
        generation: old.lease.generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(
            serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"retained retirement arrival"}),
        )),
    });
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_millis(4));
    h.run_jobs();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: original.id().clone(),
        })
        .unwrap();
    let backend = LocalBackend {
        inner: Arc::clone(&h.backend.inner),
    };
    backend
        .test_with_admission_held(|_| {
            h.worker.inner.pump();
            assert_eq!(
                h.worker.state.interaction.editor_text.sequence(),
                old.version.get()
            );
            assert!(
                h.worker
                    .state
                    .interaction
                    .editor_text
                    .snapshot(&key.session)
                    .is_none()
            );
        })
        .unwrap();
    assert!(
        matches!(original.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) if snapshot.editor_text.is_none())
    );
    assert!(matches!(
        outcome.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(_)))
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "retained retirement arrival"
    );
    let mut invalidations = 0;
    while let SubscriptionPoll::Event(event) = observation.subscription.try_poll().unwrap() {
        if let BackendEvent::SessionChanged(snapshot) = event.value {
            assert!(snapshot.editor_text.is_none());
            invalidations += 1;
        }
    }
    assert_eq!(invalidations, 1);
    let retained = h
        .backend
        .inner
        .hub
        .snapshot_subscribe(NonZeroUsize::MIN, None)
        .unwrap();
    assert!(retained.snapshot.sessions[0].editor_text.is_none());
    h.worker.inner.pump();
    assert_eq!(
        h.worker.state.interaction.editor_text.sequence(),
        old.version.get()
    );
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn editor_retirement_active_contention_preserves_observation_and_later_arrival_mints_once() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-active-held");
    editor_arrival(&mut h, &key, "old exact text");
    let old = public_snapshot(&mut h, &key).editor_text.unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let original = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    let sends = h.trace.lock().unwrap().commands.clone();
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
session_id: key.session.clone(),
        generation: old.lease.generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(
            serde_json::json!({"type":"extension_ui_request","method":"set_editor_text","text":"contended arrival"}),
        )),
    });
    h.worker
        .state
        .services
        .runtime
        .drain(Duration::from_millis(4));
    h.run_jobs();
    let backend = LocalBackend {
        inner: Arc::clone(&h.backend.inner),
    };
    backend
        .test_with_admission_held(|_| {
            h.worker.inner.pump();
            assert_eq!(
                h.worker.state.interaction.editor_text.sequence(),
                old.version.get()
            );
            assert_eq!(
                h.worker
                    .state
                    .interaction
                    .editor_text
                    .snapshot(&key.session),
                Some(old.clone())
            );
            h.worker.inner.pump();
            assert_eq!(
                h.worker
                    .state
                    .interaction
                    .editor_text
                    .snapshot(&key.session),
                Some(old.clone())
            );
        })
        .unwrap();
    assert!(
        matches!(original.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) if snapshot.editor_text == Some(old.clone()))
    );
    assert_eq!(public_snapshot(&mut h, &key).editor_text, Some(old.clone()));
    assert_eq!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .sessions[0]
            .editor_text,
        Some(old.clone())
    );
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "contended arrival"
    );
    assert_eq!(h.trace.lock().unwrap().commands, sends);
    editor_arrival(&mut h, &key, "later eligible arrival");
    let new = projection_equivalence(&mut h, &key, &observation.subscription)
        .editor_text
        .unwrap();
    assert_eq!(new.lease, old.lease);
    assert_eq!(new.version.get(), old.version.get() + 1);
    assert_eq!(new.text, "later eligible arrival");
    assert_eq!(h.trace.lock().unwrap().commands, sends);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
}

#[test]
fn editor_retirement_active_poison_preserves_observation_without_allocation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-active-poison");
    editor_arrival(&mut h, &key, "old exact text");
    let old = public_snapshot(&mut h, &key).editor_text.unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let original = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    let poison = std::panic::catch_unwind(AssertUnwindSafe(|| {
        h.backend
            .test_with_admission_held(|_| panic!("genuine active admission poison"))
            .unwrap();
    }));
    assert!(poison.is_err());
    assert!(h.backend.inner.admission.is_poisoned());
    editor_arrival(&mut h, &key, "poisoned arrival");
    assert_eq!(
        h.worker.state.interaction.editor_text.sequence(),
        old.version.get()
    );
    assert_eq!(
        h.worker
            .state
            .interaction
            .editor_text
            .snapshot(&key.session),
        Some(old.clone())
    );
    assert!(
        matches!(original.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) if snapshot.editor_text == Some(old.clone()))
    );
    let retained = h
        .backend
        .inner
        .hub
        .snapshot_subscribe(NonZeroUsize::MIN, None)
        .unwrap();
    assert_eq!(retained.snapshot.sessions[0].editor_text, Some(old));
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "poisoned arrival"
    );
    assert!(h.backend.inner.admission.is_poisoned());
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
}

#[test]
fn editor_retirement_poison_after_real_fence_invalidates_once_without_allocation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "editor-retirement-poison");
    editor_arrival(&mut h, &key, "old exact text");
    let old = public_snapshot(&mut h, &key).editor_text.unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    let poison = std::panic::catch_unwind(AssertUnwindSafe(|| {
        h.backend
            .test_with_admission_held(|_| panic!("genuine retiring admission poison"))
            .unwrap();
    }));
    assert!(poison.is_err());
    assert!(h.backend.inner.admission.is_poisoned());
    editor_arrival(&mut h, &key, "retiring poisoned arrival");
    assert_eq!(
        h.worker.state.interaction.editor_text.sequence(),
        old.version.get()
    );
    assert!(
        h.worker
            .state
            .interaction
            .editor_text
            .snapshot(&key.session)
            .is_none()
    );
    let mut invalidations = 0;
    while let SubscriptionPoll::Event(event) = observation.subscription.try_poll().unwrap() {
        if let BackendEvent::SessionChanged(snapshot) = event.value {
            assert!(snapshot.editor_text.is_none());
            invalidations += 1;
        }
    }
    assert_eq!(invalidations, 1);
    let retained = h
        .backend
        .inner
        .hub
        .snapshot_subscribe(NonZeroUsize::MIN, None)
        .unwrap();
    assert!(retained.snapshot.sessions[0].editor_text.is_none());
    h.worker.inner.pump();
    assert_eq!(
        h.worker.state.interaction.editor_text.sequence(),
        old.version.get()
    );
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    assert!(h.backend.inner.admission.is_poisoned());
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .drafts()
            .prompt,
        "retiring poisoned arrival"
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
}

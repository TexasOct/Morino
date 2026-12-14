//! Genuine accepted-response lifecycle and public projection regressions.
use octarium_api::{SessionKey, SubscriptionPoll};

use super::*;

fn refresh(h: &mut Harness, key: &SessionKey) -> u64 {
    let before = public_snapshot(h, key).settings.context;
    let handle = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let context = public_snapshot(h, key).settings.context;
    assert!(
        context > before,
        "the real refresh owns a new selection context"
    );
    context
}

fn bash_after_refresh(success: bool) {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"bash","command":"ls"}))
                .unwrap(),
        )
        .unwrap();
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::BashUpdate {
                raw: json!({"id":request.clone()}),
            },
        )],
    );
    let before_context = public_snapshot(&mut h, &key).settings.context;
    let context = refresh(&mut h, &key);
    assert_ne!(context, before_context);
    let before = public_snapshot(&mut h, &key);
    assert_eq!(
        before.conversation.activities[&request].state,
        ActivityState::Running
    );
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let output = json!({"output":"exact output\n中文","exitCode":if success {0} else {1}});
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "bash",
            success,
            Some(output.clone()),
            if success { None } else { Some("bash denied") },
        )],
    );
    // Query, retained bootstrap and the actual SessionChanged subscription must
    // all carry the same real completion, not merely an internal mutation.
    let after = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(after.generation, Some(generation));
    assert_eq!(
        after.conversation.activities[&request].state,
        if success {
            ActivityState::Succeeded
        } else {
            ActivityState::Failed
        }
    );
    assert_eq!(after.conversation.activities[&request].latest, Some(output));
    assert!(after.revision > before.revision);
    assert_eq!(
        format!("{:?}", after.settings),
        format!("{:?}", before.settings)
    );
    if !success {
        assert!(after.conversation.timeline.iter().any(|item| matches!(item,
            crate::domain::TimelineItem::Diagnostic { message, .. }
                if message == "Agent command bash failed: bash denied")));
    }
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_state",
            !success,
            Some(json!({"output":"duplicate wrong output"})),
            Some("duplicate"),
        )],
    );
    let duplicate = public_snapshot(&mut h, &key);
    assert_eq!(format!("{duplicate:?}"), format!("{after:?}"));
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
}

#[test]
fn successful_bash_after_selection_refresh_publishes_once() {
    bash_after_refresh(true);
}

#[test]
fn failed_bash_after_selection_refresh_publishes_exact_output_once() {
    bash_after_refresh(false);
}

#[test]
fn accepted_rename_failure_requires_matching_verb_and_retains_actual_error_once() {
    for error in [Some("rename denied"), None] {
        let (mut h, key, generation) = started_for_projection();
        h.settle_attached_settings(&key);
        let rename = h
            .backend
            .command(rename_command(&h, &key, "Retained rename".into()))
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
        let request = h.issued("set_session_name");
        let before = public_snapshot(&mut h, &key);
        let entries = h.command_count("get_entries");
        deliver(
            &mut h,
            vec![response(
                &key,
                generation,
                &request,
                "get_entries",
                false,
                None,
                error,
            )],
        );
        assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{before:?}")
        );
        deliver(
            &mut h,
            vec![response(
                &key,
                generation,
                &request,
                "set_session_name",
                false,
                None,
                error,
            )],
        );
        assert!(
            matches!(rename.try_poll().unwrap(), RequestPoll::Ready(Err(rejected))
            if rejected.code == ErrorCode::Rejected && rejected.detail == error.unwrap_or("Agent rejected the request"))
        );
        let after = public_snapshot(&mut h, &key);
        assert_eq!(after.summary.name, before.summary.name);
        assert_eq!(
            format!("{:?}", after.settings),
            format!("{:?}", before.settings)
        );
        assert_eq!(h.command_count("get_entries"), entries);
        deliver(
            &mut h,
            vec![response(
                &key,
                generation,
                &request,
                "set_session_name",
                false,
                None,
                Some("duplicate"),
            )],
        );
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{after:?}")
        );
    }
}

#[test]
fn stale_selection_responses_cannot_change_the_new_refresh_or_send_followup_reads() {
    for kind in [
        "get_state",
        "set_model",
        "set_thinking_level",
        "get_available_models",
        "get_available_thinking_levels",
    ] {
        let (mut h, key, generation) = started_for_projection();
        h.settle_attached_settings(&key);
        let mut command = json!({"type":kind});
        if kind == "set_model" {
            command["provider"] = json!("p");
            command["modelId"] = json!("stale");
        } else if kind == "set_thinking_level" {
            command["level"] = json!("low");
        }
        let request = h
            .worker
            .state
            .services
            .runtime
            .send_command(
                &key.session,
                crate::pi::agent::commands::intent_from_command(command).unwrap(),
            )
            .unwrap();
        refresh(&mut h, &key);
        let before = public_snapshot(&mut h, &key);
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let states = h.command_count("get_state");
        let data = match kind {
            "get_state" => Some(
                json!({"sessionId":key.session.0,"sessionName":"stale title",
                "model":{"provider":"p","id":"stale","name":"Stale","reasoning":false},"thinkingLevel":"low"}),
            ),
            "set_model" => {
                Some(json!({"provider":"p","id":"stale","name":"Stale","reasoning":false}))
            }
            "get_available_models" => Some(
                json!({"models":[{"provider":"p","id":"stale","name":"Stale","reasoning":false}]}),
            ),
            "get_available_thinking_levels" => Some(json!({"levels":["off"]})),
            _ => None,
        };
        deliver(
            &mut h,
            vec![response(&key, generation, &request, kind, true, data, None)],
        );
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{before:?}")
        );
        assert_eq!(h.command_count("get_state"), states);
        assert!(matches!(
            observation.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
    }
}

#[test]
fn accepted_history_survives_refresh_context_without_confirming_new_selection() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let request = h
        .worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    refresh(&mut h, &key);
    let before = public_snapshot(&mut h, &key);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([{"type":"message","id":"e1","message":{
            "role":"user","content":"late exact history\n中文"}}]),
                "e1",
            )),
            None,
        )],
    );
    let after = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(after.conversation.last_entry_id.as_deref(), Some("e1"));
    assert_eq!(
        after.conversation.timeline.len(),
        before.conversation.timeline.len() + 1
    );
    assert_eq!(after.settings.context, before.settings.context);
    assert_eq!(
        format!("{:?}", after.settings.confirmed),
        format!("{:?}", before.settings.confirmed)
    );
    assert!(after.settings.operation.as_ref().unwrap().history_done);
}

#[test]
fn foreign_stale_and_quarantined_replies_never_complete_another_owned_activity() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let other = h.session_key("session-2");
    h.worker.open_session(other.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&other.session, RecordedSelection::default())
        .unwrap();
    h.run_jobs();
    h.worker.inner.pump();
    let other_generation = h
        .worker
        .state
        .services
        .runtime
        .generation(&other.session)
        .unwrap();
    h.settle_attached_settings(&other);
    assert_ne!(generation, other_generation);
    let request = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"bash","command":"ls"}))
                .unwrap(),
        )
        .unwrap();
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::BashUpdate {
                raw: json!({"id":request.clone()}),
            },
        )],
    );
    let before = public_snapshot(&mut h, &key);
    let other_before = public_snapshot(&mut h, &other);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    deliver(
        &mut h,
        vec![
            response(
                &other,
                other_generation,
                &request,
                "bash",
                true,
                Some(json!({"output":"foreign"})),
                None,
            ),
            response(
                &key,
                other_generation,
                &request,
                "bash",
                true,
                Some(json!({"output":"stale"})),
                None,
            ),
        ],
    );
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &key)),
        format!("{before:?}")
    );
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &other)),
        format!("{other_before:?}")
    );
    assert!(matches!(
        observation.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "bash",
            true,
            Some(json!({"output":"accepted"})),
            None,
        )],
    );
    let accepted = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(
        accepted.conversation.activities[&request].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        accepted.conversation.activities[&request].latest,
        Some(json!({"output":"accepted"}))
    );

    let blocked = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"bash","command":"ls"}))
                .unwrap(),
        )
        .unwrap();
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            PiEvent::BashUpdate {
                raw: json!({"id":blocked.clone()}),
            },
        )],
    );
    let state = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_state"})).unwrap(),
        )
        .unwrap();
    deliver(
        &mut h,
        vec![
            response(
                &key,
                generation,
                &state,
                "get_state",
                true,
                Some(json!({"sessionId":other.session.0})),
                None,
            ),
            response(
                &key,
                generation,
                &blocked,
                "bash",
                true,
                Some(json!({"output":"quarantined"})),
                None,
            ),
        ],
    );
    let quarantined = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(matches!(
        quarantined.runtime,
        crate::domain::RuntimeState::Crashed { .. }
    ));
    let identity_diagnostics = |snapshot: &octarium_api::snapshots::SessionSnapshot| {
        snapshot
            .conversation
            .timeline
            .iter()
            .filter(|item| {
                matches!(item, crate::domain::TimelineItem::Diagnostic { message, .. }
                if message == "Agent returned a different session identity")
            })
            .count()
    };
    assert_eq!(identity_diagnostics(&quarantined), 1);
    assert_eq!(
        quarantined.conversation.activities[&blocked].state,
        ActivityState::Running
    );
    assert_eq!(
        quarantined.conversation.activities[&blocked].latest,
        Some(json!({"id":blocked}))
    );
    // Complete the actual already-scheduled stop; no synthetic release or ack.
    h.run_jobs();
    h.worker.inner.pump();
    let stopped = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(stopped.generation.is_none());
    assert!(
        matches!(&stopped.runtime, crate::domain::RuntimeState::Crashed { reason }
        if reason == "Agent returned a different session identity")
    );
    assert_eq!(identity_diagnostics(&stopped), 1);
}

#[test]
fn identity_mismatch_quarantines_a_genuine_pending_history_response_in_the_same_batch() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let before = public_snapshot(&mut h, &key);
    let entries = h
        .worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    refresh(&mut h, &key);
    let state = h.issued("get_state");
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    deliver(
        &mut h,
        vec![
            response(
                &key,
                generation,
                &state,
                "get_state",
                true,
                Some(json!({"sessionId":"other-session"})),
                None,
            ),
            response(
                &key,
                generation,
                &entries,
                "get_entries",
                true,
                Some(history(
                    json!([{"type":"message","id":"bad","message":{"role":"user","content":"wrong"}}]),
                    "bad",
                )),
                None,
            ),
        ],
    );
    let quarantined = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(
        quarantined.conversation.last_entry_id,
        before.conversation.last_entry_id
    );
    assert_eq!(
        quarantined.conversation.hidden_history_entries,
        before.conversation.hidden_history_entries
    );
    assert!(
        !quarantined
            .conversation
            .timeline
            .iter()
            .any(|item| matches!(item, crate::domain::TimelineItem::HistoryMessage(_)))
    );
    assert!(matches!(
        quarantined.runtime,
        crate::domain::RuntimeState::Crashed { .. }
    ));
    assert_eq!(quarantined.conversation.timeline.iter().filter(|item| matches!(item,
        crate::domain::TimelineItem::Diagnostic { message, .. } if message.contains("different session identity"))).count(), 1);
    h.run_jobs();
    h.worker.inner.pump();
    let stopped = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(stopped.generation.is_none());
    assert_eq!(
        stopped.conversation.timeline,
        quarantined.conversation.timeline
    );
}

#[test]
fn stale_settings_response_logs_one_rejection_with_original_producer_and_keeps_history_exception() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    logger
        .start_diagnostic(
            octarium_logging::DiagnosticOptions::new(&[octarium_logging::DiagnosticScope::Wire])
                .unwrap()
                .with_level(octarium_logging::Level::Trace)
                .unwrap(),
        )
        .unwrap();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let stale = h
        .worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_state"})).unwrap(),
        )
        .unwrap();
    let historical = h
        .worker
        .send_history_read(
            &key.session,
            crate::pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    refresh(&mut h, &key);
    let before = public_snapshot(&mut h, &key);
    let producer = octarium_agent_protocol::observation::ObservationProducer::default();
    let mut event = response(
        &key,
        generation,
        &stale,
        "get_state",
        true,
        Some(json!({"sessionId":key.session.0,"sessionName":"PRIVATE_STALE_SENTINEL"})),
        None,
    );
    event.observation = producer.observe(octarium_agent_protocol::ObservationOrigin::Stdout);
    let expected = serde_json::to_value(event.observation.context(
        &logger,
        &key.session.0,
        generation,
    ))
    .unwrap();
    event.observation.trace(
        Some(&logger),
        &key.session.0,
        generation,
        "decoded",
        "received",
        ("unknown", "unknown"),
    );
    deliver(&mut h, vec![event]);
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &key)),
        format!("{before:?}")
    );
    let mut allowed = response(
        &key,
        generation,
        &historical,
        "get_entries",
        true,
        Some(history(
            json!([{"type":"message","id":"late-e1","message":{"role":"user","content":"PRIVATE_HISTORY_SENTINEL"}}]),
            "late-e1",
        )),
        None,
    );
    allowed.observation = producer.observe(octarium_agent_protocol::ObservationOrigin::Stdout);
    let history_context = serde_json::to_value(allowed.observation.context(
        &logger,
        &key.session.0,
        generation,
    ))
    .unwrap();
    deliver(&mut h, vec![allowed]);
    assert_eq!(
        public_snapshot(&mut h, &key)
            .conversation
            .last_entry_id
            .as_deref(),
        Some("late-e1")
    );
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_"));
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    let rejected: Vec<_> = records
        .iter()
        .filter(|r| {
            r["event"] == "runtime.event.observed"
                && r["fields"]["stage"] == "response"
                && r["fields"]["disposition"] == "rejected"
                && r["context"] == expected
        })
        .collect();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0]["fields"]["reason"], "stale_settings_context");
    assert_eq!(rejected[0]["fields"]["command"], "get_state");
    assert_eq!(
        records
            .iter()
            .filter(|r| r["fields"]["stage"] == "decoded" && r["context"] == expected)
            .count(),
        1
    );
    assert!(!records.iter().any(|r| r["fields"]["stage"] == "response"
        && r["fields"]["disposition"] == "rejected"
        && r["context"] == history_context));
}

#[test]
fn missing_after_history_refusal_recovers_with_head_read() {
    let (mut h, key, _generation) = started_for_projection();
    h.settle_attached_settings(&key);
    h.trace.lock().unwrap().fail_after_history_invalid_command = true;
    let commands_before = h.trace.lock().unwrap().commands.len();

    let request = h
        .worker
        .send_history_read(
            &key.session,
            octarium_agent_protocol::SessionIntent::ReadHistory {
                anchor: octarium_agent_protocol::HistoryAnchor::After("gen1-missing".into()),
            },
        )
        .expect("synchronous InvalidCommand on After must fall back to Head")
        .expect("head recovery receipt");

    assert!(
        h.worker
            .state
            .history
            .history_recovery
            .contains(&key.session),
        "head recovery should mark history_recovery"
    );
    let trace = h.trace.lock().unwrap();
    let new_commands = &trace.commands[commands_before..];
    assert_eq!(new_commands.len(), 1);
    assert_eq!(new_commands[0].1, request);
    assert_eq!(new_commands[0].2["type"], "get_entries");
    assert!(new_commands[0].2.get("after").is_none());
}

use std::time::Instant;

use octarium_agent_protocol::{AgentObservation, ModelCatalog};
use octarium_api::{
    CommandResult, QueryResult,
    commands::{ModelChoice, SettingsIntent, ThinkingChoice},
    events::{BackendEvent, SubscriptionPoll},
};
use octarium_pi::process::RuntimeEventKind;

use super::*;

#[test]
fn catalog_retry_preserves_deferred_diagnostics_while_original_history_is_pending() {
    for history_first in [true, false] {
        for history_failure in [true, false] {
            for catalog_failure in [true, false] {
                let mut h = harness();
                let key = h.session_key("pending-history-retry");
                let path = h._dir.path().join("sessions/pending-retry.jsonl");
                let header = serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":h.project_root});
                let record = if history_failure {
                    "invalid-json".to_owned()
                } else {
                    serde_json::json!({"type":"message","id":"saved-user","parentId":null,"message":{"role":"user","content":"Retained saved message"}}).to_string()
                };
                let bytes = format!("{header}\n{record}\n");
                fs::write(&path, &bytes).unwrap();
                h.worker.state.services.offline_reader =
                    Arc::new(|_| Err("first catalog failed".into()));
                let open = h
                    .backend
                    .command(Command::OpenSession {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                let discover = h.jobs.lock().unwrap().pop_front().unwrap();
                discover();
                h.worker.inner.pump();
                assert!(matches!(
                    open.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
                let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
                let history = h.jobs.lock().unwrap().pop_back().unwrap();
                catalog();
                h.worker.inner.pump();
                assert!(
                    h.worker
                        .state
                        .sessions
                        .opening
                        .snapshot(&key.session)
                        .unwrap()
                        .history_loading
                );
                h.worker.state.services.offline_reader = Arc::new(move |_| {
                    if catalog_failure {
                        Err("retry catalog failed".into())
                    } else {
                        Ok(local_catalog("b"))
                    }
                });
                let retry = h
                    .backend
                    .command(Command::Settings {
                        session: key.clone(),
                        intent: SettingsIntent::Retry,
                    })
                    .unwrap();
                h.worker.inner.run_once();
                let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
                if history_first {
                    history();
                    h.worker.inner.pump();
                    catalog();
                } else {
                    catalog();
                    h.worker.inner.pump();
                    history();
                }
                for _ in 0..3 {
                    h.worker.inner.pump();
                }
                let result = retry.try_poll().unwrap();
                if catalog_failure {
                    assert!(
                        matches!(result, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::ReadFailed)
                    );
                } else {
                    assert!(
                        matches!(result, RequestPoll::Ready(Ok(_))),
                        "current catalog must remain eligible"
                    );
                }
                let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
                assert_eq!(
                    conversation
                        .history_entries
                        .iter()
                        .any(|entry| entry.id.as_deref() == Some("saved-user")),
                    !history_failure
                );
                for (detail, expected) in [
                    ("first catalog failed", 1),
                    ("retry catalog failed", usize::from(catalog_failure)),
                ] {
                    assert_eq!(conversation.timeline.iter().filter(|item| matches!(item, octarium_domain::TimelineItem::Diagnostic { message, .. } if message == detail)).count(), expected);
                }
                assert_eq!(fs::read_to_string(path).unwrap(), bytes);
                assert_eq!(h.trace.lock().unwrap().start_calls, 0);
                assert!(h.trace.lock().unwrap().commands.is_empty());
            }
        }
    }
}

#[test]
fn attached_settings_ack_reads_clamp_and_no_op_with_generation_consistent_events() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "confirmed");
    let generation = h.worker.attached_generation(&key).unwrap();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let mut cursor = bootstrap.snapshot.cursor;
    for (reads_before, thinking) in ["low", "low"].into_iter().enumerate() {
        let transcript = h.worker.session_snapshot(&key).unwrap().revision;
        let setter = h.thinking_setter(&key);
        assert_eq!(h.command_count("get_state"), reads_before + 1); // automatic attachment read
        assert!(h.settings_snapshot(&key).pending);
        let before_invalid = format!("{:?}", h.settings_snapshot(&key));
        // Unknown IDs and replies for another generation/session cannot consume the real receipt.
        h.reply(
            &key,
            generation,
            "unknown",
            true,
            Some(effective_state(&key, "max")),
        );
        h.reply(&key, generation + 1, &setter, true, None);
        let other = h.session_key("other");
        h.reply(&other, generation, &setter, true, None);
        assert_eq!(format!("{:?}", h.settings_snapshot(&key)), before_invalid);
        let reads = h.command_count("get_state");
        h.reply(&key, generation, &setter, true, None);
        assert_eq!(h.command_count("get_state"), reads + 1);
        // A duplicate acknowledgement cannot issue a second read.
        h.reply(&key, generation, &setter, true, None);
        assert_eq!(h.command_count("get_state"), reads + 1);
        let state = h.issued("get_state");
        h.reply(
            &key,
            generation,
            &state,
            true,
            Some(effective_state(&key, thinking)),
        );
        let snapshot = h.settings_snapshot(&key);
        assert_eq!(
            snapshot
                .confirmed
                .as_ref()
                .unwrap()
                .thinking
                .as_ref()
                .unwrap()
                .0,
            thinking
        );
        let lease = snapshot.confirmed_lease.unwrap();
        assert_eq!(lease.session, key);
        assert_eq!(lease.generation, generation);
        assert_eq!(lease.service, h.backend.identity());
        assert!(snapshot.pending);
        let levels = h.issued("get_available_thinking_levels");
        let mut settings_event = false;
        while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
            assert!(event.cursor.revision > cursor.revision);
            cursor = event.cursor;
            if let BackendEvent::SessionChanged(snapshot) = event.value {
                assert_eq!(
                    snapshot.revision, transcript,
                    "settings-only changes publish independently of transcript revision"
                );
                settings_event = true;
            }
        }
        assert!(settings_event);
        h.reply(
            &key,
            generation,
            &levels,
            true,
            Some(serde_json::json!({"levels":["off","low"]})),
        );
        let query = h.settings_snapshot(&key);
        assert!(!query.pending);
        assert!(query.failure.is_none());
        assert_eq!(query.levels_model.as_ref().unwrap().id, "m");
        let mut final_event = None;
        while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
            assert!(event.cursor.revision > cursor.revision);
            cursor = event.cursor;
            if let BackendEvent::SessionChanged(snapshot) = event.value {
                final_event = Some(snapshot);
            }
        }
        let final_event = final_event.expect("settings publication");
        assert_eq!(final_event.generation, Some(generation));
        assert_eq!(format!("{:?}", final_event.settings), format!("{query:?}"));
    }
}

#[test]
fn settings_timeout_preserves_real_history_receipt_and_retry_serializes_reads() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "late-history");
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    // Explicit combined bootstrap fence for the retained-history race.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .history_done = false;
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "low")),
    );
    let history = h.issued("get_entries");
    let levels = h.issued("get_available_thinking_levels");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .deadline = Instant::now();
    h.worker.pump();
    assert_eq!(
        h.settings_snapshot(&key).failure.unwrap().code,
        ErrorCode::SynchronizationFailed
    );
    h.worker
        .settings(key.clone(), SettingsIntent::Retry)
        .unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .history_done = false;
    let retry_state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["max"]})),
    );
    assert!(
        h.settings_snapshot(&key).levels.is_empty(),
        "stale levels ignored"
    );
    h.reply(
        &key,
        generation,
        &retry_state,
        true,
        Some(effective_state(&key, "low")),
    );
    assert_eq!(
        h.command_count("get_entries"),
        2,
        "retry waits behind outstanding history"
    );
    h.reply(&key, generation, &history, true, Some(serde_json::json!({"entries":[{"id":"setting-entry","type":"thinking_level_change","thinkingLevel":"low","extra":{"keep":"raw"}}],"leafId":"setting-entry"})));
    assert_eq!(h.command_count("get_entries"), 3); // includes settled automatic history
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries[0]
            .raw
            .value()["extra"],
        serde_json::json!({"keep":"raw"})
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("setting-entry")
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .leaf_id
            .as_deref(),
        Some("setting-entry")
    );
    assert_eq!(
        h.command_count("set_thinking_level"),
        1,
        "Retry never replays accepted setter"
    );
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off","low"]})),
    );
    assert!(h.settings_snapshot(&key).pending);
    let cursor_read = h.issued("get_entries");
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2["since"],
        "setting-entry"
    );
    h.reply(&key, generation, &cursor_read, false, None);
    assert_eq!(h.command_count("get_entries"), 4, "one full recovery read");
    let full_read = h.issued("get_entries");
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .last()
            .unwrap()
            .2
            .get("since")
            .is_none()
    );
    h.reply(
        &key,
        generation,
        &full_read,
        true,
        Some(serde_json::json!({"entries":[{"id":"setting-entry","parentId":null,"type":"thinking_level_change","thinkingLevel":"low","extra":{"keep":"raw"}},{"id":"unknown-entry","parentId":"setting-entry","type":"future_entry","payload":{"keep":"unknown"}}],"leafId":"setting-entry"})),
    );
    assert!(!h.settings_snapshot(&key).pending);
    assert!(h.settings_snapshot(&key).failure.is_none());
    let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
    assert_eq!(conversation.history_entries.len(), 2);
    assert_eq!(conversation.last_entry_id.as_deref(), Some("unknown-entry"));
    assert_eq!(conversation.leaf_id.as_deref(), Some("setting-entry"));
    assert_eq!(
        conversation.history_entries[1].raw.value()["payload"],
        serde_json::json!({"keep":"unknown"})
    );
    assert_eq!(h.command_count("set_thinking_level"), 1);
}

#[test]
fn stale_state_keeps_identity_quarantine_and_exit_invalidates_confirmation_without_replay() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "quarantine");
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .context += 1;
    let other = h.session_key("foreign-identity");
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&other, "max")),
    );
    assert!(h.settings_snapshot(&key).confirmed_lease.is_none());
    assert_eq!(h.command_count("get_available_thinking_levels"), 1); // automatic initialization only
    h.run_jobs();
    h.worker.pump();
    assert!(h.worker.attached_generation(&key).is_none());
    assert_eq!(h.command_count("set_thinking_level"), 1);

    let key = open_and_attach(&mut h, "exit-confirmed");
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "low")),
    );
    assert!(h.settings_snapshot(&key).confirmed_lease.is_some());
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
    assert!(!h.settings_snapshot(&key).pending);
    // A new accepted setter is still uncertain at process exit.
    h.thinking_setter(&key);
    let count = h.command_count("set_thinking_level");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Exited { code: Some(1) },
    });
    h.drain_runtime();
    let settings = h.settings_snapshot(&key);
    assert!(settings.confirmed_lease.is_none());
    assert!(settings.confirmed.is_none());
    assert_eq!(settings.failure.unwrap().code, ErrorCode::UnknownOutcome);
    assert_eq!(h.command_count("set_thinking_level"), count);
}

#[test]
fn attached_settings_rejection_is_visible_in_query_and_event() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "rejected-settings");
    let generation = h.worker.attached_generation(&key).unwrap();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, false, None);
    let query = h.settings_snapshot(&key);
    assert_eq!(query.failure.as_ref().unwrap().code, ErrorCode::Rejected);
    assert!(!query.pending);
    let mut observed = None;
    while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
        if let BackendEvent::SessionChanged(snapshot) = event.value {
            observed = Some(snapshot.settings.clone());
        }
    }
    assert_eq!(format!("{:?}", observed.unwrap()), format!("{query:?}"));
    assert_eq!(h.command_count("get_state"), 1); // rejection issues no read beyond initialization
}

#[test]
fn dormant_choices_preserve_accepted_setter_failure_until_explicit_recovery() {
    for (acknowledge, expected, recovery) in [
        (false, ErrorCode::UnknownOutcome, SettingsIntent::Retry),
        (
            true,
            ErrorCode::SynchronizationFailed,
            SettingsIntent::Refresh,
        ),
    ] {
        let mut h = harness();
        let catalog: ModelCatalog = serde_json::from_value(serde_json::json!({
            "models":[{"provider":"p","id":"m","name":"Model","reasoning":true}],
            "capabilities":[{"model":{"provider":"p","modelId":"m"},"levels":["low","high"],"defaultThinking":"high","continuationThinking":"low","isVirtual":false}],
            "default":{"model":{"provider":"p","modelId":"m"},"thinking":"high"}
        })).unwrap();
        h.set_offline_reader(Arc::new(move |_| Ok(catalog.clone())));
        let key = h.session_key("accepted-failure-local");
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
        let submit = |h: &mut Harness, intent| {
            let handle = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent,
                })
                .unwrap();
            h.worker.run_once();
            handle.try_poll().unwrap()
        };
        let query = |h: &mut Harness| {
            let handle = h
                .backend
                .query(Query::Settings {
                    session: key.clone(),
                })
                .unwrap();
            h.worker.run_once();
            let RequestPoll::Ready(Ok(QueryResult::Settings(settings))) =
                handle.try_poll().unwrap()
            else {
                panic!("production settings query")
            };
            *settings
        };
        assert!(matches!(
            submit(&mut h, SettingsIntent::Refresh),
            RequestPoll::Ready(Ok(_))
        ));
        let selection = h.worker.state.sessions.sessions[&key.session]
            .settings
            .startup_selection();
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, selection)
            .unwrap();
        h.settle_start(&key.session);
        h.settle_attached_settings(&key);
        let generation = h.worker.attached_generation(&key).unwrap();
        let setter = h.thinking_setter(&key);
        if acknowledge {
            h.reply(&key, generation, &setter, true, None);
            let state = h.issued("get_state");
            h.reply(&key, generation, &state, false, None);
            assert_eq!(query(&mut h).failure.unwrap().code, expected);
        }
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation,
            kind: RuntimeEventKind::Exited { code: Some(1) },
        });
        h.drain_runtime();
        assert!(h.worker.attached_generation(&key).is_none());
        let original = query(&mut h);
        assert_eq!(original.failure.as_ref().unwrap().code, expected);
        assert!(original.confirmed_lease.is_none());
        assert!(
            !h.worker.state.sessions.sessions[&key.session]
                .settings
                .runtime_confirmed
        );
        let commands = h.trace.lock().unwrap().commands.len();
        let starts = h.trace.lock().unwrap().start_calls;
        let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
        for intent in [
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "m".into(),
            }),
            SettingsIntent::Thinking(ThinkingChoice("low".into())),
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "m".into(),
            }),
        ] {
            let RequestPoll::Ready(Err(error)) = submit(&mut h, intent) else {
                panic!("explicit recovery required")
            };
            assert_eq!(error.code, ErrorCode::Busy);
            assert_eq!(format!("{:?}", query(&mut h)), format!("{original:?}"));
            let mut observed = false;
            while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
                if let BackendEvent::SessionChanged(snapshot) = event.value {
                    assert_eq!(format!("{:?}", snapshot.settings), format!("{original:?}"));
                    assert!(snapshot.generation.is_none());
                    observed = true;
                }
            }
            assert!(observed);
            assert_eq!(h.trace.lock().unwrap().commands.len(), commands);
            assert!(!h.worker.state.services.runtime.is_starting(&key.session));
            // Poll jobs can remain queued after exit. Run them and count actual
            // starts so an accidental restart cannot hide in the worker queue.
            h.run_jobs();
            assert_eq!(h.trace.lock().unwrap().start_calls, starts);
            assert!(h.jobs.lock().unwrap().is_empty());
        }
        assert!(matches!(
            submit(&mut h, recovery),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(query(&mut h).failure.is_none());
        assert!(matches!(
            submit(
                &mut h,
                SettingsIntent::Model(ModelChoice {
                    provider: "p".into(),
                    id: "m".into()
                })
            ),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(matches!(
            submit(
                &mut h,
                SettingsIntent::Thinking(ThinkingChoice("low".into()))
            ),
            RequestPoll::Ready(Ok(_))
        ));
        let recovered = query(&mut h);
        assert!(recovered.failure.is_none());
        assert!(recovered.confirmed_lease.is_none());
        assert_eq!(recovered.local.unwrap().thinking.unwrap().0, "low");
        assert_eq!(h.trace.lock().unwrap().commands.len(), commands);
        assert_eq!(h.command_count("set_thinking_level"), 1);
        assert_eq!(h.command_count("set_model"), 0);
        assert!(!h.worker.state.services.runtime.is_starting(&key.session));
        h.run_jobs();
        assert_eq!(h.trace.lock().unwrap().start_calls, starts);
        assert!(h.jobs.lock().unwrap().is_empty());
    }
}

#[test]
fn stale_effective_state_cannot_confirm_and_retry_never_replays_the_setter() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "stale-state");
    let initial = h.settings_snapshot(&key);
    let generation = h.worker.attached_generation(&key).unwrap();
    let setter = h.thinking_setter(&key);
    h.reply(&key, generation, &setter, true, None);
    let state = h.issued("get_state");
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings
        .operation
        .as_mut()
        .unwrap()
        .deadline = Instant::now();
    h.worker.pump();
    let expired = format!("{:?}", h.settings_snapshot(&key));
    h.reply(
        &key,
        generation,
        &state,
        true,
        Some(effective_state(&key, "max")),
    );
    assert_eq!(format!("{:?}", h.settings_snapshot(&key)), expired);
    assert_eq!(h.command_count("get_available_thinking_levels"), 1); // no new levels from stale state
    h.worker
        .settings(key.clone(), SettingsIntent::Retry)
        .unwrap();
    assert_eq!(h.command_count("set_thinking_level"), 1);
    let state = h.issued("get_state");
    h.reply(&key, generation, &state, false, None);
    assert_eq!(
        h.settings_snapshot(&key).failure.unwrap().code,
        ErrorCode::SynchronizationFailed
    );
    assert_eq!(
        h.settings_snapshot(&key)
            .confirmed_lease
            .unwrap()
            .generation,
        generation
    );
    assert_eq!(
        format!("{:?}", h.settings_snapshot(&key).confirmed),
        format!("{:?}", initial.confirmed)
    );
    assert_eq!(
        h.settings_snapshot(&key).confirmed_lease,
        initial.confirmed_lease
    );
}

#[test]
fn flush_persistence_reports_a_durable_revision() {
    let mut h = harness();
    let flush = h.backend.command(Command::FlushPersistence).unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::PersistenceFlushed { revision })) =
        flush.try_poll().unwrap()
    else {
        panic!("expected a persistence flush");
    };
    // The registry already persisted both registrations at composition, so the
    // durable revision is nonzero and stable across the flush.
    assert!(revision >= 1);

    // A registry mutation advances the durable revision reported by flush.
    let project_root = h.project_root.join("flush-project");
    fs::create_dir_all(&project_root).unwrap();
    let register = h
        .backend
        .command(Command::RegisterProject {
            root: project_root,
            display_name: "Flush".into(),
            description: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = register.try_poll().unwrap() else {
        panic!("expected a registered project");
    };
    let flush = h.backend.command(Command::FlushPersistence).unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::PersistenceFlushed { revision: later })) =
        flush.try_poll().unwrap()
    else {
        panic!("expected a persistence flush");
    };
    assert!(later > revision);
}

#[test]
fn query_session_and_settings_project_the_retained_resource() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "project-1");

    let session = h
        .backend
        .query(Query::Session {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Session(snapshot))) = session.try_poll().unwrap() else {
        panic!("expected a session snapshot");
    };
    assert_eq!(snapshot.key, key);
    assert_eq!(snapshot.generation, h.worker.attached_generation(&key));

    let settings = h
        .backend
        .query(Query::Settings {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Settings(_))) = settings.try_poll().unwrap() else {
        panic!("expected settings");
    };
}

#[test]
fn history_query_returns_an_empty_batch_for_a_dormant_identity() {
    let mut h = harness();
    let key = h.session_key("history-1");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    let history = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = history.try_poll().unwrap() else {
        panic!("expected a history batch");
    };
    // No session file: the identity has no history, and the batch is empty
    // rather than fabricated.
    assert!(batch.entries.is_empty());

    // History for an identity that was never opened is a typed refusal.
    let missing = h
        .backend
        .query(Query::History {
            session: h.session_key("never-opened"),
            since: None,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = missing.try_poll().unwrap() else {
        panic!("expected a not-open refusal");
    };
    assert_eq!(error.code, ErrorCode::NotOpen);
}

#[test]
fn settings_refresh_reads_the_offline_catalog_without_starting_pi() {
    let mut h = harness();
    // Open but do not attach: a refresh must not start Pi.
    let key = h.session_key("refresh-1");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::Applied { .. })) = refresh.try_poll().unwrap() else {
        panic!("expected a catalog refresh");
    };
    // The refresh performed a real read and never started a runtime.
    assert_eq!(h.worker.attached_generation(&key), None);

    // The settings snapshot reflects the completed catalog read.
    let settings = h
        .backend
        .query(Query::Settings {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Settings(snapshot))) = settings.try_poll().unwrap()
    else {
        panic!("expected settings");
    };
    assert!(!snapshot.pending, "the read completed and is not pending");
}

#[test]
fn a_failing_catalog_read_is_a_typed_error() {
    let mut h = harness();
    // Swap in a reader that fails; the same service must report a typed error.
    h.set_offline_reader(Arc::new(|_: &Path| Err("catalog is unreadable".to_owned())));
    let key = h.session_key("refresh-fail");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = open.try_poll().unwrap() else {
        panic!("expected acceptance");
    };

    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Retry,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = refresh.try_poll().unwrap() else {
        panic!("expected a typed read failure");
    };
    assert_eq!(error.code, ErrorCode::ReadFailed);
}

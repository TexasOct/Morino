use super::*;

#[test]
fn first_prompt_rename_cannot_authorize_held_reads() {
    for history_first in [false, true] {
        for changed in [false, true] {
            let mut h = harness();
            h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
            let key = h.session_key("rename-held");
            let (path, bytes) = h.saved_fixture(&key.session.0);
            h.held_saved_open(&key);
            h.run_held_job(0);
            let mut reads = std::mem::take(&mut *h.jobs.lock().unwrap());
            assert_eq!(reads.len(), 2);
            let first = admit_test_prompt(&mut h, &key, "original");
            let duplicate = admit_test_prompt(&mut h, &key, "original");
            let prompt = if changed {
                let replacement = admit_test_prompt(&mut h, &key, "replacement");
                for old in [&first, &duplicate] {
                    assert!(
                        matches!(old.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                        if error.code == ErrorCode::Cancelled)
                    );
                }
                replacement
            } else {
                duplicate
            };
            let version = h.worker.deferred_prompt_version(&key).unwrap();
            let rename = h
                .backend
                .command(rename_command(&h, &key, "incidental rename".into()))
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
            // The retained rename cannot authorize a start while either read is held.
            h.run_jobs();
            h.worker.inner.pump();
            let starts = h.trace.lock().unwrap().start_calls;
            eprintln!(
                "held-read rename: starts={}, sends={}, prompt={:?}",
                starts,
                h.command_count("prompt"),
                prompt.try_poll().unwrap()
            );
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            assert!(matches!(
                prompt_outcome(&mut h, prompt.id()),
                octarium_api::requests::RetainedOutcome::Pending(_)
            ));
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            assert_eq!(h.command_count("prompt"), 0);
            assert_eq!(
                h.worker
                    .state
                    .services
                    .runtime
                    .test_start_retry(&key.session),
                None
            );
            reads.remove(if history_first { 0 } else { 1 }).unwrap()();
            h.worker.inner.pump();
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            reads.pop_front().unwrap()();
            h.worker.inner.pump();
            h.run_jobs(); // eligible start completion before the next pump
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            h.worker.inner.pump();
            let receipt = delivered_test_prompt(&prompt);
            assert_eq!(receipt.request, *prompt.id());
            assert_eq!(receipt.prompt_version, Some(version));
            assert!(receipt.lease.generation > 0);
            if !changed {
                assert_eq!(delivered_test_prompt(&first).lease, receipt.lease);
            }
            assert!(matches!(
                prompt_outcome(&mut h, prompt.id()),
                octarium_api::requests::RetainedOutcome::Command(Ok(_))
            ));
            h.drain_runtime();
            let trace = h.trace.lock().unwrap();
            assert_eq!(trace.start_calls, 1);
            assert_eq!(trace.starts[0].3, Some(path.clone()));
            assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "a");
            assert_eq!(
                trace.starts[0].4.thinking,
                Some(octarium_agent_protocol::ThinkingLevel::High)
            );
            drop(trace);
            assert_eq!(h.command_count("prompt"), 1);
            assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
            super::rename::rename_ack(&mut h, &key);
            assert!(matches!(
                rename.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            assert_eq!(h.command_count("set_session_name"), 1);
            assert_eq!(h.command_count("set_model"), 0);
            assert_eq!(h.command_count("set_thinking_level"), 0);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn first_prompt_ready_correlated_history_precedes_unlocked_delivery() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "unlocked-history");
    let before = h.command_count("prompt");
    let generation = h.worker.attached_generation(&key).unwrap();
    let request = h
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
    let raw = serde_json::json!({"type":"response","id":request,"success":true,"data":{
        "entries":[{"type":"message","id":"advanced","parentId":null,
        "message":{"role":"user","content":"authoritative update"}}],"leafId":"advanced"}});
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: crate::pi::process::RuntimeEventKind::Record(crate::pi::protocol::decode_record(raw)),
    });
    h.worker.state.services.runtime.request_poll();
    h.run_jobs(); // completed correlated batch awaiting actual projection
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "stale source");
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    drop(guard); // the lock is available throughout the projecting pump
    h.worker.inner.pump();
    eprintln!(
        "unlocked history: additional sends={}, prompt={:?}",
        h.command_count("prompt") - before,
        prompt.try_poll().unwrap()
    );
    assert!(
        matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error))
        if error.code == ErrorCode::StaleRevision)
    );
    assert!(matches!(prompt_outcome(&mut h, prompt.id()),
        octarium_api::requests::RetainedOutcome::Command(Err(error))
            if error.code == ErrorCode::StaleRevision));
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before);
    assert_eq!(h.worker.deferred_prompt_version(&key), None);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("advanced")
    );
}

#[test]
fn first_prompt_failed_reads_cannot_be_authorized_by_a_failed_rename() {
    for history_first in [false, true] {
        for history_failure in [false, true] {
            let mut h = harness();
            h.worker.state.services.offline_reader = Arc::new(move |_| {
                if history_failure {
                    Ok(local_catalog("a"))
                } else {
                    Err("catalog read refused".into())
                }
            });
            let key = h.session_key("rename-read-failure");
            let (path, bytes) = h.saved_fixture(&key.session.0);
            h.held_saved_open(&key);
            h.run_held_job(0);
            let mut reads = std::mem::take(&mut *h.jobs.lock().unwrap());
            let expected = if history_failure {
                fs::write(&path, b"invalid json\n").unwrap();
                b"invalid json\n".to_vec()
            } else {
                bytes.clone()
            };
            let prompt = admit_test_prompt(&mut h, &key, "must not escape failed reads");
            let rename = h
                .backend
                .command(rename_command(&h, &key, "never retry rename".into()))
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(rename.try_poll().unwrap(), RequestPoll::Pending));
            h.run_jobs();
            h.worker.inner.pump();
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            assert!(matches!(
                prompt_outcome(&mut h, prompt.id()),
                octarium_api::requests::RetainedOutcome::Pending(_)
            ));
            reads.remove(if history_first { 0 } else { 1 }).unwrap()();
            h.worker.inner.pump();
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            reads.pop_front().unwrap()();
            h.worker.inner.pump();
            assert!(
                matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == ErrorCode::ReadFailed)
            );
            assert!(matches!(prompt_outcome(&mut h, prompt.id()),
                octarium_api::requests::RetainedOutcome::Command(Err(error))
                    if error.code == ErrorCode::ReadFailed));
            h.drain_runtime();
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            assert_eq!(h.command_count("prompt"), 0);
            assert_eq!(h.command_count("set_session_name"), 0);
            assert!(
                matches!(rename.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::ReadFailed)
            );
            assert_eq!(fs::read(&path).unwrap(), expected);
            fs::write(&path, &bytes).unwrap();
            h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
            let recovery = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent: octarium_api::commands::SettingsIntent::Retry,
                })
                .unwrap();
            h.worker.run_once();
            assert!(matches!(
                recovery.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            let fresh = admit_test_prompt(&mut h, &key, "explicit fresh admission");
            h.settle_start(&key.session);
            delivered_test_prompt(&fresh);
            assert!(
                matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error))
                if error.code == ErrorCode::ReadFailed)
            );
            assert_eq!(h.command_count("prompt"), 1);
            assert_eq!(h.command_count("set_session_name"), 0);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}

#[test]
fn first_prompt_rejects_an_incidental_pre_read_runtime_instead_of_adopting_it() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
    let key = h.session_key("pre-read-runtime");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    h.run_held_job(0);
    let mut reads = std::mem::take(&mut *h.jobs.lock().unwrap());
    // Deliberately bypass Backend's read gate to preserve the adversarial
    // incidental-generation case. Public Rename now waits for those reads.
    h.worker
        .state
        .services
        .runtime
        .ensure_runtime(&key.session, Default::default())
        .unwrap();
    h.run_jobs(); // actual incidental start completes, but has not attached
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    let prompt = admit_test_prompt(&mut h, &key, "not on this pre-read generation");
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    h.worker.inner.pump();
    eprintln!(
        "incidental pre-read runtime: {:?}",
        prompt.try_poll().unwrap()
    );
    assert!(
        matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error))
        if error.code == ErrorCode::Rejected)
    );
    assert!(matches!(prompt_outcome(&mut h, prompt.id()),
        octarium_api::requests::RetainedOutcome::Command(Err(error))
            if error.code == ErrorCode::Rejected));
    while let Some(read) = reads.pop_front() {
        read();
    }
    h.drain_runtime();
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
    assert_eq!(h.worker.deferred_prompt_version(&key), None);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn first_prompt_replaces_a_pre_read_incidental_retry_with_eligible_selection() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
    let key = h.session_key("rename-retry");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    h.run_held_job(0);
    let mut reads = std::mem::take(&mut *h.jobs.lock().unwrap());
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    assert!(matches!(
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, Default::default()),
        Err(crate::sessions::service::ExecutionFeedback::Busy)
    ));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_start_retry(&key.session),
        Some(0)
    );
    let prompt = admit_test_prompt(&mut h, &key, "capture after reads");
    drop(guard);
    for _ in 0..=crate::sessions::service::MAX_START_RETRIES + 2 {
        h.worker.inner.pump();
    }
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_start_retry(&key.session),
        None
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    while let Some(read) = reads.pop_front() {
        read();
    }
    h.worker.inner.pump();
    h.settle_start(&key.session);
    delivered_test_prompt(&prompt);
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.start_calls, 1);
    assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "a");
    assert_eq!(
        trace.starts[0].4.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::High)
    );
    drop(trace);
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.command_count("set_session_name"), 0);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn first_prompt_pending_observers_survive_retention_pressure_and_share_one_start_token() {
    let mut h = harness();
    let key = h.session_key("retained-first");
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
    h.worker.open_session(key.clone()).unwrap();
    let first = admit_test_prompt(&mut h, &key, "one pending start");
    let version = h.worker.deferred_prompt_version(&key).unwrap();
    let mut observers = Vec::new();
    for _ in 0..=super::super::OUTCOME_CAPACITY {
        observers.push(admit_test_prompt(&mut h, &key, "one pending start"));
    }
    assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        prompt_outcome(&mut h, first.id()),
        octarium_api::requests::RetainedOutcome::Pending(
            octarium_api::requests::RequestPhase::Executing
        )
    ));
    assert_eq!(h.worker.deferred_prompt_version(&key), Some(version));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    h.settle_start(&key.session);
    let first_receipt = delivered_test_prompt(&first);
    for observer in observers {
        let receipt = delivered_test_prompt(&observer);
        assert_eq!(receipt.lease, first_receipt.lease);
        assert_eq!(receipt.prompt_version, Some(version));
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.command_count("prompt"), 1);
    assert!(matches!(
        prompt_outcome(&mut h, first.id()),
        octarium_api::requests::RetainedOutcome::Expired
    ));
}

#[test]
fn first_prompt_delivery_deadline_and_replaced_runtime_report_typed_terminal_outcomes() {
    for deadline in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "delivery-guard");
        let before = h.command_count("prompt");
        let runtime = h.worker.state.services.runtime.test_runtime();
        let mut guard = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "guarded unsent");
        if deadline {
            h.worker.inner.advance_prompts(
                std::time::Instant::now()
                    + crate::sessions::service::START_TIMEOUT
                    + Duration::from_secs(1),
            );
        } else {
            // The adapter creates a replacement generation; the service still
            // owns its original lease and must refuse the actual send.
            guard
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
        drop(guard);
        h.worker.inner.pump();
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("terminal delivery guard");
        };
        assert_eq!(
            error.code,
            if deadline {
                ErrorCode::DeadlineExceeded
            } else {
                ErrorCode::StaleGeneration
            }
        );
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
    }
}

#[test]
fn first_prompt_advanced_catalog_and_correlated_history_retire_unsent_ownership() {
    for catalog in [false, true] {
        let mut h = harness();
        let key = if catalog {
            let key = h.session_key("catalog-guard");
            h.worker.open_session(key.clone()).unwrap();
            key
        } else {
            open_and_attach(&mut h, "source-guard")
        };
        let before = h.command_count("prompt");
        let runtime = h.worker.state.services.runtime.test_runtime();
        if !catalog {
            let generation = h.worker.attached_generation(&key).unwrap();
            let request = h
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
            let raw = serde_json::json!({"type":"response","id":request,"success":true,"data":{
                "entries":[{"type":"message","id":"advanced","parentId":null,
                    "message":{"role":"user","content":"authoritative update"}}],"leafId":"advanced"}});
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation,
                kind: crate::pi::process::RuntimeEventKind::Record(
                    crate::pi::protocol::decode_record(raw),
                ),
            });
            h.worker.state.services.runtime.request_poll();
            h.run_jobs(); // actual poll outcome held before projection
        }
        let guard = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "guarded");
        if catalog {
            let refresh = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent: octarium_api::commands::SettingsIntent::Refresh,
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
        }
        h.worker.inner.pump();
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("advanced input guard");
        };
        assert_eq!(
            error.code,
            if catalog {
                ErrorCode::Rejected
            } else {
                ErrorCode::StaleRevision
            }
        );
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        drop(guard);
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
    }
}

#[test]
fn first_prompt_waits_for_both_reads_and_duplicates_share_actual_delivery() {
    for history_first in [false, true] {
        let mut h = harness();
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
        let key = h.session_key("first-held");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.held_saved_open(&key);
        h.run_held_job(0); // the independent poll queued before discovery adoption
        let reads = std::mem::take(&mut *h.jobs.lock().unwrap());
        assert_eq!(reads.len(), 2);
        let first = admit_test_prompt(&mut h, &key, "submitted\n");
        let version = h.worker.deferred_prompt_version(&key).unwrap();
        let duplicate = admit_test_prompt(&mut h, &key, "submitted\n");
        assert_eq!(h.worker.deferred_prompt_version(&key), Some(version));
        for _ in 0..=crate::sessions::service::MAX_START_RETRIES + 2 {
            h.worker.inner.pump();
        }
        assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(
            duplicate.try_poll().unwrap(),
            RequestPoll::Pending
        ));
        assert!(matches!(
            prompt_outcome(&mut h, first.id()),
            octarium_api::requests::RetainedOutcome::Pending(
                octarium_api::requests::RequestPhase::Executing
            )
        ));
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_start_retry(&key.session),
            None
        );
        assert_eq!(h.command_count("prompt"), 0);
        let mut reads = reads;
        reads.remove(if history_first { 0 } else { 1 }).unwrap()();
        h.worker.inner.pump();
        assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        reads.pop_front().unwrap()();
        h.worker.inner.pump();
        assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
        h.settle_start(&key.session);
        let a = delivered_test_prompt(&first);
        let b = delivered_test_prompt(&duplicate);
        assert_eq!(a.lease, b.lease);
        assert_eq!(a.prompt_version, Some(version));
        assert_eq!(b.prompt_version, Some(version));
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
        assert!(matches!(
            prompt_outcome(&mut h, first.id()),
            octarium_api::requests::RetainedOutcome::Command(Ok(_))
        ));
        assert!(matches!(
            prompt_outcome(&mut h, duplicate.id()),
            octarium_api::requests::RetainedOutcome::Command(Ok(_))
        ));
        h.drain_runtime();
        let trace = h.trace.lock().unwrap();
        assert_eq!(trace.start_calls, 1);
        assert_eq!(trace.starts.len(), 1);
        assert_eq!(trace.starts[0].0, key.session);
        assert_eq!(
            trace.starts[0].1,
            fs::canonicalize(&h.project_root).unwrap()
        );
        assert_eq!(trace.starts[0].2, h._dir.path().join("sessions"));
        assert_eq!(trace.starts[0].3, Some(path.clone()));
        assert_eq!(trace.starts[0].4.model.as_ref().unwrap().provider, "p");
        assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "a");
        assert_eq!(
            trace.starts[0].4.thinking,
            Some(octarium_agent_protocol::ThinkingLevel::High)
        );
        drop(trace);
        assert_eq!(h.command_count("set_session_name"), 0);
        assert_eq!(h.command_count("prompt"), 1);
        assert_eq!(h.command_count("set_model"), 0);
        assert_eq!(h.command_count("set_thinking_level"), 0);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn first_prompt_captures_a_late_explicit_choice_after_catalog_before_history() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
    let key = h.session_key("late-first");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    h.run_held_job(0); // poll; the remaining jobs are history and catalog
    let mut reads = std::mem::take(&mut *h.jobs.lock().unwrap());
    let prompt = admit_test_prompt(&mut h, &key, "late choice");
    reads.remove(1).unwrap()(); // catalog completes, history remains held
    h.worker.inner.pump();
    let choice = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Model(
                octarium_api::commands::ModelChoice {
                    provider: "p".into(),
                    id: "b".into(),
                },
            ),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        choice.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    reads.pop_front().unwrap()();
    h.worker.inner.pump();
    h.settle_start(&key.session);
    delivered_test_prompt(&prompt);
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.start_calls, 1);
    assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "b");
    assert_eq!(
        trace.starts[0].4.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::Off)
    );
    drop(trace);
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn first_prompt_changed_intent_cancels_old_observers_and_preserves_captured_selection() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
    let key = h.session_key("replace-first");
    h.worker.open_session(key.clone()).unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let old = admit_test_prompt(&mut h, &key, "same");
    let duplicate = admit_test_prompt(&mut h, &key, "same");
    let old_version = h.worker.deferred_prompt_version(&key).unwrap();
    let latest = admit_test_prompt(&mut h, &key, "same\n");
    let new_version = h.worker.deferred_prompt_version(&key).unwrap();
    assert!(new_version > old_version);
    for handle in [&old, &duplicate] {
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("superseded");
        };
        assert_eq!(error.code, ErrorCode::Cancelled);
        assert_eq!(
            error.resource,
            Some(Box::new(octarium_api::identity::ResourceKey::Session(
                key.clone()
            )))
        );
        assert!(matches!(
            prompt_outcome(&mut h, handle.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
    }
    for _ in 0..3 {
        h.worker.inner.pump();
    }
    assert!(matches!(latest.try_poll().unwrap(), RequestPoll::Pending));
    drop(guard);
    h.settle_start(&key.session);
    let receipt = delivered_test_prompt(&latest);
    assert_eq!(receipt.prompt_version, Some(new_version));
    h.drain_runtime();
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.start_calls, 1);
    assert_eq!(trace.starts[0].3, None); // actual new-session pathless startup
    assert_eq!(trace.starts[0].4.model.as_ref().unwrap().id, "a");
    assert_eq!(
        trace.starts[0].4.thinking,
        Some(octarium_agent_protocol::ThinkingLevel::High)
    );
    assert_eq!(trace.commands.last().unwrap().2["message"], "same");
    drop(trace);
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.command_count("set_session_name"), 0);
    assert_eq!(h.worker.deferred_prompt_version(&key), None);
}

#[test]
fn first_prompt_attached_busy_later_drains_and_never_replays_after_acceptance() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "attached-busy");
    let before = h.command_count("prompt");
    let runtime = h.worker.state.services.runtime.test_runtime();
    let guard = runtime.lock().unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "next");
    let version = h.worker.deferred_prompt_version(&key).unwrap();
    for _ in 0..3 {
        h.worker.inner.pump();
    }
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        prompt_outcome(&mut h, prompt.id()),
        octarium_api::requests::RetainedOutcome::Pending(_)
    ));
    drop(guard);
    h.drain_runtime();
    let receipt = delivered_test_prompt(&prompt);
    assert_eq!(receipt.prompt_version, Some(version));
    assert_eq!(h.command_count("prompt"), before + 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(
        h.backend.cancel(prompt.id()).unwrap(),
        Cancellation::AlreadyCompleted
    );
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before + 1);
    assert!(matches!(
        prompt_outcome(&mut h, prompt.id()),
        octarium_api::requests::RetainedOutcome::Command(Ok(_))
    ));
}

#[test]
fn first_prompt_transport_failures_are_terminal_and_retained_without_replay() {
    for code in [ErrorCode::Backpressure, ErrorCode::NotRunning] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "transport-first");
        let before = h.command_count("prompt");
        let runtime = h.worker.state.services.runtime.test_runtime();
        runtime.lock().unwrap().send_error = Some(if code == ErrorCode::Backpressure {
            RuntimeCommandError::Backpressure {
                session_id: key.session.clone(),
                capacity: 1,
            }
        } else {
            RuntimeCommandError::Disconnected {
                session_id: key.session.clone(),
            }
        });
        let prompt = admit_test_prompt(&mut h, &key, "unsent");
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("terminal refusal");
        };
        assert_eq!(error.code, code);
        let diagnostics = |snapshot: &octarium_api::snapshots::SessionSnapshot| {
            snapshot.conversation.timeline.iter()
            .filter(|item| matches!(item, crate::domain::TimelineItem::Diagnostic { message, .. } if message == &error.detail)).count()
        };
        let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
        assert_eq!(
            diagnostics(snapshot.sessions.iter().find(|s| s.key == key).unwrap()),
            1
        );
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        runtime.lock().unwrap().send_error = None;
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
        let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
        assert_eq!(
            diagnostics(snapshot.sessions.iter().find(|s| s.key == key).unwrap()),
            1
        );
    }
}

#[test]
fn first_prompt_start_failure_and_timeout_settle_original_handle_and_retire_late_start() {
    for timeout in [false, true] {
        let mut h = harness();
        let key = h.session_key("startup-first");
        h.worker.open_session(key.clone()).unwrap();
        let runtime = h.worker.state.services.runtime.test_runtime();
        if !timeout {
            runtime.lock().unwrap().start_error = Some("fixture start failure".into());
        }
        let prompt = admit_test_prompt(&mut h, &key, "unsent");
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        if timeout {
            h.worker.state.services.runtime.tick_startups(
                std::time::Instant::now()
                    + crate::sessions::service::START_TIMEOUT
                    + Duration::from_secs(1),
            );
            h.worker.inner.pump();
        } else {
            h.run_jobs();
            h.worker.inner.pump();
        }
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("startup terminal outcome");
        };
        assert_eq!(
            error.code,
            if timeout {
                ErrorCode::DeadlineExceeded
            } else {
                ErrorCode::WorkerFailed
            }
        );
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        h.drain_runtime();
        assert_eq!(h.worker.attached_generation(&key), None);
        assert_eq!(h.command_count("prompt"), 0);
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        if timeout {
            assert_eq!(runtime.lock().unwrap().stop_calls.len(), 1);
        }
    }
}

#[test]
fn first_prompt_start_contention_and_attached_delivery_contention_are_bounded() {
    for attached in [false, true] {
        let mut h = harness();
        let key = if attached {
            open_and_attach(&mut h, "bounded-first")
        } else {
            let key = h.session_key("bounded-first");
            h.worker.open_session(key.clone()).unwrap();
            key
        };
        let before = h.command_count("prompt");
        let runtime = h.worker.state.services.runtime.test_runtime();
        let guard = runtime.lock().unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "busy");
        for _ in 0..=crate::sessions::service::MAX_START_RETRIES + 2 {
            h.worker.inner.pump();
        }
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("bounded contention");
        };
        assert_eq!(error.code, ErrorCode::WorkerFailed);
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        drop(guard);
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before);
        assert_eq!(h.trace.lock().unwrap().start_calls, usize::from(attached));
    }
}

#[test]
fn first_prompt_read_failure_requires_explicit_recovery_and_new_admission() {
    for history_failure in [false, true] {
        let mut h = harness();
        let key = h.session_key("read-failure-first");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
        h.held_saved_open(&key);
        if history_failure {
            fs::write(&path, b"invalid json\n").unwrap();
        } else {
            // Retire the initial catalog and admit a real failing Refresh.
            h.worker.state.services.offline_reader =
                Arc::new(|_| Err("fixture catalog failure".into()));
            let refresh = h
                .backend
                .command(Command::Settings {
                    session: key.clone(),
                    intent: octarium_api::commands::SettingsIntent::Refresh,
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
        }
        let prompt = admit_test_prompt(&mut h, &key, "failed read");
        h.run_jobs();
        h.worker.inner.pump();
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("read failure settles prompt");
        };
        assert_eq!(error.code, ErrorCode::ReadFailed);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        fs::write(&path, &bytes).unwrap();
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
        h.drain_runtime();
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        let recovery = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Retry,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            recovery.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        let fresh = admit_test_prompt(&mut h, &key, "new admission");
        h.settle_start(&key.session);
        delivered_test_prompt(&fresh);
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        assert_eq!(h.command_count("prompt"), 1);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn first_prompt_actual_prepare_cancel_retires_held_reads_and_started_workers() {
    for started in [false, true] {
        let mut h = harness();
        let key = h.session_key("prepared-first");
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
        let (path, bytes) = h.saved_fixture(&key.session.0);
        if started {
            h.worker.open_session(key.clone()).unwrap();
        } else {
            h.held_saved_open(&key);
        }
        let prompt = admit_test_prompt(&mut h, &key, "prepared unsent");
        let prepare = h
            .backend
            .command(Command::PrepareWorkspaceRelease {
                workspace: h.workspace.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(octarium_api::CommandResult::Prepared(preparation))) =
            prepare.try_poll().unwrap()
        else {
            panic!("actual preparation");
        };
        let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
            panic!("preparation retires prompt");
        };
        assert_eq!(error.code, ErrorCode::Rejected);
        let cancel = h
            .backend
            .command(Command::CancelWorkspaceRelease {
                token: preparation.token,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            cancel.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), 0);
        assert_eq!(h.worker.attached_generation(&key), None);
        assert_eq!(h.worker.deferred_prompt_version(&key), None);
        assert_eq!(h.trace.lock().unwrap().start_calls, usize::from(started));
        assert!(matches!(
            prompt_outcome(&mut h, prompt.id()),
            octarium_api::requests::RetainedOutcome::Command(Err(_))
        ));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn first_prompt_close_reopen_does_not_adopt_or_send_a_retired_start() {
    let mut h = harness();
    let key = h.session_key("reopened-first");
    h.worker.open_session(key.clone()).unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "old tab intent");
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared { token, .. })) =
        prepare.try_poll().unwrap()
    else {
        panic!("close preparation");
    };
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    let close = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        close.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let reopen = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        reopen.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    h.drain_runtime();
    assert_eq!(h.worker.attached_generation(&key), None);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    let fresh = admit_test_prompt(&mut h, &key, "replacement tab");
    h.settle_start(&key.session);
    delivered_test_prompt(&fresh);
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 2);
}

#[test]
fn first_prompt_dropped_handle_and_subscription_preserve_owned_delivery_and_query() {
    let mut h = harness();
    let key = h.session_key("unobserved-first");
    h.worker.open_session(key.clone()).unwrap();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "keep owned");
    let request = prompt.id().clone();
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    drop(prompt);
    drop(bootstrap);
    h.settle_start(&key.session);
    let octarium_api::requests::RetainedOutcome::Command(Ok(result)) =
        prompt_outcome(&mut h, &request)
    else {
        panic!("retained unobserved acceptance");
    };
    let octarium_api::CommandResult::Delivered(receipt) = *result else {
        panic!("delivery receipt");
    };
    assert_eq!(receipt.request, request);
    assert!(receipt.lease.generation > 0);
    assert!(receipt.prompt_version.is_some_and(|v| v > 0));
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
}

#[test]
fn runtime_command_rejection_preserves_rejected_code_and_detail_without_worker_failed() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "rejected-prompt");
    let detail = "Targeted command is not in the current Agent inventory";
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .send_error = Some(octarium_agent_protocol::AgentCommandError::Rejected {
        code: Some("command_not_available".into()),
        message: detail.into(),
    });
    let prompt = admit_test_prompt(&mut h, &key, "rejected");
    h.worker.inner.pump();
    let RequestPoll::Ready(Err(error)) = prompt.try_poll().unwrap() else {
        panic!("expected definite rejection");
    };
    assert_eq!(error.code, ErrorCode::Rejected);
    assert_eq!(error.detail, detail);
    assert_ne!(error.code, ErrorCode::WorkerFailed);
    assert!(!error.detail.contains("invalid runtime command"));
    assert_eq!(
        h.worker.state.services.runtime.last_feedback(&key.session),
        Some(&crate::sessions::service::ExecutionFeedback::Rejected(
            detail.into()
        ))
    );
}

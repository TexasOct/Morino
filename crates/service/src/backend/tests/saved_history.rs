use octarium_api::{
    CommandResult, QueryResult,
    commands::{ModelChoice, SettingsIntent, ThinkingChoice},
    events::{BackendEvent, SubscriptionPoll},
};
use octarium_domain::HistoryApplyMode;
use serde_json::Value;

use super::*;

#[test]
fn saved_opening_hydrates_exact_path_title_raw_entries_and_cursor_without_pi() {
    let mut h = harness();
    let key = h.session_key("header-identity");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let open = h.held_saved_open(&key);
    drop(open);
    drop(bootstrap);
    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(query.try_poll().unwrap(), RequestPoll::Pending));
    h.run_held_job(1); // saved history, after the poll scheduled by pump
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(QueryResult::History(batch))) = query.try_poll().unwrap() else {
        panic!("retained full history");
    };
    assert_eq!(batch.entries.len(), 8);
    assert_eq!(batch.leaf_id.as_deref(), Some("tail"));
    assert_eq!(
        batch.entries[6].meta.raw.value()["payload"],
        serde_json::json!([1,{"unknown":true}])
    );
    let resource = &h.worker.state.sessions.sessions[&key.session];
    assert_eq!(resource.summary().session_file.as_ref(), Some(&path));
    assert_eq!(
        resource.summary().workspace_root,
        h.project_root.canonicalize().unwrap()
    );
    assert_eq!(
        resource.summary().name.as_deref(),
        Some("Exact saved title")
    );
    assert_eq!(
        resource.summary().first_message.as_deref(),
        Some("First exact message next line")
    );
    assert_eq!(
        resource.conversation().last_entry_id.as_deref(),
        Some("tail")
    );
    assert_eq!(
        resource
            .settings
            .recorded
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "a"
    );
    assert_eq!(
        resource
            .settings
            .recorded
            .as_ref()
            .unwrap()
            .thinking
            .as_ref()
            .unwrap()
            .as_str(),
        "high"
    );
    assert_eq!(resource.conversation().hidden_history_entries.len(), 2);
    let QueryResult::History(incremental) = h
        .worker
        .session_history(key.clone(), Some("user".into()))
        .unwrap()
    else {
        panic!("incremental history");
    };
    assert_eq!(
        incremental
            .entries
            .iter()
            .filter_map(|entry| entry.meta.id.as_deref())
            .collect::<Vec<_>>(),
        ["discarded", "hidden", "title", "future", "tail"]
    );
    assert_eq!(incremental.leaf_id, batch.leaf_id);
    let error = h
        .worker
        .session_history(key.clone(), Some("missing".into()))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Rejected);
    assert_eq!(
        error.detail,
        "History cursor is unavailable; request full history"
    );
    assert_eq!(
        error.resource,
        Some(Box::new(octarium_api::identity::ResourceKey::Session(
            key.clone()
        )))
    );
    let QueryResult::History(empty) = h
        .worker
        .session_history(key.clone(), Some("tail".into()))
        .unwrap()
    else {
        panic!("tail query");
    };
    assert!(empty.entries.is_empty());
    assert_eq!(empty.leaf_id.as_deref(), Some("tail"));
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .apply_history_batch(batch.clone(), HistoryApplyMode::Incremental);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .len(),
        8
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .leaf_id = Some("user".into());
    let QueryResult::History(branch) = h
        .worker
        .session_history(key.clone(), Some("future".into()))
        .unwrap()
    else {
        panic!("branch query");
    };
    assert_eq!(branch.entries[0].meta.id.as_deref(), Some("tail"));
    assert_eq!(branch.leaf_id.as_deref(), Some("user"));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("tail")
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert!(h.worker.attached_generation(&key).is_none());
}

#[test]
fn saved_history_and_catalog_settle_in_either_order_without_default_flash() {
    for catalog_first in [true, false] {
        let mut h = harness();
        let key = h.session_key("orders");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
        let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
        h.held_saved_open(&key);
        let history = h.jobs.lock().unwrap().remove(1).unwrap();
        let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
        if catalog_first {
            catalog();
            h.worker.inner.pump();
            assert!(h.settings_snapshot(&key).local.is_none());
            history();
        } else {
            history();
            h.worker.inner.pump();
            assert!(h.settings_snapshot(&key).local.is_none());
            assert!(
                h.worker.state.sessions.sessions[&key.session]
                    .settings
                    .catalog_loading
            );
            catalog();
        }
        h.worker.inner.pump();
        let settings = h.settings_snapshot(&key);
        assert_eq!(
            settings.local.as_ref().unwrap().model.as_ref().unwrap().id,
            "a"
        );
        assert_eq!(
            settings
                .local
                .as_ref()
                .unwrap()
                .thinking
                .as_ref()
                .unwrap()
                .0,
            "high"
        );
        assert!(settings.confirmed_lease.is_none());
        let mut last_event = None;
        while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
            if let BackendEvent::SessionChanged(snapshot) = event.value {
                last_event = Some(snapshot);
            }
        }
        let last_event = last_event.expect("opening published final projection");
        assert_eq!(last_event.key, key);
        assert_eq!(last_event.generation, None);
        assert_eq!(
            last_event.conversation.last_entry_id.as_deref(),
            Some("tail")
        );
        assert_eq!(
            format!("{:?}", last_event.settings),
            format!("{settings:?}")
        );
        let snapshot = h.backend.snapshot_subscribe(vec![], None).unwrap().snapshot;
        assert_eq!(
            format!("{:?}", snapshot.sessions[0].settings),
            format!("{settings:?}")
        );
        assert!(
            h.worker.state.sessions.sessions[&key.session]
                .settings
                .operation
                .is_none()
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn held_discovery_rejects_closed_incarnation_and_saved_tabs_hydrate_independently() {
    let mut h = harness();
    let a = h.session_key("saved-a");
    let b = h.session_key("saved-b");
    let (path_a, bytes_a) = h.saved_fixture(&a.session.0);
    let (path_b, bytes_b) = h.saved_fixture(&b.session.0);
    let old = h
        .backend
        .command(Command::OpenSession { session: a.clone() })
        .unwrap();
    let open_a = h
        .backend
        .command(Command::OpenSession { session: a.clone() })
        .unwrap();
    let open_b = h
        .backend
        .command(Command::OpenSession { session: b.clone() })
        .unwrap();
    h.worker.inner.run_once();
    let old_discovery = h.jobs.lock().unwrap().pop_front().unwrap();
    h.run_held_job(0);
    h.run_held_job(0);
    h.worker.inner.pump();
    assert!(matches!(
        open_a.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(
        open_b.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let CommandResult::SessionClosePrepared { token, .. } =
        h.worker.prepare_session_close(a.clone()).unwrap()
    else {
        panic!("close");
    };
    h.worker.commit_session_close(token).unwrap();
    let reopen = h
        .backend
        .command(Command::OpenSession { session: a.clone() })
        .unwrap();
    h.worker.inner.run_once();
    let new_discovery = h.jobs.lock().unwrap().pop_back().unwrap();
    new_discovery();
    h.worker.inner.pump();
    assert!(matches!(
        reopen.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    old_discovery();
    h.worker.inner.pump();
    assert!(
        matches!(old.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    h.worker.settle_opening();
    for key in [&a, &b] {
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert_eq!(resource.conversation().history_entries.len(), 8);
        assert_eq!(
            resource.conversation().last_entry_id.as_deref(),
            Some("tail")
        );
        assert_eq!(
            resource
                .settings
                .recorded
                .as_ref()
                .unwrap()
                .model
                .as_ref()
                .unwrap()
                .id,
            "a"
        );
        assert!(h.worker.attached_generation(key).is_none());
    }
    assert_eq!(fs::read(path_a).unwrap(), bytes_a);
    assert_eq!(fs::read(path_b).unwrap(), bytes_b);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn saved_history_failure_retains_pending_catalog_and_exact_source() {
    for failure in ["missing", "header", "cycle", "ancestor", "read"] {
        let mut h = harness();
        let key = h.session_key("read-errors");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
        h.held_saved_open(&key);
        let history = h.jobs.lock().unwrap().remove(1).unwrap();
        let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
        match failure {
            "missing" => fs::remove_file(&path).unwrap(),
            "header" => fs::write(
                &path,
                String::from_utf8(bytes.clone()).unwrap().replacen(
                    "read-errors",
                    "wrong-header",
                    1,
                ),
            )
            .unwrap(),
            "cycle" => fs::write(
                &path,
                String::from_utf8(bytes.clone())
                    .unwrap()
                    .replace("\"parentId\":\"future\"", "\"parentId\":\"tail\""),
            )
            .unwrap(),
            "ancestor" => fs::write(
                &path,
                String::from_utf8(bytes.clone())
                    .unwrap()
                    .replace("\"parentId\":\"future\"", "\"parentId\":\"absent\""),
            )
            .unwrap(),
            "read" => fs::write(
                &path,
                format!(
                    "{}invalid-json\n",
                    String::from_utf8(bytes.clone()).unwrap()
                ),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        let failed_bytes = fs::read(&path).ok();
        history();
        h.worker.inner.pump();
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert!(resource.settings.catalog_loading);
        assert!(resource.settings.operation.is_some());
        assert!(resource.conversation().history_entries.is_empty());
        let error = h.worker.session_history(key.clone(), None).unwrap_err();
        assert_eq!(
            error.code,
            if failure == "missing" {
                ErrorCode::SourceMissing
            } else {
                ErrorCode::ReadFailed
            }
        );
        assert!(error.resource.is_some());
        catalog();
        h.worker.inner.pump();
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert!(resource.settings.catalog_loaded);
        assert!(!resource.settings.catalog_loading);
        assert!(resource.settings.local.is_none());
        assert!(resource.settings.failure.is_some());
        assert_eq!(fs::read(&path).ok(), failed_bytes);
        fs::write(&path, &bytes).unwrap();
        let retry = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: SettingsIntent::Retry,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            retry.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        assert!(h.worker.session_history(key.clone(), None).is_ok());
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn saved_catalog_supersession_and_explicit_choice_reject_old_defaults() {
    let mut h = harness();
    let key = h.session_key("superseded");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
    h.held_saved_open(&key);
    let history = h.jobs.lock().unwrap().remove(1).unwrap();
    let old_catalog = h.jobs.lock().unwrap().remove(1).unwrap();
    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
    let new_catalog = h.jobs.lock().unwrap().pop_back().unwrap();
    new_catalog();
    h.worker.inner.pump();
    assert!(matches!(
        refresh.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.settings_snapshot(&key).local.is_none());
    h.worker
        .inner
        .settings(
            key.clone(),
            SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        )
        .unwrap();
    let explicit = h.settings_snapshot(&key);
    old_catalog();
    h.worker.inner.pump();
    assert_eq!(
        format!("{:?}", h.settings_snapshot(&key)),
        format!("{explicit:?}")
    );
    history();
    h.worker.inner.pump();
    assert_eq!(
        h.settings_snapshot(&key).local.unwrap().model.unwrap().id,
        "b"
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .local_explicit
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .recorded
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "a"
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn saved_completion_rejects_reopened_identity_and_advanced_history() {
    for reopen in [true, false] {
        let mut h = harness();
        let key = h.session_key("stale-opening");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.held_saved_open(&key);
        let history = h.jobs.lock().unwrap().remove(1).unwrap();
        let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
        let query = h
            .backend
            .query(Query::History {
                session: key.clone(),
                since: None,
            })
            .unwrap();
        h.worker.inner.run_once();
        if reopen {
            let CommandResult::SessionClosePrepared { token, .. } =
                h.worker.prepare_session_close(key.clone()).unwrap()
            else {
                panic!("close preparation");
            };
            h.worker.commit_session_close(token).unwrap();
            fs::write(
                &path,
                String::from_utf8(bytes.clone())
                    .unwrap()
                    .replace("Exact saved title", "New saved title"),
            )
            .unwrap();
            let new_open = h
                .backend
                .command(Command::OpenSession {
                    session: key.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            // The discovery job follows the earlier empty poll.
            h.run_held_job(1);
            h.worker.inner.pump();
            assert!(matches!(
                new_open.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            history();
            catalog();
            h.worker.inner.pump();
            assert!(
                h.worker.state.sessions.sessions[&key.session]
                    .conversation()
                    .history_entries
                    .is_empty()
            );
            assert!(matches!(
                query.try_poll().unwrap(),
                RequestPoll::Ready(Err(_))
            ));
            h.worker.settle_opening();
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session]
                    .summary()
                    .name
                    .as_deref(),
                Some("New saved title")
            );
            let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
            let expected: Vec<Value> = fs::read_to_string(&path)
                .unwrap()
                .lines()
                .skip(1)
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(
                conversation
                    .history_entries
                    .iter()
                    .map(|e| e.raw.clone())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(conversation.last_entry_id.as_deref(), Some("tail"));
        } else {
            let batch = octarium_pi::history::entry::decode_history_batch(
                serde_json::json!({"entries":[{"type":"future","id":"advanced","parentId":null}],"leafId":"advanced"}),
            );
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .conversation_mut()
                .apply_history_batch(batch, HistoryApplyMode::Full);
            let revision = h.worker.state.sessions.sessions[&key.session]
                .transcript_revision()
                .sources;
            history();
            catalog();
            h.worker.inner.pump();
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session]
                    .transcript_revision()
                    .sources,
                revision
            );
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session]
                    .conversation()
                    .last_entry_id
                    .as_deref(),
                Some("advanced")
            );
            let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
            assert_eq!(conversation.history_entries.len(), 1);
            assert_eq!(
                conversation.history_entries[0].raw,
                serde_json::json!({"type":"future","id":"advanced","parentId":null})
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(matches!(
                query.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
        }
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn saved_workers_cannot_replace_attached_confirmation_or_start_reservation() {
    for attach in [true, false] {
        let mut h = harness();
        let key = h.session_key("transition");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.held_saved_open(&key);
        let history = h.jobs.lock().unwrap().remove(1).unwrap();
        let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
        h.worker
            .state
            .services
            .runtime
            .ensure_runtime(&key.session, RecordedSelection::default())
            .unwrap();
        h.worker.inner.pump();
        if attach {
            h.settle_start(&key.session);
            let generation = h.worker.attached_generation(&key).unwrap();
            h.worker.refresh_attached_settings(&key).unwrap();
            let state = h.issued("get_state");
            h.reply(&key, generation, &state, true, Some(serde_json::json!({"sessionId":key.session.0,"model":{"provider":"p","id":"a","name":"A","reasoning":true},"thinkingLevel":"high"})));
            let levels = h.issued("get_available_thinking_levels");
            h.reply(
                &key,
                generation,
                &levels,
                true,
                Some(serde_json::json!({"levels":["low","high"]})),
            );
            assert!(h.settings_snapshot(&key).confirmed_lease.is_some());
        }
        let before = format!("{:?}", h.settings_snapshot(&key));
        let revision = h.worker.state.sessions.sessions[&key.session]
            .transcript_revision()
            .sources;
        history();
        catalog();
        h.worker.inner.pump();
        assert_eq!(format!("{:?}", h.settings_snapshot(&key)), before);
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .transcript_revision()
                .sources,
            revision
        );
        assert!(
            h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .history_entries
                .is_empty()
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(h.command_count("set_model"), 0);
        assert_eq!(h.command_count("set_thinking_level"), 0);
        assert_eq!(h.command_count("set_session_name"), 0);
    }
}

#[test]
fn saved_titles_and_virtual_continuation_use_reader_and_catalog_facts() {
    for title in [
        None,
        Some("Generated first message"),
        Some("Explicit exact title"),
    ] {
        for virtual_registered in [false, true] {
            let mut h = harness();
            let key = h.session_key("titles-and-routing");
            let path = h
                ._dir
                .path()
                .join("sessions/unrelated-title-filename.jsonl");
            let mut records = vec![
                serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":h.project_root}),
            ];
            if title.is_some() {
                records.push(serde_json::json!({"type":"model_change","id":"marker","parentId":null,"provider":"p","modelId":"a"}));
                records.push(serde_json::json!({"type":"message","id":"user","parentId":"marker","message":{"role":"user","content":"Generated first message"}}));
                records.push(serde_json::json!({"type":"message","id":"answer","parentId":"user","message":{"role":"assistant","api":"physical","provider":"p","model":"b","content":"Exact answer"}}));
                if title == Some("Explicit exact title") {
                    records.push(serde_json::json!({"type":"session_info","id":"title","parentId":"answer","name":"Explicit exact title"}));
                }
            }
            let bytes = records
                .iter()
                .map(|record| format!("{record}\n"))
                .collect::<String>()
                .into_bytes();
            fs::write(&path, &bytes).unwrap();
            let mut catalog = local_catalog("a");
            catalog.capabilities[0].virtual_model = virtual_registered;
            h.worker.state.services.offline_reader = Arc::new(move |_| Ok(catalog.clone()));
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
            let resource = &h.worker.state.sessions.sessions[&key.session];
            assert_eq!(
                resource.summary().display_name_or("Unnamed"),
                title.unwrap_or("Unnamed")
            );
            let local = resource.settings.local.as_ref().unwrap();
            assert_eq!(
                local.model.as_ref().unwrap().id,
                if title.is_none() || virtual_registered {
                    "a"
                } else {
                    "b"
                }
            );
            assert_eq!(
                local.thinking_level.as_ref().unwrap().as_str(),
                if title.is_none() {
                    "high"
                } else if virtual_registered {
                    "low"
                } else {
                    "off"
                }
            );
            assert_eq!(fs::read(path).unwrap(), bytes);
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            assert!(h.trace.lock().unwrap().commands.is_empty());
        }
    }
}

#[test]
fn saved_discovery_and_workspace_transition_never_reopen_a_closed_tab() {
    let mut h = harness();
    let key = h.session_key("catalog-only");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let discovery = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        discovery.try_poll().unwrap(),
        RequestPoll::Pending
    ));
    h.run_held_job(0);
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(QueryResult::Sessions(records))) = discovery.try_poll().unwrap()
    else {
        panic!("discovered summary");
    };
    assert_eq!(records[0].key, key);
    assert_eq!(records[0].summary.session_file.as_ref(), Some(&path));
    assert!(h.worker.state.sessions.is_empty());
    assert!(
        h.worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .is_none()
    );
    // Drain the scheduled empty poll before holding the next discovery.
    h.run_jobs();
    h.held_saved_open(&key);
    let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
    let history = h.jobs.lock().unwrap().pop_back().unwrap();
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .prepare_workspace_switch(42)
        .unwrap();
    h.worker.inner.pump();
    history();
    catalog();
    h.worker.inner.pump();
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .history_entries
            .is_empty()
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .cancel_workspace_switch(42)
        .unwrap();
    let CommandResult::SessionClosePrepared { token, .. } =
        h.worker.prepare_session_close(key.clone()).unwrap()
    else {
        panic!("close");
    };
    h.worker.commit_session_close(token).unwrap();
    let discovery = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        discovery.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn saved_retry_waits_for_current_catalog_in_both_orders_and_preserves_explicit_choices() {
    for history_first in [true, false] {
        for catalog_failure in [true, false] {
            for explicit in [true, false] {
                let mut h = harness();
                let key = h.session_key("refreshed-defaults");
                let path = h._dir.path().join("sessions/refresh.jsonl");
                let header = serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":h.project_root});
                fs::write(&path, format!("{header}\ninvalid-json\n")).unwrap();
                h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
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
                assert!(h.settings_snapshot(&key).local.is_none());
                assert!(
                    h.worker.state.sessions.sessions[&key.session]
                        .settings
                        .local_default
                        .is_some()
                );
                if explicit {
                    h.worker
                        .inner
                        .settings(
                            key.clone(),
                            SettingsIntent::Model(ModelChoice {
                                provider: "p".into(),
                                id: "a".into(),
                            }),
                        )
                        .unwrap();
                    h.worker
                        .inner
                        .settings(
                            key.clone(),
                            SettingsIntent::Thinking(ThinkingChoice("low".into())),
                        )
                        .unwrap();
                }
                let bytes = format!("{header}\n{}\n", serde_json::json!({"type":"message","id":"user","parentId":null,"message":{"role":"user","content":"Saved continuation without markers"}})).into_bytes();
                fs::write(&path, &bytes).unwrap();
                h.worker.state.services.offline_reader = Arc::new(move |_| {
                    if catalog_failure {
                        Err("current catalog failed".into())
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
                assert!(matches!(retry.try_poll().unwrap(), RequestPoll::Pending));
                let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
                let history = h.jobs.lock().unwrap().pop_back().unwrap();
                if history_first {
                    history();
                    h.worker.inner.pump();
                    assert!(
                        h.worker.state.sessions.sessions[&key.session]
                            .settings
                            .catalog_loading
                    );
                    if !explicit {
                        assert!(h.settings_snapshot(&key).local.is_none());
                    }
                    assert!(matches!(retry.try_poll().unwrap(), RequestPoll::Pending));
                    catalog();
                } else {
                    catalog();
                    h.worker.inner.pump();
                    if !explicit {
                        assert!(h.settings_snapshot(&key).local.is_none());
                    }
                    history();
                }
                h.worker.inner.pump();
                let settings = h.settings_snapshot(&key);
                assert!(
                    h.worker.state.sessions.sessions[&key.session]
                        .conversation()
                        .history_entries
                        .iter()
                        .any(|entry| entry.id.as_deref() == Some("user")),
                    "catalog failure must not invalidate the matching saved history"
                );
                if explicit {
                    let selection = settings.local.as_ref().unwrap();
                    assert_eq!(selection.model.as_ref().unwrap().id, "a");
                    assert_eq!(selection.thinking.as_ref().unwrap().0, "low");
                } else if catalog_failure {
                    assert!(settings.local.is_none());
                } else {
                    let selection = settings.local.as_ref().unwrap();
                    assert_eq!(selection.model.as_ref().unwrap().id, "b");
                    assert_eq!(selection.thinking.as_ref().unwrap().0, "off");
                }
                if catalog_failure {
                    assert!(
                        matches!(retry.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::ReadFailed)
                    );
                    assert_eq!(
                        h.worker.state.sessions.sessions[&key.session]
                            .conversation()
                            .timeline
                            .iter()
                            .filter(|item| matches!(item, octarium_domain::TimelineItem::Diagnostic { message, .. } if message == "current catalog failed"))
                            .count(),
                        1,
                        "the deferred catalog diagnostic is retained exactly once"
                    );
                    assert_eq!(
                        settings.failure.as_ref().unwrap().detail,
                        "current catalog failed"
                    );
                } else {
                    assert!(matches!(
                        retry.try_poll().unwrap(),
                        RequestPoll::Ready(Ok(_))
                    ));
                    assert!(settings.failure.is_none());
                }
                assert_eq!(fs::read(path).unwrap(), bytes);
                assert_eq!(h.trace.lock().unwrap().start_calls, 0);
                assert!(h.trace.lock().unwrap().commands.is_empty());
            }
        }
    }
}

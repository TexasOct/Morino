use octarium_agent_protocol::AgentObservation;
use octarium_api::{
    self as api, CommandResult,
    commands::{ModelChoice, SettingsIntent},
    events::{BackendEvent, Subscription, SubscriptionPoll},
    snapshots::SettingsSnapshot,
};
use octarium_pi::process::RuntimeEventKind;
use serde_json::Value;

use super::*;

#[test]
fn publication_shares_one_immutable_version_with_all_observers() {
    let mut h = harness();
    let key = h.session_key("shared-snapshot");
    h.worker.open_session(key.clone()).unwrap();
    let a = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let b = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(Arc::ptr_eq(
        &a.snapshot.sessions[0],
        &b.snapshot.sessions[0]
    ));
    h.worker.publish_session(&key.session).unwrap();
    let event_snapshot = |reader: &Subscription<BackendEvent>| {
        let SubscriptionPoll::Event(event) = reader.try_poll().unwrap() else {
            panic!("publication")
        };
        let BackendEvent::SessionChanged(snapshot) = event.value else {
            panic!("session")
        };
        snapshot
    };
    let published_a = event_snapshot(&a.subscription);
    let published_b = event_snapshot(&b.subscription);
    let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(Arc::ptr_eq(&published_a, &published_b));
    assert!(Arc::ptr_eq(&published_a, &fresh.snapshot.sessions[0]));
    assert!(!Arc::ptr_eq(&published_a, &a.snapshot.sessions[0]));
}

#[test]
fn retained_bootstrap_after_publication_preserves_atomic_cursor_and_event_order() {
    let mut h = harness();
    let first = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let key = h.session_key("bootstrap-retained");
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
    let mut last = first.snapshot.cursor;
    while let SubscriptionPoll::Event(event) = first.subscription.try_poll().unwrap() {
        assert!(event.cursor.revision > last.revision);
        last = event.cursor;
    }
    assert!(last.revision > 0);
    drop(first.subscription);
    let resumed = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert_eq!(resumed.snapshot.cursor, last);
    assert!(
        resumed
            .snapshot
            .sessions
            .iter()
            .any(|session| session.key == key)
    );
    assert!(matches!(
        resumed.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    let later = h.session_key("bootstrap-later");
    let open_later = h
        .backend
        .command(Command::OpenSession {
            session: later.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open_later.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let mut publications = 0;
    while let SubscriptionPoll::Event(event) = resumed.subscription.try_poll().unwrap() {
        assert_eq!(event.cursor.service, last.service);
        assert_eq!(event.cursor.revision, last.revision + 1);
        last = event.cursor;
        if let BackendEvent::SessionChanged(session) = event.value {
            assert_eq!(session.key, later);
            publications += 1;
        }
    }
    assert!(publications > 0);
    assert_eq!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .cursor,
        last
    );
}

#[test]
fn snapshot_projection_saved_reads_are_independent_and_summary_is_retained() {
    for catalog_first in [false, true] {
        let mut h = harness();
        let key = h.session_key("snapshot-saved");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        h.held_saved_open(&key);
        let initial = projection_equivalence(&mut h, &key, &observation.subscription);
        assert_eq!(initial.summary.session_file.as_ref(), Some(&path));
        assert_eq!(
            initial.summary.workspace_root,
            fs::canonicalize(&h.project_root).unwrap()
        );
        assert!(initial.opening.as_ref().unwrap().history_loading);
        assert!(initial.settings.catalog_loading);
        assert!(!initial.settings.catalog_loaded);
        let progress = initial.settings.operation.unwrap();
        assert_eq!(progress.stage, api::snapshots::SettingsStage::Loading);
        assert!(!progress.state_done && !progress.levels_done && progress.history_done);
        let history = h.jobs.lock().unwrap().remove(1).unwrap();
        let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
        let (first, second) = if catalog_first {
            (catalog, history)
        } else {
            (history, catalog)
        };
        first();
        h.worker.inner.pump();
        let middle = projection_equivalence(&mut h, &key, &observation.subscription);
        assert_eq!(
            middle.opening.as_ref().unwrap().history_loading,
            catalog_first
        );
        assert_eq!(middle.settings.catalog_loading, !catalog_first);
        assert_eq!(middle.settings.catalog_loaded, catalog_first);
        second();
        h.worker.inner.pump();
        let final_snapshot = projection_equivalence(&mut h, &key, &observation.subscription);
        assert!(!final_snapshot.opening.as_ref().unwrap().history_loading);
        assert!(
            final_snapshot
                .opening
                .as_ref()
                .unwrap()
                .history_error
                .is_none()
        );
        assert_eq!(
            final_snapshot.opening.as_ref().unwrap().source_revision,
            final_snapshot.revision
        );
        assert_eq!(
            final_snapshot.opening.as_ref().unwrap().incarnation,
            initial.opening.unwrap().incarnation
        );
        assert_eq!(
            final_snapshot.summary.name.as_deref(),
            Some("Exact saved title")
        );
        assert_eq!(
            format!("{:?}", final_snapshot.summary),
            format!(
                "{:?}",
                h.worker.state.sessions.sessions[&key.session].summary()
            )
        );
        assert!(final_snapshot.settings.catalog_loaded);
        assert!(final_snapshot.settings.operation.is_none());
        assert!(
            final_snapshot
                .settings
                .recorded
                .as_ref()
                .unwrap()
                .selected_model
                .is_none()
        );
        let jobs = h.jobs.lock().unwrap().len();
        let source = final_snapshot.revision;
        for _ in 0..3 {
            assert_eq!(public_snapshot(&mut h, &key).revision, source);
            let _ = h.backend.snapshot_subscribe(vec![], None).unwrap();
        }
        assert_eq!(h.jobs.lock().unwrap().len(), jobs);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert!(h.trace.lock().unwrap().commands.is_empty());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn snapshot_projection_catalog_retry_publishes_loading_error_success_and_explicit_choice() {
    let mut h = harness();
    let key = h.session_key("snapshot-catalog");
    h.set_offline_reader(Arc::new(|_| Err("exact catalog failure 🦀".into())));
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.held_saved_open(&key);
    let initial = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(
        !initial.opening.unwrap().history_loading,
        "pathless history is ready independently of catalog"
    );
    h.run_jobs();
    h.worker.inner.pump();
    let failed = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(!failed.settings.catalog_loading && !failed.settings.catalog_loaded);
    assert_eq!(
        failed.settings.catalog_error.as_deref(),
        Some("exact catalog failure 🦀")
    );
    assert_eq!(
        failed.settings.failure.unwrap().detail,
        "exact catalog failure 🦀"
    );
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("a"))));
    let retry = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Retry,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(retry.try_poll().unwrap(), RequestPoll::Pending));
    let loading = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(loading.revision, failed.revision);
    assert!(loading.settings.catalog_loading);
    assert!(loading.settings.catalog_error.is_none());
    assert_eq!(
        loading.settings.operation.unwrap().stage,
        api::snapshots::SettingsStage::Loading
    );
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        retry.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let ready = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(ready.settings.catalog_loaded && !ready.settings.pending);
    let choice = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "b".into(),
            }),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        choice.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let chosen = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(chosen.settings.local_explicit);
    assert_eq!(
        chosen
            .settings
            .local
            .unwrap()
            .selected_model
            .unwrap()
            .identity
            .id,
        "b"
    );
    assert!(chosen.settings.confirmed_lease.is_none());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn snapshot_model_levels_use_exact_capabilities_and_current_runtime_override() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("a"))));
    let key = h.session_key("per-model-levels");
    h.worker.open_session(key.clone()).unwrap();
    h.run_jobs();
    h.worker.pump();
    let snapshot = h.settings_snapshot(&key);
    let levels = |snapshot: &SettingsSnapshot, id: &str| {
        snapshot
            .models
            .iter()
            .find(|m| m.identity.id == id)
            .unwrap()
            .levels
            .iter()
            .map(|l| l.0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(levels(&snapshot, "a"), ["low", "high"]);
    assert_eq!(levels(&snapshot, "b"), ["off"]);
    let settings = &mut h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings;
    settings.levels = vec![octarium_agent_protocol::ThinkingLevel::Low];
    let snapshot = h.settings_snapshot(&key);
    assert_eq!(levels(&snapshot, "a"), ["low"]);
    assert_eq!(levels(&snapshot, "b"), ["off"]);
    let settings = &mut h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .settings;
    settings.levels_model.as_mut().unwrap().provider = "other-provider".into();
    let snapshot = h.settings_snapshot(&key);
    assert_eq!(levels(&snapshot, "a"), ["low", "high"]);
}

#[test]
fn snapshot_projection_settings_stages_partial_flags_and_absent_catalog_metadata() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "snapshot-stages");
    let generation = h.worker.attached_generation(&key).unwrap();
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let setter = h.thinking_setter(&key);
    let setting = projection_equivalence(&mut h, &key, &observation.subscription);
    let progress = setting.settings.operation.unwrap();
    assert_eq!(progress.stage, api::snapshots::SettingsStage::Setting);
    assert!(!progress.state_done && !progress.levels_done && progress.history_done);
    let deadline = h.worker.state.sessions.sessions[&key.session]
        .settings
        .operation
        .as_ref()
        .unwrap()
        .deadline;
    for _ in 0..3 {
        let _ = public_snapshot(&mut h, &key);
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
    assert_eq!(h.command_count("set_thinking_level"), 1);
    h.reply(&key, generation, &setter, true, None);
    let sync = projection_equivalence(&mut h, &key, &observation.subscription);
    let progress = sync.settings.operation.unwrap();
    assert_eq!(progress.stage, api::snapshots::SettingsStage::Synchronizing);
    assert!(!progress.state_done && !progress.levels_done && progress.history_done);
    let state = h.issued("get_state");
    h.reply(&key, generation, &state, true, Some(serde_json::json!({"sessionId":key.session.0,"model":{"provider":"absent","id":"selected","name":" Exact selected 🦀 ","reasoning":false},"thinkingLevel":"off"})));
    let partial = projection_equivalence(&mut h, &key, &observation.subscription);
    let progress = partial.settings.operation.unwrap();
    assert!(progress.state_done && !progress.levels_done && progress.history_done);
    let metadata = partial.settings.confirmed.unwrap().selected_model.unwrap();
    assert_eq!(metadata.identity.provider, "absent");
    assert_eq!(metadata.identity.id, "selected");
    assert_eq!(metadata.name, " Exact selected 🦀 ");
    assert!(!metadata.reasoning);
    assert!(
        !partial
            .settings
            .models
            .iter()
            .any(|m| m.identity == metadata.identity)
    );
    assert_eq!(
        partial.settings.confirmed_lease.unwrap().generation,
        generation
    );
    let levels = h.issued("get_available_thinking_levels");
    h.reply(
        &key,
        generation,
        &levels,
        true,
        Some(serde_json::json!({"levels":["off"]})),
    );
    let done = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(
        done.settings.levels_model.as_ref().unwrap(),
        &metadata.identity
    );
    assert!(!done.settings.pending && done.settings.operation.is_none());
    assert_eq!(
        done.settings.confirmed.unwrap().selected_model.unwrap(),
        metadata
    );
    assert!(
        done.settings
            .models
            .iter()
            .all(|model| model.levels.is_empty())
    );
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Exited { code: Some(0) },
    });
    h.drain_runtime();
    let dormant = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(dormant.settings.confirmed.is_none() && dormant.settings.confirmed_lease.is_none());
    assert_eq!(
        dormant.settings.local.unwrap().selected_model.unwrap(),
        metadata
    );
    assert!(dormant.settings.levels.is_empty() && dormant.settings.levels_model.is_none());
    assert_eq!(h.command_count("set_thinking_level"), 1);
}

#[test]
fn snapshot_projection_prepare_cancel_stale_workers_and_reopen_identity() {
    let mut h = harness();
    let key = h.session_key("snapshot-incarnation");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.held_saved_open(&key);
    let before = projection_equivalence(&mut h, &key, &observation.subscription);
    let history = h.jobs.lock().unwrap().remove(1).unwrap();
    let catalog = h.jobs.lock().unwrap().remove(1).unwrap();
    let prepare = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) = prepare.try_poll().unwrap()
    else {
        panic!("prepared");
    };
    let mut interrupted = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(interrupted.transition_prepared);
    let opening = interrupted.opening.as_ref().unwrap();
    assert_ne!(opening.incarnation, before.opening.unwrap().incarnation);
    assert!(!opening.history_loading);
    assert_eq!(
        opening.history_error.as_ref().unwrap().code,
        ErrorCode::ReadFailed
    );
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
    // Only the new capture observation changes after actual cancellation. Keep
    // the original complete-snapshot assertion below for every prior field.
    interrupted.transition_prepared = false;
    history();
    catalog();
    h.worker.inner.pump();
    assert_eq!(
        format!("{:?}", public_snapshot(&mut h, &key)),
        format!("{interrupted:?}")
    );
    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.detail == opening.history_error.as_ref().unwrap().detail)
    );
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
        panic!("close prepared");
    };
    let close = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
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
    let reopened = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_ne!(reopened.opening.unwrap().incarnation, opening.incarnation);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn snapshot_projection_history_error_preserves_held_catalog_and_retry_error_details() {
    let mut h = harness();
    let key = h.session_key("snapshot-history-error");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.held_saved_open(&key);
    fs::remove_file(&path).unwrap();
    h.run_held_job(1);
    h.worker.inner.pump();
    let failed = projection_equivalence(&mut h, &key, &observation.subscription);
    let opening = failed.opening.unwrap();
    assert!(!opening.history_loading);
    let error = opening.history_error.unwrap();
    assert_eq!(error.code, ErrorCode::SourceMissing);
    assert_eq!(
        error.resource,
        Some(Box::new(api::identity::ResourceKey::Session(key.clone())))
    );
    assert!(failed.settings.catalog_loading && failed.settings.pending);
    assert_eq!(
        failed.settings.operation.unwrap().stage,
        api::snapshots::SettingsStage::Loading
    );
    let query = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: None,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(actual)) if actual == error)
    );
    h.run_held_job(1);
    h.worker.inner.pump();
    let catalog = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(catalog.settings.catalog_loaded && !catalog.settings.catalog_loading);
    assert_eq!(catalog.opening.unwrap().history_error.unwrap(), error);
    fs::write(&path, &bytes).unwrap();
    let retry = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Retry,
        })
        .unwrap();
    h.worker.inner.run_once();
    let loading = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(loading.opening.as_ref().unwrap().history_loading);
    assert!(loading.opening.unwrap().history_error.is_none());
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        retry.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let restored = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(restored.opening.as_ref().unwrap().history_error.is_none());
    assert!(!restored.opening.unwrap().history_loading);
    let unknown = h
        .backend
        .query(Query::History {
            session: key.clone(),
            since: Some("unavailable".into()),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(unknown.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected && error.detail == "History cursor is unavailable; request full history" && error.resource == Some(Box::new(api::identity::ResourceKey::Session(key))))
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn snapshot_projection_real_subscription_overflow_resync_never_replays_local_choices() {
    let mut h = harness();
    h.set_offline_reader(Arc::new(|_| Ok(local_catalog("a"))));
    let key = h.session_key("snapshot-resync");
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
    let slow = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let before = slow.snapshot.cursor;
    for _ in 0..257 {
        let choice = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: SettingsIntent::Model(ModelChoice {
                    provider: "p".into(),
                    id: "a".into(),
                }),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            choice.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    let api::SubscriptionPoll::ResyncRequired { cursor } = slow.subscription.try_poll().unwrap()
    else {
        panic!("overflow requires resync");
    };
    assert_eq!(cursor.service, before.service);
    assert!(cursor.revision > before.revision);
    let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let retained = &fresh.snapshot.sessions[0];
    assert!(retained.settings.local_explicit);
    assert_eq!(
        format!("{retained:?}"),
        format!("{:?}", public_snapshot(&mut h, &key))
    );
    assert!(matches!(
        fresh.subscription.try_poll().unwrap(),
        api::SubscriptionPoll::Empty
    ));
    assert_eq!(
        h.backend
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot
            .cursor,
        fresh.snapshot.cursor
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn context_window_projection_preserves_integer_capacity_and_origin() {
    let cases = [
        (None, None),
        (Some(Value::Null), None),
        (Some(serde_json::json!(-1)), None),
        (Some(serde_json::json!(1.5)), None),
        (Some(serde_json::json!(256.0)), None),
        (Some(serde_json::json!("256")), None),
        (Some(serde_json::json!(true)), None),
        (
            Some(serde_json::from_str("18446744073709551616").unwrap()),
            None,
        ),
        (Some(serde_json::json!(0)), Some(0)),
        (Some(serde_json::json!(256)), Some(256)),
        (Some(serde_json::json!(u64::MAX)), Some(u64::MAX)),
    ];
    for (value, expected) in cases {
        let mut raw = serde_json::json!({"provider":" exact provider ","id":"shared","name":" Exact 🦀 ","reasoning":true});
        if let Some(value) = value {
            raw["contextWindow"] = value;
        }
        let model = crate::test_support::decode_agent_model(raw.clone()).unwrap();
        let catalog = crate::backend::snapshot::model_option(&model);
        let selection = crate::test_support::decode_agent_selection(serde_json::json!({
            "sessionId":"capacity", "model":raw, "thinkingLevel":"low"
        }))
        .unwrap();
        let selected = crate::backend::snapshot::selection_from_snapshot(&selection);
        let metadata = selected.selected_model.unwrap();
        assert_eq!(catalog.context_window, expected);
        assert_eq!(metadata.context_window, expected);
        assert_eq!(catalog.identity, metadata.identity);
        assert_eq!(metadata.identity.provider, model.provider);
        assert_eq!(metadata.identity.id, model.id);
        assert_eq!(metadata.name, model.name);
        assert_eq!(catalog.name, model.name);
        assert!(metadata.reasoning && catalog.reasoning);
        assert_eq!(selected.thinking.unwrap().0, "low");
        assert!(catalog.levels.is_empty());
    }
}

#[test]
fn context_window_local_selection_keeps_its_capacity_across_catalog_refresh_and_overflow() {
    let mut h = harness();
    let catalog = |capacity| {
        let mut catalog = local_catalog("a");
        catalog.models[0]
            .metadata
            .insert("contextWindow".into(), serde_json::json!(capacity));
        catalog.models[1]
            .metadata
            .insert("contextWindow".into(), serde_json::json!(0));
        let mut other = catalog.models[0].clone();
        other.provider = "other".into();
        other
            .metadata
            .insert("contextWindow".into(), serde_json::json!(u64::MAX));
        catalog.models.push(other);
        catalog
    };
    let initial = catalog(256);
    h.set_offline_reader(Arc::new(move |_| Ok(initial.clone())));
    let key = h.session_key("capacity-local");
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
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let choice = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Model(ModelChoice {
                provider: "p".into(),
                id: "a".into(),
            }),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        choice.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let chosen = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(
        chosen
            .settings
            .local
            .unwrap()
            .selected_model
            .unwrap()
            .context_window,
        Some(256)
    );
    let refreshed = catalog(512);
    h.set_offline_reader(Arc::new(move |_| Ok(refreshed.clone())));
    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        refresh.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let refreshed = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(refreshed.settings.local_explicit);
    assert_eq!(
        refreshed
            .settings
            .local
            .unwrap()
            .selected_model
            .unwrap()
            .context_window,
        Some(256)
    );
    let models = &refreshed.settings.models;
    assert_eq!(
        models
            .iter()
            .find(|m| m.identity.provider == "p" && m.identity.id == "a")
            .unwrap()
            .context_window,
        Some(512)
    );
    assert_eq!(
        models
            .iter()
            .find(|m| m.identity.provider == "other" && m.identity.id == "a")
            .unwrap()
            .context_window,
        Some(u64::MAX)
    );
    assert_eq!(
        models
            .iter()
            .find(|m| m.identity.id == "b")
            .unwrap()
            .context_window,
        Some(0)
    );
    assert!(refreshed.settings.confirmed.is_none() && refreshed.settings.confirmed_lease.is_none());
    let slow = h.backend.snapshot_subscribe(vec![], None).unwrap();
    for _ in 0..257 {
        h.worker.publish_session(&key.session).unwrap();
    }
    assert!(matches!(
        slow.subscription.try_poll().unwrap(),
        api::SubscriptionPoll::ResyncRequired { .. }
    ));
    let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert_eq!(
        format!("{:?}", fresh.snapshot.sessions[0]),
        format!("{:?}", public_snapshot(&mut h, &key))
    );
    let cursor = fresh.snapshot.cursor;
    for _ in 0..3 {
        let snapshot = public_snapshot(&mut h, &key);
        assert_eq!(
            snapshot
                .settings
                .local
                .unwrap()
                .selected_model
                .unwrap()
                .context_window,
            Some(256)
        );
        assert_eq!(
            h.backend
                .snapshot_subscribe(vec![], None)
                .unwrap()
                .snapshot
                .cursor,
            cursor
        );
        assert!(matches!(
            choice.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn context_window_confirmed_origin_and_used_tokens_survive_public_observation() {
    for (provider, capacity) in [("p", None), ("p", Some(0)), ("absent", Some(u64::MAX))] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "capacity-confirmed");
        let generation = h.worker.attached_generation(&key).unwrap();
        h.worker.state.sessions.get_mut(&key.session).unwrap().settings.models = vec![
            crate::test_support::decode_agent_model(serde_json::json!({"provider":"p","id":"m","name":"Catalog","reasoning":false,"contextWindow":256})).unwrap()
        ];
        let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let setter = h.thinking_setter(&key);
        h.reply(&key, generation, &setter, true, None);
        let state = h.issued("get_state");
        let mut model = serde_json::json!({"provider":provider,"id":"m","name":" Exact confirmed 🦀 ","reasoning":true});
        if let Some(capacity) = capacity {
            model["contextWindow"] = serde_json::json!(capacity);
        }
        let payload =
            serde_json::json!({"sessionId":key.session.0,"model":model,"thinkingLevel":"low"});
        let before = format!("{:?}", public_snapshot(&mut h, &key));
        h.reply(&key, generation + 1, &state, true, Some(payload.clone()));
        assert_eq!(format!("{:?}", public_snapshot(&mut h, &key)), before);
        h.reply(&key, generation, &state, true, Some(payload));
        let models = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: SettingsIntent::Refresh,
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(models.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
        );
        let levels = h.issued("get_available_thinking_levels");
        // Usage arrives through its own explicit history read.
        h.worker.refresh_settings_history(&key.session);
        let history = h.issued("get_entries");
        let partial = projection_equivalence(&mut h, &key, &observation.subscription);
        let selected = partial
            .settings
            .confirmed
            .as_ref()
            .unwrap()
            .selected_model
            .as_ref()
            .unwrap();
        assert_eq!(selected.context_window, capacity);
        assert_eq!(selected.identity.provider, provider);
        assert_eq!(selected.name, " Exact confirmed 🦀 ");
        assert!(selected.reasoning);
        assert_eq!(partial.settings.models[0].context_window, Some(256));
        assert_eq!(partial.settings.models[0].identity.id, selected.identity.id);
        assert_eq!(
            partial.settings.models[0].identity.provider == selected.identity.provider,
            provider == "p"
        );
        assert_eq!(
            partial
                .settings
                .confirmed_lease
                .as_ref()
                .unwrap()
                .generation,
            generation
        );
        assert_eq!(
            partial.settings.confirmed_lease.as_ref().unwrap().service,
            h.backend.identity()
        );
        let deadline = h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .as_ref()
            .unwrap()
            .deadline;
        let sends = h.trace.lock().unwrap().commands.len();
        let starts = h.trace.lock().unwrap().start_calls;
        let jobs = h.jobs.lock().unwrap().len();
        for _ in 0..3 {
            assert_eq!(
                format!("{:?}", public_snapshot(&mut h, &key)),
                format!("{partial:?}")
            );
            let _ = h.settings_snapshot(&key);
            let _ = h.backend.snapshot_subscribe(vec![], None).unwrap();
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
        assert_eq!(h.trace.lock().unwrap().commands.len(), sends);
        assert_eq!(h.trace.lock().unwrap().start_calls, starts);
        assert_eq!(h.jobs.lock().unwrap().len(), jobs);
        h.reply(
            &key,
            generation,
            &levels,
            true,
            Some(serde_json::json!({"levels":["low","high"]})),
        );
        h.reply(&key, generation, &history, true, Some(serde_json::json!({"entries":[{"id":"usage","type":"message","message":{"role":"assistant","content":[],"usage":{"input":100,"cacheRead":20,"cacheWrite":3,"totalTokens":999}}}],"leafId":"usage"})));
        let done = projection_equivalence(&mut h, &key, &observation.subscription);
        assert_eq!(done.conversation.context_tokens, Some(123));
        assert_eq!(
            done.settings
                .confirmed
                .unwrap()
                .selected_model
                .unwrap()
                .context_window,
            capacity
        );
        assert!(!done.settings.pending);
        assert!(done.settings.failure.is_none());
        assert_eq!(h.command_count("set_thinking_level"), 1);
        assert_eq!(h.command_count("get_state"), 2); // automatic plus setter confirmation
        assert_eq!(h.command_count("get_entries"), 2);
        let slow = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let sends = h.trace.lock().unwrap().commands.len();
        for _ in 0..257 {
            h.worker.publish_session(&key.session).unwrap();
        }
        assert!(matches!(
            slow.subscription.try_poll().unwrap(),
            api::SubscriptionPoll::ResyncRequired { .. }
        ));
        let fresh = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert_eq!(
            fresh.snapshot.sessions[0].conversation.context_tokens,
            Some(123)
        );
        assert_eq!(
            fresh.snapshot.sessions[0]
                .settings
                .confirmed
                .as_ref()
                .unwrap()
                .selected_model
                .as_ref()
                .unwrap()
                .context_window,
            capacity
        );
        assert_eq!(
            format!("{:?}", fresh.snapshot.sessions[0]),
            format!("{:?}", public_snapshot(&mut h, &key))
        );
        assert_eq!(h.trace.lock().unwrap().commands.len(), sends);
    }
}

#[test]
fn context_window_observation_retains_real_opening_work_and_original_completion() {
    let mut h = harness();
    let key = h.session_key("capacity-held");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let open = h.held_saved_open(&key);
    let before = projection_equivalence(&mut h, &key, &observation.subscription);
    let deadline = h.worker.state.sessions.sessions[&key.session]
        .settings
        .operation
        .as_ref()
        .unwrap()
        .deadline;
    let jobs = h.jobs.lock().unwrap().len();
    for _ in 0..3 {
        assert_eq!(
            format!("{:?}", public_snapshot(&mut h, &key)),
            format!("{before:?}")
        );
        let _ = h.backend.snapshot_subscribe(vec![], None).unwrap();
        assert!(matches!(
            open.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    assert_eq!(h.jobs.lock().unwrap().len(), jobs);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .as_ref()
            .unwrap()
            .deadline,
        deadline
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    h.run_jobs();
    h.worker.inner.pump();
    let done = projection_equivalence(&mut h, &key, &observation.subscription);
    assert!(done.settings.recorded.unwrap().selected_model.is_none());
    assert!(!done.opening.unwrap().history_loading);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
}

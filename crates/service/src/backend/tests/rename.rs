//! Original rename request identity remains independent of later accepted work.
use octarium_agent_protocol::AgentObservation;
use octarium_api::{
    CommandResult, SessionKey,
    commands::{SessionOpenSource, ThinkingChoice},
    events::{BackendEvent, SubscriptionPoll},
    requests::RetainedOutcome,
};
use octarium_domain::workspace::WorkspaceDefinition;
use octarium_pi::process::RuntimeEventKind;

use super::*;

mod ack;
mod capture;
mod continuation;

pub(super) fn rename_command(h: &Harness, key: &SessionKey, name: String) -> Command {
    let snapshot = h
        .worker
        .session_snapshot(key)
        .expect("actual retained snapshot");
    Command::RenameSession {
        session: snapshot.key,
        name,
        expected_service: h.backend.identity(),
        expected_opening_incarnation: snapshot.opening.expect("actual opening").incarnation,
    }
}

pub(super) fn rename_ack(h: &mut Harness, key: &SessionKey) {
    let generation = h.worker.attached_generation(key).unwrap();
    let receipt = h.issued("set_session_name");
    rename_response(
        h,
        key,
        generation,
        Some(&receipt),
        Some("set_session_name"),
        true,
    );
}

fn rename_response(
    h: &mut Harness,
    key: &SessionKey,
    generation: u64,
    receipt: Option<&str>,
    verb: Option<&str>,
    success: bool,
) {
    let mut raw = serde_json::json!({"type":"response","success":success});
    if let Some(receipt) = receipt {
        raw["id"] = receipt.into();
    }
    if let Some(verb) = verb {
        raw["command"] = verb.into();
    }
    if !success {
        raw["error"] = "rename denied exactly".into();
    }
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
}

fn title_files(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = Vec::new();
    if root.exists() {
        entries.push((root.to_path_buf(), None));
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                entries.extend(title_files(&path));
            } else {
                entries.push((path.clone(), Some(fs::read(path).unwrap())));
            }
        }
    }
    entries.sort();
    entries
}

#[test]
fn title_rejects_a_genuinely_registered_foreign_workspace_without_effects() {
    let mut h = harness();
    let foreign_root = h._dir.path().join("foreign-project");
    fs::create_dir(&foreign_root).unwrap();
    fs::write(foreign_root.join("source.txt"), b"foreign exact source\n").unwrap();
    fs::write(h.project_root.join("source.txt"), b"local exact source\n").unwrap();
    let CommandResult::ProjectRegistered(project) = h
        .worker
        .state
        .services
        .registry
        .register_project(foreign_root.clone(), "Foreign".into(), None)
        .unwrap()
    else {
        panic!("real project registration")
    };
    let workspace = WorkspaceId::parse("registered-title-foreign").unwrap();
    h.worker
        .state
        .services
        .registry
        .register_workspace(WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project.id,
            checkout: None,
            name: "Foreign".into(),
            session_ids: vec![],
        })
        .unwrap();
    let query = h.backend.query(Query::Registry).unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Registry(registry))) = query.try_poll().unwrap() else {
        panic!("actual registry query")
    };
    assert!(
        registry
            .workspaces
            .iter()
            .any(|value| value.id == workspace)
    );
    let key = h.session_key("registered-scope-title");
    h.worker.open_session(key.clone()).unwrap();
    let baseline_query = h.backend.query(Query::Registry).unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Registry(baseline_registry))) =
        baseline_query.try_poll().unwrap()
    else {
        panic!("post-open registry baseline")
    };
    let complete_root_before = title_files(h._dir.path());
    let root_before = title_files(&h.project_root);
    let foreign_before = title_files(&foreign_root);
    let mut foreign = key.clone();
    foreign.workspace.workspace = workspace;
    refused_title(&mut h, foreign.clone(), &key, ErrorCode::WrongBackend);
    let request = h
        .backend
        .command(Command::SetSessionTitle {
            session: foreign,
            name: Some("scope detail".into()),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::WrongBackend && error.detail == "session belongs to another workspace scope")
    );
    assert_eq!(title_files(&h.project_root), root_before);
    assert_eq!(title_files(&foreign_root), foreign_before);
    assert_eq!(
        h.worker.state.services.registry.snapshot().workspaces.len(),
        registry.workspaces.len()
    );
    let after_query = h.backend.query(Query::Registry).unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(QueryResult::Registry(after_registry))) =
        after_query.try_poll().unwrap()
    else {
        panic!("post-refusal registry observation")
    };
    assert_eq!(after_registry.projects, baseline_registry.projects);
    assert_eq!(after_registry.workspaces, baseline_registry.workspaces);
    assert_eq!(title_files(h._dir.path()), complete_root_before);
}

#[test]
fn title_accepts_starting_and_attached_but_rejects_closed() {
    let mut h = harness();
    let temp = h._dir.path().to_path_buf();
    let key = h.session_key("title-runtime");
    register_title_member(&h, &key);
    h.worker.open_session(key.clone()).unwrap();
    let prompt = admit_test_prompt(&mut h, &key, "new negative setup only");
    assert!(h.worker.state.services.runtime.is_starting(&key.session));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .generation(&key.session)
            .is_none()
    );
    apply_title(&mut h, &key, "Starting title");
    while let Some(job) = h.jobs.lock().unwrap().pop_front() {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    let receipt = delivered_test_prompt(&prompt);
    let generation = receipt.lease.generation;
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .running
            .get(&key.session),
        Some(&generation)
    );
    apply_title(&mut h, &key, "Running title");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(
            serde_json::json!({"type":"session_info_changed","name":"native title"}),
        )),
    });
    h.drain_runtime();
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("Running title")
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
        panic!("real close preparation")
    };
    let close = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    for _ in 0..10 {
        while let Some(job) = h.jobs.lock().unwrap().pop_front() {
            std::thread::spawn(job).join().unwrap();
        }
        h.worker.inner.pump();
        if matches!(close.try_poll().unwrap(), RequestPoll::Ready(_)) {
            break;
        }
    }
    assert!(matches!(
        close.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls,
        vec![(key.session.clone(), generation)]
    );
    let commands = h.trace.lock().unwrap().commands.clone();
    let starts = h.trace.lock().unwrap().start_calls;
    let stops = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .stop_calls
        .clone();
    let files = title_files(&h._dir.path().join("sessions"));
    let request = h
        .backend
        .command(Command::SetSessionTitle {
            session: key.clone(),
            name: Some("closed".into()),
        })
        .unwrap();
    let id = request.id().clone();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotOpen)
    );
    let outcome = h
        .backend
        .query(Query::RequestOutcome { request: id })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(outcome.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::RequestOutcome(RetainedOutcome::Command(Err(error))))) if error.code == ErrorCode::NotOpen)
    );
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert_eq!(h.trace.lock().unwrap().commands, commands);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls,
        stops
    );
    assert!(!h.worker.state.services.runtime.is_open(&key.session));
    assert_eq!(title_files(&h._dir.path().join("sessions")), files);
    drop(h);
    assert!(!temp.exists());
}

fn register_title_member(h: &Harness, key: &SessionKey) {
    h.worker
        .state
        .services
        .registry
        .bind_session_agent(
            &key.workspace.workspace,
            key.session.clone(),
            Some("pi"),
            "pi",
        )
        .unwrap();
}

fn apply_title(h: &mut Harness, key: &SessionKey, name: &str) {
    let request = h
        .backend
        .command(Command::SetSessionTitle {
            session: key.clone(),
            name: Some(name.into()),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::Applied { revision })) if revision > 0)
    );
    assert_eq!(public_snapshot(h, key).summary.name.as_deref(), Some(name));
}

fn refused_title(h: &mut Harness, target: SessionKey, retained: &SessionKey, code: ErrorCode) {
    let before = public_snapshot(h, retained);
    let commands = h.trace.lock().unwrap().commands.clone();
    let starts = h.trace.lock().unwrap().start_calls;
    let stops = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .stop_calls
        .clone();
    let files = title_files(&h._dir.path().join("sessions"));
    let request = h
        .backend
        .command(Command::SetSessionTitle {
            session: target,
            name: Some("must not apply".into()),
        })
        .unwrap();
    let id = request.id().clone();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == code)
    );
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: id.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(outcome.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::RequestOutcome(RetainedOutcome::Command(Err(error))))) if error.code == code)
    );
    assert_eq!(request.id(), &id);
    let after = public_snapshot(h, retained);
    assert_eq!(after.summary.name, before.summary.name);
    assert_eq!(after.settings.local, before.settings.local);
    assert_eq!(after.settings.recorded, before.settings.recorded);
    assert_eq!(after.settings.confirmed, before.settings.confirmed);
    assert_eq!(after.settings.models, before.settings.models);
    assert_eq!(after.settings.context, before.settings.context);
    assert_eq!(
        after.opening.as_ref().map(|o| (
            o.incarnation,
            o.history_loading,
            &o.history_error,
            o.source_revision
        )),
        before.opening.as_ref().map(|o| (
            o.incarnation,
            o.history_loading,
            &o.history_error,
            o.source_revision
        ))
    );
    assert_eq!(h.trace.lock().unwrap().commands, commands);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls,
        stops
    );
    assert_eq!(title_files(&h._dir.path().join("sessions")), files);
}

#[test]
fn title_checks_scope_but_allows_close_preparations() {
    let mut h = harness();
    let key = h.session_key("title-negative");
    register_title_member(&h, &key);
    h.worker.open_session(key.clone()).unwrap();
    let missing = h.session_key("title-missing");
    refused_title(&mut h, missing.clone(), &key, ErrorCode::NotOpen);
    let mut foreign = missing.clone();
    foreign.workspace.workspace = WorkspaceId::parse("foreign-title").unwrap();
    refused_title(&mut h, foreign, &key, ErrorCode::WrongBackend);
    let mut foreign = missing;
    foreign.workspace.backend = BackendId::parse("foreign-title-backend").unwrap();
    refused_title(&mut h, foreign, &key, ErrorCode::WrongBackend);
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
        panic!("real session preparation")
    };
    apply_title(&mut h, &key, "Session prepared");
    let cancel = h
        .backend
        .command(Command::CancelSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let preparation = exact_preparation(&mut h);
    apply_title(&mut h, &key, "Workspace prepared");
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
}

#[test]
fn dormant_title_metadata_is_scoped_normalized_and_never_starts_runtime() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| {
        let mut catalog = local_catalog("a");
        catalog.models[0]
            .metadata
            .insert("contextWindow".into(), serde_json::json!(100000));
        Ok(catalog)
    });
    let key = h.session_key("cached-title");
    register_title_member(&h, &key);
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let initial = public_snapshot(&mut h, &key);
    assert_eq!(
        initial
            .settings
            .local
            .as_ref()
            .unwrap()
            .model
            .as_ref()
            .unwrap()
            .id,
        "a"
    );
    assert_eq!(
        initial.settings.local.as_ref().unwrap().thinking,
        Some(ThinkingChoice("high".into()))
    );
    assert_eq!(
        initial
            .settings
            .local
            .as_ref()
            .unwrap()
            .selected_model
            .as_ref()
            .unwrap()
            .context_window,
        Some(100000)
    );
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let mut cursor = bootstrap.snapshot.cursor.clone();
    let commands = h.trace.lock().unwrap().commands.clone();
    for (name, expected) in [
        (Some("  Dock created  ".to_owned()), Some("Dock created")),
        (None, None),
    ] {
        let handle = h
            .backend
            .command(Command::SetSessionTitle {
                session: key.clone(),
                name,
            })
            .unwrap();
        let id = handle.id().clone();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        h.worker.run_once();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        assert_eq!(handle.id(), &id);
        let snapshot = public_snapshot(&mut h, &key);
        assert_eq!(snapshot.summary.name.as_deref(), expected);
        assert_eq!(snapshot.generation, None);
        assert_eq!(snapshot.summary.session_file, None);
        assert_eq!(snapshot.settings.local, initial.settings.local);
        assert_eq!(snapshot.settings.recorded, initial.settings.recorded);
        assert_eq!(snapshot.settings.confirmed, initial.settings.confirmed);
        assert_eq!(snapshot.settings.models, initial.settings.models);
        assert_eq!(snapshot.settings.levels, initial.settings.levels);
        assert_eq!(snapshot.settings.context, initial.settings.context);
        let mut observed = false;
        while let SubscriptionPoll::Event(event) = bootstrap.subscription.try_poll().unwrap() {
            assert_eq!(event.cursor.service, cursor.service);
            assert_eq!(event.cursor.revision, cursor.revision + 1);
            cursor = event.cursor;
            if let BackendEvent::SessionChanged(value) = event.value {
                assert_eq!(value.key, key);
                assert_eq!(value.summary.name.as_deref(), expected);
                observed = true;
            }
        }
        assert!(observed);
        let outcome = h
            .backend
            .query(Query::RequestOutcome { request: id })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            outcome.try_poll().unwrap(),
            RequestPoll::Ready(Ok(QueryResult::RequestOutcome(RetainedOutcome::Command(
                Ok(_)
            ))))
        ));
        assert_eq!(h.trace.lock().unwrap().commands, commands);
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    }
    let missing = h.session_key("unopened-title");
    let request = h
        .backend
        .command(Command::SetSessionTitle {
            session: missing.clone(),
            name: Some("no".into()),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotOpen)
    );
    assert!(!h.worker.state.sessions.contains(&missing.session));
}

#[test]
fn title_applied_while_history_is_pending_survives_loading() {
    let mut h = harness();
    let key = h.session_key("held-title");
    register_title_member(&h, &key);
    h.saved_fixture(&key.session.0);
    h.held_saved_open(&key);
    h.run_held_job(0);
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
    apply_title(&mut h, &key, "New title");
    h.run_jobs();
    h.worker.inner.pump();
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("New title")
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn controller_rename_version_invariant_has_canonical_request_owner() {
    let mut h = harness();
    let key = h.session_key("controller-rename-owner");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let pending = h
        .backend
        .command(rename_command(&h, &key, "old unsent name".into()))
        .unwrap();
    let version = pending.id().clone();
    let slot = Some(pending);
    h.worker.run_once();
    assert!(matches!(
        slot.as_ref().unwrap().try_poll().unwrap(),
        RequestPoll::Pending
    ));
    assert_eq!(h.command_count("set_session_name"), 0);
    h.settle_start(&key.session);
    h.worker.run_once();
    assert!(matches!(
        slot.as_ref().unwrap().try_poll().unwrap(),
        RequestPoll::Pending
    ));
    rename_ack(&mut h, &key);
    assert!(matches!(
        slot.as_ref().unwrap().try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.command_count("set_session_name"), 1);
    let newer = h
        .backend
        .command(rename_command(&h, &key, "new accepted name".into()))
        .unwrap();
    h.worker.run_once();
    assert!(matches!(newer.try_poll().unwrap(), RequestPoll::Pending));
    rename_ack(&mut h, &key);
    assert!(matches!(
        newer.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    debug_assert_eq!(slot.as_ref().expect("pending rename").id(), &version);
    assert_ne!(newer.id(), &version);
    assert!(matches!(
        slot.as_ref().unwrap().try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(
        public_snapshot(&mut h, &key).summary.name.as_deref(),
        Some("new accepted name")
    );
    assert_eq!(h.command_count("set_session_name"), 2);
    let trace = h.trace.lock().unwrap();
    assert_eq!(
        trace
            .commands
            .iter()
            .rev()
            .find(|(_, _, command)| command["type"] == "set_session_name")
            .unwrap()
            .2["name"],
        "new accepted name"
    );
}

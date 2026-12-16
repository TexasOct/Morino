use octarium_api::{CommandResult, SessionKey};

use super::*;

mod command_discovery;

#[test]
fn runtime_intent_public_close_reopen_never_attaches_old_observer_to_new_owner() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let queued = opening.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            queued.lock().unwrap().push_back(job)
        })),
        None,
    );
    let key = h.session_key("warm-reopened");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: octarium_api::commands::SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    std::thread::spawn(opening.lock().unwrap().pop_front().unwrap())
        .join()
        .unwrap();
    h.worker.inner.pump();
    let original_owner = h.worker.state.sessions.sessions[&key.session].retained_owner();
    let root = warm_tree(h._dir.path());
    let commands = h.trace.lock().unwrap().commands.clone();
    let old = admit(&mut h, &key);
    let old_id = old.id().clone();
    let held: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!held.is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(matches!(old.try_poll().unwrap(), RequestPoll::Pending));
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
        panic!("actual preparation")
    };
    // Use a real post-preparation source change. Starting publication already
    // finalized its opening fence, so another pump is no longer a transition.
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .apply_session_event(
            (crate::pi::protocol::PiEvent::Diagnostic {
                message: "source advanced after close preparation".into(),
                origin: crate::domain::DiagnosticOrigin::Unspecified,
            })
            .into(),
        );
    h.worker.inner.pump();
    let RequestPoll::Ready(Err(old_error)) = old.try_poll().unwrap() else {
        panic!("prepared old observer")
    };
    // The existing preparation guard precedes all warm attachment effects.
    assert_eq!(old_error.code, ErrorCode::Busy);
    assert_eq!(old_error.detail, "session is prepared for release");
    let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
        prompt_outcome(&mut h, &old_id)
    else {
        panic!("retained prepared outcome")
    };
    assert_eq!(retained, old_error);
    let stale = h
        .backend
        .command(Command::CommitSessionClose {
            token: token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Err(stale_error)) = stale.try_poll().unwrap() else {
        panic!("stale preparation refused")
    };
    assert_eq!(stale_error.code, ErrorCode::StaleRevision);
    assert_eq!(stale_error.detail, "session source or revision changed");
    assert_eq!(
        stale_error.resource.as_deref(),
        Some(&octarium_api::identity::ResourceKey::Session(key.clone()))
    );
    let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
        prompt_outcome(&mut h, stale.id())
    else {
        panic!("retained stale refusal")
    };
    assert_eq!(retained, stale_error);
    assert!(h.worker.state.services.runtime.is_open(&key.session));
    assert!(h.worker.state.sessions.contains(&key.session));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    let cancel = h
        .backend
        .command(Command::CancelSessionClose {
            token: token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { revision: 0 }))
    ));
    for job in held {
        std::thread::spawn(job).join().unwrap();
    }
    let runtime = h.worker.state.services.runtime.test_runtime();
    let old_generation = runtime.lock().unwrap().running[&key.session];
    h.worker.inner.pump();
    let old_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    assert_eq!(old_lease.generation, old_generation);
    assert_eq!(
        public_snapshot(&mut h, &key).generation,
        Some(old_generation)
    );
    assert!(
        original_owner.same_owner(&h.worker.state.sessions.sessions[&key.session].retained_owner())
    );
    assert!(
        matches!(old.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error == old_error)
    );
    let old_context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let old_read = h
        .worker
        .state
        .services
        .runtime
        .pending_settings_read(&key.session, old_context)
        .expect("old owner normal bootstrap");
    assert!(h.worker.state.services.runtime.has_settings_read(
        &key.session,
        &old_read,
        old_context
    ));
    let fresh = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
        token: fresh_token,
        lease,
        ..
    })) = fresh.try_poll().unwrap()
    else {
        panic!("fresh attached preparation")
    };
    assert_eq!(lease, Some(old_lease.clone()));
    assert_ne!(fresh_token, token);
    let close = h
        .backend
        .command(Command::CommitSessionClose { token: fresh_token })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(close.try_poll().unwrap(), RequestPoll::Pending));
    let cleanup: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!cleanup.is_empty());
    for job in cleanup {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    let observed_close = close.try_poll().unwrap();
    assert!(
        matches!(&observed_close, RequestPoll::Ready(Ok(CommandResult::Released { lease })) if lease == &old_lease),
        "physical close result: {observed_close:?}"
    );
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert!(!h.worker.state.services.runtime.is_open(&key.session));
    let closed = h.backend.snapshot_subscribe(vec![], None).unwrap();
    assert!(
        !closed
            .snapshot
            .sessions
            .iter()
            .any(|session| session.key == key)
    );
    assert_eq!(
        runtime.lock().unwrap().stop_calls,
        vec![(key.session.clone(), old_generation)]
    );
    assert!(!runtime.lock().unwrap().running.contains_key(&key.session));
    assert_eq!(warm_tree(h._dir.path()), root);
    let reopen = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: octarium_api::commands::SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        reopen.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(
        !original_owner
            .same_owner(&h.worker.state.sessions.sessions[&key.session].retained_owner())
    );
    std::thread::spawn(opening.lock().unwrap().pop_front().unwrap())
        .join()
        .unwrap();
    h.worker.inner.pump();
    let new = admit(&mut h, &key);
    assert_ne!(new.id(), &old_id);
    let batch: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!batch.is_empty());
    for job in batch {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    let new_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    assert_ne!(new_lease.generation, old_generation);
    assert_eq!(
        public_snapshot(&mut h, &key).generation,
        Some(new_lease.generation)
    );
    assert!(
        matches!(new.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) if lease == new_lease)
    );
    assert!(
        matches!(old.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error == old_error)
    );
    let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
        prompt_outcome(&mut h, &old_id)
    else {
        panic!("immutable old outcome")
    };
    assert_eq!(retained, old_error);
    assert_eq!(
        h.trace.lock().unwrap().starts,
        vec![
            (
                key.session.clone(),
                h.project_root.clone(),
                h._dir.path().join("sessions"),
                None,
                RecordedSelection::default()
            ),
            (
                key.session.clone(),
                h.project_root.clone(),
                h._dir.path().join("sessions"),
                None,
                RecordedSelection::default()
            ),
        ]
    );
    let context = h.worker.state.sessions.sessions[&key.session]
        .settings
        .context;
    let read = h
        .worker
        .state
        .services
        .runtime
        .pending_settings_read(&key.session, context)
        .expect("actual native bootstrap receipt");
    assert_eq!(
        h.worker.state.services.runtime.generation(&key.session),
        Some(new_lease.generation)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .has_settings_read(&key.session, &read, context)
    );
    let mut expected_commands = commands;
    expected_commands.push((
        key.session.clone(),
        old_read,
        serde_json::json!({"type":"get_state"}),
    ));
    expected_commands.push((
        key.session.clone(),
        read,
        serde_json::json!({"type":"get_state"}),
    ));
    assert_eq!(h.trace.lock().unwrap().commands, expected_commands);
    assert_eq!(h.trace.lock().unwrap().start_calls, 2);
    assert_eq!(
        runtime.lock().unwrap().stop_calls,
        vec![(key.session.clone(), old_generation)]
    );
    assert_eq!(warm_tree(h._dir.path()), root);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
}

fn warm_tree(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = Vec::new();
    if root.exists() {
        entries.push((root.to_path_buf(), None));
        for entry in fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                entries.extend(warm_tree(&path));
            } else {
                entries.push((path.clone(), Some(fs::read(path).unwrap())));
            }
        }
    }
    entries.sort();
    entries
}

fn admit(h: &mut Harness, key: &SessionKey) -> octarium_api::RequestHandle<CommandResult> {
    let request = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    request
}

#[test]
fn runtime_intent_public_duplicates_attach_without_prompt_or_name() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let queued = opening.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            queued.lock().unwrap().push_back(job)
        })),
        None,
    );
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = reads.clone();
    h.worker.state.services.offline_reader = Arc::new(move |_| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(local_catalog("a"))
    });
    let key = h.session_key("warm-original-observers");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let root_before = warm_tree(h._dir.path());
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: octarium_api::commands::SessionOpenSource::SavedFile(path.clone()),
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(opening.lock().unwrap().len(), 2);
    let first = admit(&mut h, &key);
    let second = admit(&mut h, &key);
    assert_ne!(first.id(), second.id());
    assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(second.try_poll().unwrap(), RequestPoll::Pending));
    for request in [&first, &second] {
        assert!(matches!(
            prompt_outcome(&mut h, request.id()),
            octarium_api::requests::RetainedOutcome::Pending(
                octarium_api::requests::RequestPhase::Executing
            )
        ));
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let history = opening.lock().unwrap().pop_front().unwrap();
    std::thread::spawn(history).join().unwrap();
    h.worker.inner.pump();
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .start_attempt(&key.session)
            .is_none()
    );
    assert!(matches!(first.try_poll().unwrap(), RequestPoll::Pending));
    let catalog = opening.lock().unwrap().pop_front().unwrap();
    std::thread::spawn(catalog).join().unwrap();
    h.worker.inner.pump();
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(opening.lock().unwrap().is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .start_reservation(&key.session)
            .is_some()
    );
    assert_eq!(
        public_snapshot(&mut h, &key).summary.runtime_state,
        crate::domain::RuntimeState::Starting
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .recorded,
        Some(RecordedSelection {
            model: Some(octarium_agent_protocol::ModelIdentity {
                provider: "p".into(),
                id: "a".into()
            }),
            thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
            preceding_model_change: None,
            has_messages: true,
            options: Vec::new(),
        })
    );
    let start = h
        .jobs
        .lock()
        .unwrap()
        .pop_front()
        .expect("actual start job");
    std::thread::spawn(start).join().unwrap();
    h.worker.inner.pump();
    // Poll/transport jobs are real owned jobs as well; execute each on a joined thread.
    for _ in 0..3 {
        loop {
            let job = h.jobs.lock().unwrap().pop_front();
            let Some(job) = job else {
                break;
            };
            std::thread::spawn(job).join().unwrap();
        }
        h.worker.inner.pump();
    }
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    for request in [&first, &second] {
        let observed = request.try_poll().unwrap();
        assert!(
            matches!(&observed, RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease: actual })) if actual == &lease),
            "request={:?} outcome={observed:?} service={lease:?} canonical={:?} attempt={:?} current_opening={:?}",
            request.id(),
            public_snapshot(&mut h, &key).generation,
            h.worker.state.services.runtime.start_attempt(&key.session),
            h.worker.inner.prompt_opening_guard(&key.session)
        );
        let octarium_api::requests::RetainedOutcome::Command(Ok(value)) =
            prompt_outcome(&mut h, request.id())
        else {
            panic!("retained original success")
        };
        assert!(
            matches!(*value, CommandResult::RuntimeAttached { lease: actual } if actual == lease)
        );
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    let starts = h.trace.lock().unwrap().starts.clone();
    let expected = RecordedSelection {
        model: Some(octarium_agent_protocol::ModelIdentity {
            provider: "p".into(),
            id: "a".into(),
        }),
        thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
        preceding_model_change: None,
        has_messages: false,
        options: Vec::new(),
    };
    assert_eq!(
        starts,
        vec![(
            key.session.clone(),
            h.project_root.clone(),
            h._dir.path().join("sessions"),
            Some(path.clone()),
            expected
        )]
    );
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(snapshot.generation, Some(lease.generation));
    assert_eq!(
        snapshot.summary.runtime_state,
        crate::domain::RuntimeState::Starting
    );
    assert!(snapshot.settings.confirmed.is_none());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(warm_tree(h._dir.path()), root_before);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn runtime_intent_public_failure_retains_unicode_native_detail() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let queued = opening.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            queued.lock().unwrap().push_back(job)
        })),
        None,
    );
    let catalog_error = "offline read failed 🦀\nretained provenance";
    h.worker.state.services.offline_reader = Arc::new(move |_| Err(catalog_error.into()));
    let key = h.session_key("warm-failed");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: octarium_api::commands::SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let catalog = opening
        .lock()
        .unwrap()
        .pop_front()
        .expect("actual catalog job");
    std::thread::spawn(catalog).join().unwrap();
    h.worker.inner.pump();
    let before = public_snapshot(&mut h, &key);
    assert_eq!(
        before.settings.catalog_error.as_deref(),
        Some(catalog_error)
    );
    assert_eq!(
        before.settings.failure.as_ref().unwrap().code,
        ErrorCode::ReadFailed
    );
    assert_eq!(
        before.settings.failure.as_ref().unwrap().detail,
        catalog_error
    );
    let root = warm_tree(h._dir.path());
    let runtime = h.worker.state.services.runtime.test_runtime();
    let stops = runtime.lock().unwrap().stop_calls.clone();
    let commands = h.trace.lock().unwrap().commands.clone();
    let events = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let message = "原始 failure\nsecond line";
    runtime.lock().unwrap().start_error = Some(message.into());
    let first = admit(&mut h, &key);
    let second = admit(&mut h, &key);
    let ids = [first.id().clone(), second.id().clone()];
    assert_ne!(ids[0], ids[1]);
    for request in [&first, &second] {
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    }
    // Opening intake may already have queued a poll ahead of the start.
    // Join the complete existing batch, then intake its actual outcomes once.
    let jobs: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!jobs.is_empty());
    for job in jobs {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    for (request, id) in [&first, &second].into_iter().zip(&ids) {
        assert_eq!(request.id(), id);
        let observed = request.try_poll().unwrap();
        let RequestPoll::Ready(Err(error)) = observed else {
            panic!(
                "original native failure: {observed:?}; attempt={:?}",
                h.worker.state.services.runtime.start_attempt(&key.session)
            )
        };
        assert_eq!(error.code, ErrorCode::WorkerFailed);
        assert_eq!(error.detail, message);
        let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
            prompt_outcome(&mut h, request.id())
        else {
            panic!("retained original failure")
        };
        assert_eq!(retained, error);
    }
    for _ in 0..3 {
        h.worker.inner.pump();
    }
    let after = public_snapshot(&mut h, &key);
    assert_eq!(after.generation, None);
    assert_eq!(
        after.summary.runtime_state,
        crate::domain::RuntimeState::Crashed {
            reason: message.into()
        }
    );
    let a = &after.settings;
    let b = &before.settings;
    assert_eq!(
        (
            &a.local,
            &a.recorded,
            &a.recorded_model,
            &a.confirmed,
            &a.confirmed_lease
        ),
        (
            &b.local,
            &b.recorded,
            &b.recorded_model,
            &b.confirmed,
            &b.confirmed_lease
        )
    );
    assert_eq!(
        (&a.models, &a.levels_model, &a.levels, a.context),
        (&b.models, &b.levels_model, &b.levels, b.context)
    );
    assert_eq!(
        (
            &a.operation,
            a.local_explicit,
            a.catalog_loading,
            a.catalog_loaded,
            &a.catalog_error,
            a.pending,
            &a.failure
        ),
        (
            &b.operation,
            b.local_explicit,
            b.catalog_loading,
            b.catalog_loaded,
            &b.catalog_error,
            b.pending,
            &b.failure
        )
    );
    let mut diagnostics = 0;
    let mut crashed = 0;
    loop {
        let event = match events.subscription.try_poll().unwrap() {
            octarium_api::events::SubscriptionPoll::Event(event) => event,
            octarium_api::events::SubscriptionPoll::Empty => break,
            other => panic!("unexpected event stream termination: {other:?}"),
        };
        match event.value {
            octarium_api::events::BackendEvent::Diagnostic { resource, error } => {
                assert_eq!(
                    resource,
                    octarium_api::identity::ResourceKey::Session(key.clone())
                );
                assert_eq!(error.code, ErrorCode::WorkerFailed);
                assert_eq!(error.detail, message);
                diagnostics += 1;
            }
            octarium_api::events::BackendEvent::SessionChanged(snapshot) if matches!(&snapshot.summary.runtime_state, crate::domain::RuntimeState::Crashed { reason } if reason == message) =>
            {
                assert_eq!(snapshot.key, key);
                crashed += 1;
            }
            _ => {}
        }
    }
    assert_eq!((crashed, diagnostics), (1, 1));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(
        h.trace.lock().unwrap().starts,
        vec![(
            key.session.clone(),
            h.project_root.clone(),
            h._dir.path().join("sessions"),
            None,
            RecordedSelection::default()
        )]
    );
    assert_eq!(h.trace.lock().unwrap().commands, commands);
    assert_eq!(runtime.lock().unwrap().stop_calls, stops);
    assert_eq!(warm_tree(h._dir.path()), root);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn runtime_intent_public_timeout_preserves_failure_before_late_success() {
    let opening: JobQueue = Arc::new(Mutex::new(VecDeque::new()));
    let queued = opening.clone();
    let mut h = harness_with_executors(
        Some(WorkerSpawner::new(move |job| {
            queued.lock().unwrap().push_back(job)
        })),
        None,
    );
    let key = h.session_key("warm-timeout");
    let open = h
        .backend
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: octarium_api::commands::SessionOpenSource::Pathless,
            workspace_root: h.project_root.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(opening.lock().unwrap().len(), 1);
    std::thread::spawn(opening.lock().unwrap().pop_front().unwrap())
        .join()
        .unwrap();
    h.worker.inner.pump();
    let before = public_snapshot(&mut h, &key);
    assert!(before.settings.catalog_loaded);
    assert!(before.settings.models.is_empty());
    let root = warm_tree(h._dir.path());
    let commands = h.trace.lock().unwrap().commands.clone();
    let events = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    assert!(runtime.lock().unwrap().stop_calls.is_empty());
    let request = admit(&mut h, &key);
    let original_id = request.id().clone();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        prompt_outcome(&mut h, &original_id),
        octarium_api::requests::RetainedOutcome::Pending(
            octarium_api::requests::RequestPhase::Executing
        )
    ));
    assert!(
        h.worker
            .state
            .services
            .runtime
            .start_reservation(&key.session)
            .is_some()
    );
    assert_eq!(
        public_snapshot(&mut h, &key).summary.runtime_state,
        crate::domain::RuntimeState::Starting
    );
    let held: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!held.is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    let admitted_at = std::time::Instant::now();
    h.worker
        .state
        .services
        .runtime
        .tick_startups(admitted_at + Duration::from_secs(20));
    h.worker.inner.pump();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    assert!(h.worker.state.services.runtime.is_starting(&key.session));
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    h.worker.state.services.runtime.tick_startups(
        admitted_at + crate::sessions::service::START_TIMEOUT + Duration::from_secs(1),
    );
    h.worker.inner.pump();
    let RequestPoll::Ready(Err(error)) = request.try_poll().unwrap() else {
        panic!("original timeout")
    };
    assert_eq!(error.code, ErrorCode::WorkerFailed);
    assert_eq!(error.detail, "Agent session startup timed out");
    let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
        prompt_outcome(&mut h, &original_id)
    else {
        panic!("retained timeout")
    };
    assert_eq!(retained, error);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    for job in held {
        std::thread::spawn(job).join().unwrap();
    }
    let delivered_generation = runtime.lock().unwrap().running[&key.session];
    assert_eq!(
        h.trace.lock().unwrap().starts,
        vec![(
            key.session.clone(),
            h.project_root.clone(),
            h._dir.path().join("sessions"),
            None,
            RecordedSelection::default()
        )]
    );
    // Late success intake schedules the existing exact-generation stop.
    h.worker.inner.pump();
    let cleanup: Vec<_> = h.jobs.lock().unwrap().drain(..).collect();
    assert!(!cleanup.is_empty());
    for job in cleanup {
        std::thread::spawn(job).join().unwrap();
    }
    h.worker.inner.pump();
    assert_eq!(
        runtime.lock().unwrap().stop_calls,
        vec![(key.session.clone(), delivered_generation)]
    );
    assert!(!runtime.lock().unwrap().running.contains_key(&key.session));
    for _ in 0..3 {
        h.worker.inner.pump();
    }
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&key.session)
            .is_none()
    );
    assert_eq!(request.id(), &original_id);
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(actual)) if actual == error)
    );
    let octarium_api::requests::RetainedOutcome::Command(Err(retained)) =
        prompt_outcome(&mut h, &original_id)
    else {
        panic!("immutable timeout")
    };
    assert_eq!(retained, error);
    let after = public_snapshot(&mut h, &key);
    assert_eq!(after.generation, None);
    assert_eq!(
        after.summary.runtime_state,
        crate::domain::RuntimeState::Crashed {
            reason: error.detail.clone()
        }
    );
    let a = &after.settings;
    let b = &before.settings;
    assert_eq!(
        (
            &a.local,
            &a.recorded,
            &a.recorded_model,
            &a.confirmed,
            &a.confirmed_lease
        ),
        (
            &b.local,
            &b.recorded,
            &b.recorded_model,
            &b.confirmed,
            &b.confirmed_lease
        )
    );
    assert_eq!(
        (&a.models, &a.levels_model, &a.levels, a.context),
        (&b.models, &b.levels_model, &b.levels, b.context)
    );
    assert_eq!(
        (
            &a.operation,
            a.local_explicit,
            a.catalog_loading,
            a.catalog_loaded,
            &a.catalog_error,
            a.pending,
            &a.failure
        ),
        (
            &b.operation,
            b.local_explicit,
            b.catalog_loading,
            b.catalog_loaded,
            &b.catalog_error,
            b.pending,
            &b.failure
        )
    );
    let mut observed = (0, 0);
    loop {
        match events.subscription.try_poll().unwrap() {
            octarium_api::events::SubscriptionPoll::Empty => break,
            octarium_api::events::SubscriptionPoll::Event(event) => match event.value {
                octarium_api::events::BackendEvent::Diagnostic {
                    resource,
                    error: diagnostic,
                } => {
                    assert_eq!(
                        resource,
                        octarium_api::identity::ResourceKey::Session(key.clone())
                    );
                    assert_eq!(diagnostic, error);
                    observed.1 += 1;
                }
                octarium_api::events::BackendEvent::SessionChanged(snapshot) if matches!(&snapshot.summary.runtime_state, crate::domain::RuntimeState::Crashed { reason } if reason == &error.detail) =>
                {
                    observed.0 += 1;
                }
                _ => {}
            },
            other => panic!("unexpected subscription end: {other:?}"),
        }
    }
    assert_eq!(observed, (1, 1));
    assert_eq!(h.trace.lock().unwrap().start_calls, 1);
    assert_eq!(h.trace.lock().unwrap().commands, commands);
    assert_eq!(warm_tree(h._dir.path()), root);
    assert_eq!(h.command_count("prompt"), 0);
    assert_eq!(h.command_count("set_session_name"), 0);
}

#[test]
fn runtime_intent_concurrent_first_prompt_shares_start_and_delivers_once() {
    for ensure_first in [false, true] {
        let mut h = harness();
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
        let key = h.session_key("slash-with-first-message");
        let (path, bytes) = h.saved_fixture(&key.session.0);
        h.held_saved_open(&key);
        h.run_held_job(0);
        let reads = std::mem::take(&mut *h.jobs.lock().unwrap());
        assert_eq!(reads.len(), 2);
        let (ensure, prompt) = if ensure_first {
            let ensure = admit(&mut h, &key);
            (
                ensure,
                admit_test_prompt(&mut h, &key, "actual user message\n"),
            )
        } else {
            let prompt = admit_test_prompt(&mut h, &key, "actual user message\n");
            (admit(&mut h, &key), prompt)
        };
        assert!(matches!(ensure.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.trace.lock().unwrap().start_calls, 0);
        assert_eq!(h.command_count("prompt"), 0);
        for read in reads {
            read();
            h.worker.inner.pump();
        }
        h.settle_start(&key.session);
        let delivered = delivered_test_prompt(&prompt);
        h.drain_runtime();
        let ensured = ensure.try_poll().unwrap();
        assert!(
            matches!(&ensured, RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) if lease == &delivered.lease),
            "{ensured:?}"
        );
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        assert_eq!(h.command_count("prompt"), 1);
        assert_eq!(h.command_count("set_session_name"), 0);
        h.worker.inner.pump();
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), 1);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

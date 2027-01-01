use morino_agent_protocol::AgentLaunchRequest;
use morino_api::{
    self as api, CommandResult, SessionKey,
    commands::{SettingsIntent, ThinkingChoice},
    events::BackendEvent,
    identity::{ExtensionRequestVersion, RuntimeLease},
};

use super::*;

#[test]
fn api_workspace_prepare_preserves_authority_and_settles_discovery_with_recovery() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
    let key = h.session_key("authoritative");
    let unopened = h.session_key("discovery-held");
    let (path, bytes) = h.saved_fixture(&key.session.0);
    let (other_path, other_bytes) = h.saved_fixture(&unopened.session.0);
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
    let choice = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Thinking(ThinkingChoice("low".into())),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        choice.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let revision = h.worker.state.sessions.sessions[&key.session]
        .transcript_revision()
        .sources;
    let history = h.worker.session_history(key.clone(), None).unwrap();
    let explicit = format!("{:?}", h.settings_snapshot(&key).local);
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
    let refresh = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    let held_open = h
        .backend
        .command(Command::OpenSession {
            session: unopened.clone(),
        })
        .unwrap();
    let discovery = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        held_open.try_poll().unwrap(),
        RequestPoll::Pending
    ));
    assert!(matches!(
        discovery.try_poll().unwrap(),
        RequestPoll::Pending
    ));
    let jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    let prepare = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) = prepare.try_poll().unwrap()
    else {
        panic!("actual preparation");
    };
    assert!(
        matches!(held_open.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(
        matches!(refresh.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(
        matches!(discovery.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    let rejected = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    let blocked_open = h
        .backend
        .command(Command::OpenSession {
            session: unopened.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(rejected.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(
        matches!(blocked_open.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.inner.run_once(); // stale jobs remain held across both admissions
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    for job in jobs {
        job();
    }
    h.worker.inner.pump();
    assert!(!h.worker.state.sessions.contains(&unopened.session));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .transcript_revision()
            .sources,
        revision
    );
    assert_eq!(
        format!("{:?}", h.worker.session_history(key.clone(), None).unwrap()),
        format!("{history:?}")
    );
    assert_eq!(format!("{:?}", h.settings_snapshot(&key).local), explicit);
    let current = h.settings_snapshot(&key);
    let mut last = None;
    while let api::events::SubscriptionPoll::Event(event) =
        bootstrap.subscription.try_poll().unwrap()
    {
        if let BackendEvent::SessionChanged(snapshot) = event.value {
            last = Some(snapshot);
        }
    }
    assert_eq!(
        format!("{:?}", last.unwrap().settings),
        format!("{current:?}")
    );
    let outcome = h
        .backend
        .query(Query::RequestOutcome {
            request: held_open.id().clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        outcome.try_poll().unwrap(),
        RequestPoll::Ready(Ok(api::QueryResult::RequestOutcome(
            api::requests::RetainedOutcome::Command(Err(_))
        )))
    ));
    let recovery = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: SettingsIntent::Refresh,
        })
        .unwrap();
    let new_open = h
        .backend
        .command(Command::OpenSession {
            session: unopened.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        recovery.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(matches!(
        new_open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert_eq!(format!("{:?}", h.settings_snapshot(&key).local), explicit);
    assert!(h.settings_snapshot(&key).failure.is_none());
    assert_eq!(
        h.worker.state.sessions.sessions[&unopened.session]
            .conversation()
            .history_entries
            .len(),
        8
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::read(other_path).unwrap(), other_bytes);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

fn assert_expired_extension_refusal(
    h: &mut Harness,
    key: &SessionKey,
    lease: &RuntimeLease,
    version: ExtensionRequestVersion,
    expected: ErrorCode,
) {
    use morino_api::commands::ExtensionAnswer;
    let before = public_snapshot(h, key);
    assert!(before.conversation.pending_extension_request.is_some());
    assert!(before.conversation.pending_extension_deadline.unwrap() <= std::time::Instant::now());
    let owned = h
        .worker
        .state
        .interaction
        .extensions
        .pending
        .contains_key(&key.session);
    assert!(owned);
    let counter = h.worker.state.interaction.extensions.next_version;
    let bootstrap = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    let commands = h.trace.lock().unwrap().commands.clone();
    let starts = h.trace.lock().unwrap().start_calls;
    let refused = extension_submit(
        h,
        lease,
        version,
        "expired-guard",
        ExtensionAnswer::Confirm(true),
    );
    h.worker.inner.run_once();
    assert_eq!(extension_error(&refused), expected);
    let after = public_snapshot(h, key);
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.runtime, before.runtime);
    assert_eq!(
        after.extension_request_version,
        before.extension_request_version
    );
    assert_eq!(
        after.conversation.pending_extension_deadline,
        before.conversation.pending_extension_deadline
    );
    assert_eq!(format!("{after:?}"), format!("{before:?}"));
    assert_eq!(
        h.worker
            .state
            .interaction
            .extensions
            .pending
            .contains_key(&key.session),
        owned
    );
    assert_eq!(h.worker.state.interaction.extensions.next_version, counter);
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        api::SubscriptionPoll::Empty
    ));
    let fresh = h.backend.snapshot_subscribe(Vec::new(), None).unwrap();
    assert_eq!(
        format!("{:?}", fresh.snapshot),
        format!("{:?}", bootstrap.snapshot)
    );
    let trace = h.trace.lock().unwrap();
    assert_eq!(trace.commands, commands);
    assert_eq!(trace.start_calls, starts);
    assert!(trace.extension_responses.is_empty());
}

#[test]
fn extension_expired_dialog_refuses_service_issued_queue_before_expiry() {
    for abort in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "expired-service-queue");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        // Real service-issued correlation, independent of Backend's duplicate guard.
        let owner = h
            .backend
            .command(Command::ClearQueue {
                lease: lease.clone(),
            })
            .unwrap();
        let admitted = h.worker.inner.command_rx.try_recv().unwrap();
        assert_eq!(admitted.completion.id(), owner.id());
        assert!(admitted.completion.begin_execution().unwrap());
        h.worker.state.services.runtime.own_queue_control(
            owner.id().clone(),
            lease.clone(),
            deadline,
        );
        h.worker
            .state
            .services
            .runtime
            .send_queue_phase(&lease, false, deadline)
            .unwrap();
        let clear = h.issued("clear_queue");
        if abort {
            h.reply(&key, lease.generation, &clear, true, None);
            h.worker
                .state
                .services
                .runtime
                .send_queue_phase(&lease, true, deadline)
                .unwrap();
        }
        let version = routed_extension(&mut h, &key, "expired-guard", "confirm", Some(0));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .queue_control_pending(&key.session)
        );
        assert!(
            !h.worker
                .state
                .queue
                .queue_controls
                .contains_key(&key.session)
        );
        assert_expired_extension_refusal(&mut h, &key, &lease, version, ErrorCode::Busy);
        assert!(
            h.worker
                .state
                .services
                .runtime
                .queue_control_pending(&key.session)
        );
        let issued = h.issued(if abort { "abort" } else { "clear_queue" });
        assert!(
            h.worker
                .state
                .services
                .runtime
                .correlate(&key.session, &issued)
                .is_some()
        );
        assert_eq!(h.command_count("clear_queue"), 1);
        assert_eq!(h.command_count("abort"), usize::from(abort));
    }
}

#[test]
fn extension_expired_dialog_refuses_held_clear_and_stop_operations() {
    for (stop, abort) in [(false, false), (true, false), (true, true)] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "expired-backend-queue");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let version = routed_extension(&mut h, &key, "expired-guard", "confirm", Some(0));
        let queue = h
            .backend
            .command(if stop {
                Command::StopWork {
                    lease: lease.clone(),
                }
            } else {
                Command::ClearQueue {
                    lease: lease.clone(),
                }
            })
            .unwrap();
        h.worker.inner.run_once();
        if abort {
            let clear = h.issued("clear_queue");
            h.reply(&key, lease.generation, &clear, true, Some(queue_text()));
        }
        assert!(matches!(queue.try_poll().unwrap(), RequestPoll::Pending));
        assert_expired_extension_refusal(&mut h, &key, &lease, version, ErrorCode::Busy);
        assert!(matches!(queue.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.command_count("clear_queue"), 1);
        assert_eq!(h.command_count("abort"), usize::from(abort));
    }
}

#[test]
fn extension_expired_dialog_refuses_lifecycle_runtime_and_mutex_guards() {
    for guard in [
        "stop", "idle", "closed", "gone", "replaced", "busy", "poison",
    ] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "expired-admission");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let version = routed_extension(&mut h, &key, "expired-guard", "confirm", Some(0));
        let runtime = h.worker.state.services.runtime.test_runtime();
        let mut held = None;
        let expected = match guard {
            "stop" => {
                h.worker
                    .state
                    .services
                    .runtime
                    .stop_generation(key.session.clone(), lease.generation);
                ErrorCode::Stopping
            }
            "idle" => {
                h.worker
                    .state
                    .services
                    .runtime
                    .set_active_work(&key.session, false);
                let idle = h
                    .worker
                    .state
                    .services
                    .runtime
                    .tick_idle(std::time::Instant::now(), Duration::ZERO);
                assert_eq!(idle.len(), 1);
                assert_eq!(idle[0].generation, lease.generation);
                ErrorCode::Stopping
            }
            "closed" => {
                h.worker
                    .state
                    .services
                    .runtime
                    .close_session(&key.session, Some(lease.generation));
                ErrorCode::Stopping
            }
            "gone" => {
                assert!(
                    matches!(runtime.lock().unwrap().stop(&key.session, Duration::ZERO), AgentStopOutcome::Stopped { generation, .. } if generation == lease.generation)
                );
                ErrorCode::NotRunning
            }
            "replaced" => {
                let replacement = runtime
                    .lock()
                    .unwrap()
                    .start(AgentLaunchRequest {
                        fresh_membership_epoch: None,
                        session: key.session.clone(),
                        workspace: h.project_root.to_path_buf(),
                        storage_root: Some(
                            h.worker.state.services.runtime.session_root().to_path_buf(),
                        ),
                        resume: None,
                        selection: RecordedSelection::default(),
                        mcp_servers: Vec::new(),
                    })
                    .unwrap()
                    .generation;
                assert_ne!(replacement, lease.generation);
                ErrorCode::StaleGeneration
            }
            "busy" => {
                held = Some(runtime.lock().unwrap());
                ErrorCode::Busy
            }
            "poison" => {
                let poisoned = runtime.clone();
                assert!(
                    std::thread::spawn(move || {
                        let _guard = poisoned.lock().unwrap();
                        panic!("expired extension mutex fixture");
                    })
                    .join()
                    .is_err()
                );
                ErrorCode::WorkerFailed
            }
            _ => unreachable!(),
        };
        assert_expired_extension_refusal(&mut h, &key, &lease, version, expected);
        drop(held);
    }
}

#[test]
fn extension_expired_dialog_refuses_preparation_and_committed_release() {
    for kind in [
        "session",
        "workspace",
        "release",
        "commit-session",
        "commit-workspace",
    ] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "expired-release");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let version = routed_extension(&mut h, &key, "expired-guard", "confirm", Some(0));
        let expected = if kind == "release" {
            let released = h
                .backend
                .command(Command::ReleaseSession {
                    lease: lease.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(released.try_poll().unwrap(), RequestPoll::Pending));
            ErrorCode::Stopping
        } else {
            let workspace = kind.contains("workspace");
            let prepared = h
                .backend
                .command(if workspace {
                    Command::PrepareWorkspaceRelease {
                        workspace: h.workspace.clone(),
                    }
                } else {
                    Command::PrepareSessionClose {
                        session: key.clone(),
                    }
                })
                .unwrap();
            h.worker.inner.run_once();
            let RequestPoll::Ready(Ok(result)) = prepared.try_poll().unwrap() else {
                panic!("actual expired-dialog preparation");
            };
            let token = match result {
                CommandResult::SessionClosePrepared { token, .. } => token,
                CommandResult::Prepared(preparation) => preparation.token,
                _ => panic!("actual preparation token"),
            };
            if kind.starts_with("commit") {
                if workspace {
                    let approve = h
                        .backend
                        .command(Command::ApproveWorkspaceRelease {
                            token: token.clone(),
                            leases: vec![lease.clone()],
                        })
                        .unwrap();
                    h.worker.inner.run_once();
                    assert!(matches!(
                        approve.try_poll().unwrap(),
                        RequestPoll::Ready(Ok(_))
                    ));
                }
                let committed = h
                    .backend
                    .command(if workspace {
                        Command::CommitWorkspaceRelease { token }
                    } else {
                        Command::CommitSessionClose { token }
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    committed.try_poll().unwrap(),
                    RequestPoll::Pending
                ));
            }
            if kind == "commit-session" {
                ErrorCode::Stopping
            } else {
                ErrorCode::Busy
            }
        };
        assert_expired_extension_refusal(&mut h, &key, &lease, version, expected);
    }
}

#[test]
fn api_workspace_prepare_invalidates_held_opening_before_and_after_cancel() {
    for cancel_before_completion in [false, true] {
        for catalog_first in [false, true] {
            let mut h = harness();
            h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("b")));
            let keys = [h.session_key("prepared-a"), h.session_key("prepared-b")];
            let mut fixtures = Vec::new();
            let mut jobs = Vec::new();
            let mut history_queries = Vec::new();
            let mut refreshes = Vec::new();
            let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
            for key in &keys {
                fixtures.push(h.saved_fixture(&key.session.0));
                let open = h
                    .backend
                    .command(Command::OpenSession {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                h.run_jobs(); // discovery only; hydration is scheduled by pump
                h.worker.inner.pump();
                assert!(matches!(
                    open.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
                let old_catalog = h.jobs.lock().unwrap().pop_back().unwrap();
                let history = h.jobs.lock().unwrap().pop_back().unwrap();
                let query = h
                    .backend
                    .query(Query::History {
                        session: key.clone(),
                        since: None,
                    })
                    .unwrap();
                let refresh = h
                    .backend
                    .command(Command::Settings {
                        session: key.clone(),
                        intent: SettingsIntent::Refresh,
                    })
                    .unwrap();
                h.worker.inner.run_once();
                let catalog = h.jobs.lock().unwrap().pop_back().unwrap();
                assert!(matches!(query.try_poll().unwrap(), RequestPoll::Pending));
                assert!(matches!(refresh.try_poll().unwrap(), RequestPoll::Pending));
                jobs.push((history, catalog, old_catalog));
                history_queries.push(query);
                refreshes.push(refresh);
            }
            let prepare = h
                .backend
                .command(Command::PrepareWorkspaceRelease {
                    workspace: h.workspace.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) =
                prepare.try_poll().unwrap()
            else {
                panic!("actual preparation completion");
            };
            assert!(preparation.leases.is_empty());
            if cancel_before_completion {
                let cancel = h
                    .backend
                    .command(Command::CancelWorkspaceRelease {
                        token: preparation.token.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once(); // no pump between prepare and cancel
                assert!(matches!(
                    cancel.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
            }
            for (history, catalog, old_catalog) in jobs {
                if catalog_first {
                    catalog();
                    h.worker.inner.pump();
                    history();
                } else {
                    history();
                    h.worker.inner.pump();
                    catalog();
                }
                old_catalog();
                h.worker.inner.pump();
            }
            for (index, key) in keys.iter().enumerate() {
                let resource = &h.worker.state.sessions.sessions[&key.session];
                assert!(
                    resource.conversation().history_entries.is_empty(),
                    "preparation must reject pre-transition history"
                );
                assert!(
                    resource.settings.local.is_none(),
                    "stale catalogs must not supply defaults"
                );
                assert!(matches!(
                    history_queries[index].try_poll().unwrap(),
                    RequestPoll::Ready(Err(_))
                ));
                assert!(matches!(
                    refreshes[index].try_poll().unwrap(),
                    RequestPoll::Ready(Err(_))
                ));
                let outcome = h
                    .backend
                    .query(Query::RequestOutcome {
                        request: history_queries[index].id().clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    outcome.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(api::QueryResult::RequestOutcome(
                        api::requests::RetainedOutcome::Query(Err(_))
                    )))
                ));
            }
            let mut events = 0;
            while let api::events::SubscriptionPoll::Event(event) =
                bootstrap.subscription.try_poll().unwrap()
            {
                if let BackendEvent::SessionChanged(snapshot) = event.value {
                    assert!(snapshot.conversation.history_entries.is_empty());
                    assert!(snapshot.settings.local.is_none());
                    events += 1;
                }
            }
            assert!(events >= 2);
            if !cancel_before_completion {
                let blocked = h
                    .backend
                    .command(Command::Settings {
                        session: keys[0].clone(),
                        intent: SettingsIntent::Retry,
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(
                    matches!(blocked.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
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
            }
            for key in &keys {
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
                assert_eq!(
                    h.worker.state.sessions.sessions[&key.session]
                        .conversation()
                        .history_entries
                        .len(),
                    8
                );
                assert_eq!(
                    h.settings_snapshot(key).local.unwrap().model.unwrap().id,
                    "a"
                );
            }
            for (path, bytes) in fixtures {
                assert_eq!(fs::read(path).unwrap(), bytes);
            }
            assert_eq!(h.trace.lock().unwrap().start_calls, 0);
            assert!(h.trace.lock().unwrap().commands.is_empty());
        }
    }
}

#[test]
fn workspace_release_is_a_two_phase_capture() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "release-1");
    let generation = h.worker.attached_generation(&key).unwrap();

    let prepare = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(CommandResult::Prepared(preparation))) = prepare.try_poll().unwrap()
    else {
        panic!("expected a prepared release");
    };
    assert_eq!(preparation.leases.len(), 1);
    assert_eq!(preparation.leases[0].generation, generation);

    // Validation confirms the exact captured generation.
    let validate = h
        .backend
        .query(Query::ValidateWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(api::QueryResult::ReleaseValidated(validated))) =
        validate.try_poll().unwrap()
    else {
        panic!("expected a validated release");
    };
    assert_eq!(validated.leases, preparation.leases);

    // Approval must match the prepared leases exactly.
    let mismatched = h
        .backend
        .command(Command::ApproveWorkspaceRelease {
            token: preparation.token.clone(),
            leases: vec![],
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = mismatched.try_poll().unwrap() else {
        panic!("expected a stale refusal");
    };
    assert_eq!(error.code, ErrorCode::StaleGeneration);

    let approve = h
        .backend
        .command(Command::ApproveWorkspaceRelease {
            token: preparation.token.clone(),
            leases: preparation.leases.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(_)) = approve.try_poll().unwrap() else {
        panic!("expected an approval");
    };

    // Progress reports the captured generation as still pending until commit.
    let progress = h
        .backend
        .query(Query::WorkspaceReleaseProgress {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Ok(api::QueryResult::ReleaseProgress(progress))) =
        progress.try_poll().unwrap()
    else {
        panic!("expected progress");
    };
    assert_eq!(progress.pending.len(), 1);
    assert!(progress.released.is_empty());

    // Commit waits for the exact-generation terminal stop acknowledgement.
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    h.run_jobs();
    h.worker.inner.pump();
    let RequestPoll::Ready(Ok(CommandResult::Applied { .. })) = commit.try_poll().unwrap() else {
        panic!("expected a committed release");
    };

    // Cancel of an unknown token is a typed not-found refusal.
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.run_once();
    let RequestPoll::Ready(Err(error)) = cancel.try_poll().unwrap() else {
        panic!("expected a not-found refusal");
    };
    assert_eq!(error.code, ErrorCode::NotFound);
}

//! Preparation failure preserves the original work; successful preparation
//! records its own mutations without reacquiring a contended runtime mutex.
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use octarium_api::{Backend, CommandResult, SessionKey};

use super::{
    Command, ErrorCode, Harness, RequestPoll, admit_test_prompt, editor_arrival, harness,
    local_catalog, open_and_attach, public_snapshot,
};

#[test]
fn final_captured_registry_removal_after_original_stop_and_client_ack() {
    use crate::{
        persistence::{
            CapturedClientWorkspaceRemoval, ClientNavigation, ClientPreferenceCoordinator,
            ClientWorkspaceRemoval, SplitStorePaths,
        },
        workspaces::CapturedRegistryRemoval,
    };
    for mutation in ["unchanged", "replacement", "aba", "deadline"] {
        let mut h = harness();
        // A sibling row keeps the captured registry non-trivial while the
        // prepared workspace's release settles.
        h.worker
            .state
            .services
            .registry
            .register_workspace(octarium_domain::workspace::WorkspaceDefinition {
                id: octarium_domain::workspace::WorkspaceId::new(),
                project_id: h.worker.state.services.registry.snapshot().projects[0]
                    .id
                    .clone(),
                checkout: None,
                name: "Sibling".into(),
                session_ids: vec![],
            })
            .unwrap();
        let live = open_and_attach(&mut h, "late-original-live");
        let preparation = super::exact_preparation(&mut h);
        super::exact_approve(&mut h, &preparation);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let commit = h
            .backend
            .command(Command::CommitWorkspaceRelease {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        h.drain_runtime();
        h.worker.inner.pump();
        let RequestPoll::Ready(Ok(CommandResult::Applied {
            revision: original_commit_revision,
        })) = commit.try_poll().unwrap()
        else {
            panic!("original commit must be applied");
        };
        let query = h
            .backend
            .query(octarium_api::Query::WorkspaceReleaseProgress {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(octarium_api::QueryResult::ReleaseProgress(progress))) =
            query.try_poll().unwrap()
        else {
            panic!("original release must settle");
        };
        assert!(progress.pending.is_empty());
        assert!(progress.failures.is_empty());
        assert_eq!(progress.released, preparation.leases);
        let registry = h.worker.state.services.registry.clone();
        let paths = SplitStorePaths::new(h._dir.path());
        let mut writer = ClientPreferenceCoordinator::new(
            octarium_store::persistence::open_paired_client_store(paths.clone(), "gen-one"),
        );
        let mut ack = writer
            .schedule_captured_workspace_removal(CapturedClientWorkspaceRemoval::new(
                ClientWorkspaceRemoval {
                    backend_id: h.workspace.backend.clone(),
                    workspaces: vec![h.workspace.workspace.clone()],
                    projects: vec![],
                },
                preparation.registry.clone(),
                deadline,
            ))
            .unwrap();
        loop {
            if let Some(result) = ack.try_poll() {
                result.unwrap();
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let original = preparation.registry.workspaces[&h.workspace.workspace].clone();
        let b = preparation
            .registry
            .workspaces
            .values()
            .find(|row| row.id != original.id)
            .unwrap()
            .clone();
        if matches!(mutation, "replacement" | "aba") {
            let mut new = original.clone();
            new.session_ids = vec![octarium_domain::SessionId::new("replacement-member")];
            registry.update_workspace(new).unwrap();
            if mutation == "aba" {
                registry.update_workspace(original.clone()).unwrap();
            }
            writer
                .schedule_navigation(ClientNavigation {
                    backend_id: h.workspace.backend.clone(),
                    project_order: vec![],
                    workspace_order: vec![original.id.clone(), b.id.clone()],
                    active_workspace: Some(h.workspace.clone()),
                })
                .unwrap();
            writer.flush(Duration::from_secs(2)).unwrap();
        }
        let backend = std::fs::read(paths.backend_state_path("gen-one")).unwrap();
        let client = std::fs::read(paths.client_state_path("gen-one")).unwrap();
        let batch = CapturedRegistryRemoval {
            authority: preparation.registry.clone(),
            workspaces: vec![original.id.clone()],
            project: None,
            deadline: if mutation == "deadline" {
                std::time::Instant::now()
            } else {
                deadline
            },
        };
        let result = registry.remove_captured(batch.clone());
        if mutation == "unchanged" {
            let receipt = result.unwrap();
            assert_eq!(receipt.removed, vec![original]);
            assert_eq!(receipt.revision, preparation.registry.revision + 1);
        } else {
            let error = result.unwrap_err();
            assert!(!error.effect_uncertain);
            assert_eq!(
                error.error.code,
                if mutation == "deadline" {
                    ErrorCode::DeadlineExceeded
                } else {
                    ErrorCode::StaleRevision
                }
            );
            assert_eq!(
                std::fs::read(paths.backend_state_path("gen-one")).unwrap(),
                backend
            );
            assert_eq!(
                std::fs::read(paths.client_state_path("gen-one")).unwrap(),
                client
            );
            // An earlier admitted stop remains actual partial teardown. Neither
            // the original result nor a repeated expired/stale final call starts
            // a second stop or turns the old approval into a new one.
            assert_eq!(
                registry.remove_captured(batch).unwrap_err().error.code,
                error.error.code
            );
        }
        assert!(registry.snapshot().workspaces.contains(&b));
        assert!(h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].committed);
        assert!(
            matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::Applied { revision })) if revision == original_commit_revision)
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls,
            vec![(live.session, preparation.leases[0].generation)]
        );
        writer.shutdown(Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn registry_admission_parked_by_keeps_original_authority_through_aba() {
    let mut h = harness();
    open_and_attach(&mut h, "registry-parked-live");
    let held = hold_poll(&mut h);
    let original = h
        .worker
        .state
        .services
        .registry
        .snapshot()
        .workspaces
        .iter()
        .find(|row| row.id == h.workspace.workspace)
        .unwrap()
        .clone();
    let deadline = std::time::Instant::now() + octarium_api::requests::PREPARATION_ADMISSION_BUDGET;
    let request = h
        .backend
        .command(Command::PrepareWorkspaceReleaseBy {
            workspace: h.workspace.clone(),
            admission_deadline: deadline,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    let registry = h.worker.state.services.registry.clone();
    let naming = registry.workspace_naming(&original.id).unwrap();
    registry
        .rename_workspace(
            &original.id,
            naming.revision,
            "Parked concurrent mutation".into(),
        )
        .unwrap();
    registry
        .rename_workspace(&original.id, naming.revision + 1, original.name)
        .unwrap();
    drop(held);
    h.worker
        .inner
        .advance_preparation_admission(std::time::Instant::now() + Duration::from_millis(5));
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
    );
    assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
    assert!(std::time::Instant::now() < deadline);
}

#[test]
fn registry_admission_unchanged_registered_and_observed_unregistered_release() {
    for registered in [true, false] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "registry-success-live");
        let dormant = h.session_key("registry-success-dormant");
        h.worker.open_session(dormant).unwrap();
        if !registered {
            h.worker
                .state
                .services
                .registry
                .remove_workspace(&h.workspace.workspace)
                .unwrap();
        }
        let preparation = super::exact_preparation(&mut h);
        assert_eq!(
            preparation
                .registry
                .workspaces
                .contains_key(&h.workspace.workspace),
            registered
        );
        super::exact_approve(&mut h, &preparation);
        let commit = h
            .backend
            .command(Command::CommitWorkspaceRelease {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].committed);
        h.drain_runtime();
        h.worker.inner.pump();
        assert!(matches!(
            commit.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls,
            vec![(key.session, preparation.leases[0].generation)]
        );
    }
}

#[test]
fn registry_admission_original_authority_rejects_rename_aba_replacement() {
    for approved in [false, true] {
        for mutation in 0..3 {
            let mut h = harness();
            open_and_attach(&mut h, "registry-live");
            let dormant = h.session_key("registry-dormant");
            h.worker.open_session(dormant).unwrap();
            let preparation = super::exact_preparation(&mut h);
            assert_eq!(preparation.openings.len(), 2);
            assert_eq!(preparation.leases.len(), 1);
            if approved {
                super::exact_approve(&mut h, &preparation);
            }
            let registry = h.worker.state.services.registry.clone();
            let original = preparation.registry.workspaces[&h.workspace.workspace].clone();
            if mutation == 2 {
                registry.remove_workspace(&original.id).unwrap();
                registry.register_workspace(original.clone()).unwrap();
            } else {
                let naming = registry.workspace_naming(&original.id).unwrap();
                registry
                    .rename_workspace(&original.id, naming.revision, "Concurrent rename".into())
                    .unwrap();
                if mutation == 1 {
                    registry
                        .rename_workspace(&original.id, naming.revision + 1, original.name.clone())
                        .unwrap();
                }
            }
            if !approved {
                let request = h
                    .backend
                    .command(Command::ApproveWorkspaceRelease {
                        token: preparation.token.clone(),
                        leases: preparation.leases.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(
                    matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
                );
            }
            let query = h
                .backend
                .query(octarium_api::Query::ValidateWorkspaceRelease {
                    token: preparation.token.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(
                matches!(query.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
            );
            if approved {
                let commit = h
                    .backend
                    .command(Command::CommitWorkspaceRelease {
                        token: preparation.token.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(
                    matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
                );
            }
            assert!(
                !h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].committed
            );
            assert!(
                h.worker
                    .state
                    .services
                    .runtime
                    .test_runtime()
                    .lock()
                    .unwrap()
                    .stop_calls
                    .is_empty()
            );
            let cancel = h
                .backend
                .command(Command::CancelWorkspaceRelease {
                    token: preparation.token.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(
                cancel.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
            assert!(
                !h.worker
                    .state
                    .lifecycle
                    .workspace_releases
                    .contains_key(&preparation.token.sequence)
            );
            assert!(
                registry
                    .snapshot()
                    .workspaces
                    .iter()
                    .any(|row| row.id == original.id)
            );
        }
    }
}

#[test]
fn registry_admission_held_real_registry_refuses_original_commit_without_stop() {
    let mut h = harness();
    open_and_attach(&mut h, "registry-held-live");
    let preparation = super::exact_preparation(&mut h);
    super::exact_approve(&mut h, &preparation);
    let registry = h.worker.state.services.registry.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        registry.hold_state_for_test(ready_tx, release_rx, Duration::from_secs(2))
    });
    ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    assert!(!h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].committed);
    drop(release_tx);
    thread.join().unwrap();
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
}

#[test]
fn workspace_preparation_retains_original_owned_opening_transition_and_membership() {
    let mut h = harness();
    let first = open_and_attach(&mut h, "witness-first");
    let second = open_and_attach(&mut h, "witness-second");
    let dormant = h.session_key("witness-dormant");
    h.worker.open_session(dormant.clone()).unwrap();
    let before: Vec<_> = [&first, &second, &dormant]
        .into_iter()
        .map(|key| {
            (
                key.clone(),
                h.worker.state.sessions.opening.open_epochs[&key.session],
                h.worker.state.services.runtime.lease(&key.session),
            )
        })
        .collect();
    let preparation = super::exact_preparation(&mut h);
    assert_eq!(preparation.openings.len(), 3);
    for (key, epoch, lease) in before {
        let matches: Vec<_> = preparation
            .openings
            .iter()
            .filter(|opening| opening.session == key)
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "each original member has exactly one receipt"
        );
        let opening = matches[0];
        assert_eq!(opening.before, Some(epoch));
        assert_eq!(opening.lease, lease);
        assert_eq!(
            opening.after,
            Some(h.worker.state.sessions.opening.open_epochs[&key.session])
        );
        assert_ne!(opening.before, opening.after);
    }
    let original = preparation.openings.clone();
    let original_registry = preparation.registry.clone();
    for _ in 0..2 {
        let request = h
            .backend
            .query(octarium_api::Query::ValidateWorkspaceRelease {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(octarium_api::QueryResult::ReleaseValidated(validated))) =
            request.try_poll().unwrap()
        else {
            panic!("original preparation remains valid");
        };
        assert_eq!(validated.openings, original);
        assert_eq!(validated.registry, original_registry);
    }
    let extra = h.session_key("witness-unrelated-later-opening");
    assert_eq!(
        h.worker.open_session(extra.clone()).unwrap_err().code,
        ErrorCode::Busy
    );
    assert_eq!(
        h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].openings, original,
        "a refused later opening cannot rewrite the original receipt"
    );
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        cancel.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    h.worker.open_session(extra).unwrap();
    let request = h
        .backend
        .query(octarium_api::Query::ValidateWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::NotFound)
    );
    let fresh = super::exact_preparation(&mut h);
    assert_ne!(fresh.token, preparation.token);
    assert_eq!(fresh.openings.len(), 4);
    assert_eq!(preparation.openings, original);
}

pub(super) struct HeldPoll {
    release: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for HeldPoll {
    fn drop(&mut self) {
        // Sender drop also unblocks the worker if an assertion unwinds.
        drop(self.release.take());
        if let Some(thread) = self.thread.take() {
            let result = thread.join();
            if !std::thread::panicking() {
                result.expect("actual runtime poll worker joined");
            }
        }
    }
}

pub(super) fn hold_poll(h: &mut Harness) -> HeldPoll {
    h.drain_runtime();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    h.trace.lock().unwrap().poll_barrier = Some((entered_tx, release_rx));
    if h.jobs.lock().unwrap().is_empty() {
        assert!(h.worker.state.services.runtime.request_poll());
    }
    let job = {
        let mut jobs = h.jobs.lock().unwrap();
        assert_eq!(jobs.len(), 1, "only the actual runtime poll is queued");
        jobs.pop_front().unwrap()
    };
    let held = HeldPoll {
        release: Some(release_tx),
        thread: Some(std::thread::spawn(job)),
    };
    entered_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("real poll entered while holding the runtime mutex");
    held
}

fn synchronous_prepare(h: &Harness, key: &SessionKey, kind: &str) -> Command {
    match kind {
        "close" => Command::PrepareSessionClose {
            session: key.clone(),
        },
        "observed" => Command::PrepareSessionCloseAt {
            session: key.clone(),
            incarnation: h.worker.state.sessions.opening.open_epochs[&key.session],
            lease: h.worker.state.services.runtime.lease(&key.session),
        },
        "workspace" => Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        },
        _ => unreachable!(),
    }
}

#[test]
fn synchronous_prepare_preserves_starting_busy_and_poison_without_effects() {
    for kind in ["close", "observed", "workspace"] {
        for reason in ["starting", "poll", "poison"] {
            let mut h = harness();
            let key = if reason == "starting" {
                let key = h.session_key("synchronous-starting");
                h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
                h.worker.open_session(key.clone()).unwrap();
                key
            } else {
                open_and_attach(&mut h, "synchronous-runtime")
            };
            let prompt = if reason == "starting" {
                Some(admit_test_prompt(&mut h, &key, "unsent original payload"))
            } else {
                None
            };
            if reason == "starting" {
                // Run the real factory, but do not adopt its completion. The
                // physical runtime is occupied and has no admitted lease yet.
                h.run_jobs();
                assert!(h.worker.state.services.runtime.is_starting(&key.session));
                assert!(
                    h.worker
                        .state
                        .services
                        .runtime
                        .lease(&key.session)
                        .is_none()
                );
                assert!(
                    h.worker
                        .state
                        .services
                        .runtime
                        .test_runtime()
                        .lock()
                        .unwrap()
                        .running
                        .contains_key(&key.session)
                );
            }
            let poll = (reason == "poll").then(|| hold_poll(&mut h));
            if reason == "poison" {
                h.drain_runtime();
                let runtime = h.worker.state.services.runtime.test_runtime();
                assert!(
                    std::thread::spawn(move || {
                        let _guard = runtime.lock().unwrap();
                        panic!("controlled synchronous capture mutex poison");
                    })
                    .join()
                    .is_err()
                );
            }
            let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
            let sequence = h.worker.state.lifecycle.next_preparation;
            let request = h
                .backend
                .command(synchronous_prepare(&h, &key, kind))
                .unwrap();
            let original = request.id().clone();
            h.worker.inner.run_once();
            let expected = match reason {
                "starting" => ErrorCode::Starting,
                "poll" => ErrorCode::Busy,
                "poison" => ErrorCode::WorkerFailed,
                _ => unreachable!(),
            };
            assert!(matches!(request.try_poll().unwrap(),
                RequestPoll::Ready(Err(error)) if error.code == expected));
            assert_eq!(request.id(), &original);
            assert_eq!(h.worker.state.lifecycle.next_preparation, sequence);
            assert_eq!(
                h.worker.state.sessions.opening.open_epochs[&key.session],
                epoch
            );
            assert!(h.worker.state.lifecycle.session_closes.is_empty());
            assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
            assert!(h.worker.state.sessions.contains(&key.session));
            if let Some(prompt) = &prompt {
                assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
                assert_eq!(h.command_count("prompt"), 0);
            }
            drop(poll); // Release/join the genuine original poll, including unwind.
            assert!(matches!(request.try_poll().unwrap(),
                RequestPoll::Ready(Err(error)) if error.code == expected));
        }
    }
}

#[test]
fn mixed_workspace_starting_member_refuses_before_any_preparation_effect() {
    let mut h = harness();
    let attached = open_and_attach(&mut h, "mixed-attached");
    let dormant = h.session_key("mixed-dormant");
    h.worker.open_session(dormant.clone()).unwrap();
    // Complete real setup before introducing the starting owner. The helper
    // delivered its first prompt and settled attached settings; keep that trace.
    h.drain_runtime();
    assert!(!h.worker.has_opening_work());
    assert!(!h.settings_snapshot(&attached).pending);
    let attached_lease = h
        .worker
        .state
        .services
        .runtime
        .lease(&attached.session)
        .unwrap();
    let (setup_version, setup_lease) = h
        .worker
        .state
        .services
        .runtime
        .delivered_prompt(&attached.session)
        .unwrap();
    assert!(setup_version > 0);
    assert_eq!(setup_lease, attached_lease);
    assert!(
        h.worker
            .state
            .services
            .runtime
            .deferred_prompt(&attached.session)
            .is_none()
    );
    let setup_commands = h.trace.lock().unwrap().commands.clone();
    let setup_prompts: Vec<_> = setup_commands
        .iter()
        .filter(|(_, _, command)| command["type"] == "prompt")
        .collect();
    assert_eq!(
        setup_prompts.len(),
        1,
        "actual attached setup send: {setup_commands:?}"
    );
    let (setup_session, setup_request, setup_payload) = setup_prompts[0];
    assert_eq!(setup_session, &attached.session);
    assert!(!setup_request.is_empty());
    assert_eq!(
        setup_commands
            .iter()
            .filter(|(_, request, _)| request == setup_request)
            .count(),
        1
    );
    assert_eq!(
        setup_payload,
        &serde_json::json!({"type":"prompt", "message":"first prompt"})
    );
    let setup_starts = h.trace.lock().unwrap().start_calls;
    assert_eq!(setup_starts, 1);

    let starting = h.session_key("mixed-starting");
    h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
    h.worker.open_session(starting.clone()).unwrap();
    assert!(!h.worker.has_opening_work());
    assert_eq!(h.trace.lock().unwrap().commands, setup_commands);
    let prompt = admit_test_prompt(&mut h, &starting, "mixed unsent payload");
    let prompt_id = prompt.id().clone();
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        h.worker.pending_prompt_outcome(&prompt_id),
        Some(octarium_api::requests::RetainedOutcome::Pending(
            octarium_api::requests::RequestPhase::Executing
        ))
    ));
    let unsent = h
        .worker
        .state
        .services
        .runtime
        .deferred_prompt(&starting.session)
        .unwrap();
    assert_eq!(unsent.text, "mixed unsent payload");
    assert!(unsent.images.is_empty());
    assert_eq!(
        (unsent.queue, unsent.mode),
        crate::backend::session::composer_for(octarium_api::commands::PromptMode::Prompt)
    );
    assert!(unsent.version > 0);
    assert!(unsent.request_id.is_none());
    let owner = h
        .worker
        .state
        .sessions
        .prompts
        .get(&starting.session)
        .unwrap() as *const _;
    let start_attempt = h
        .worker
        .state
        .services
        .runtime
        .start_attempt(&starting.session)
        .cloned()
        .unwrap();
    assert!(start_attempt.terminal.is_none());
    assert!(start_attempt.worker_token.is_some());
    assert_eq!(
        start_attempt.worker_token,
        h.worker
            .state
            .services
            .runtime
            .start_reservation(&starting.session)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .is_starting(&starting.session)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&starting.session)
            .is_none()
    );
    assert_eq!(
        h.trace.lock().unwrap().commands,
        setup_commands,
        "admission cannot send a new prompt"
    );
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .all(
                |(session, _, command)| session != &starting.session || command["type"] != "prompt"
            )
    );
    // Establish genuine physical occupancy before measuring preparation. Leave
    // the original completion unadopted, retaining its original token and owner.
    h.run_jobs();
    assert!(
        h.worker
            .state
            .services
            .runtime
            .is_starting(&starting.session)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&starting.session)
            .is_none()
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .running
            .contains_key(&starting.session)
    );
    let epochs = h.worker.state.sessions.opening.open_epochs.clone();
    let sequence = h.worker.state.lifecycle.next_preparation;
    let members = h
        .worker
        .state
        .sessions
        .sessions
        .keys()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(members.len(), 3);
    let captures: Vec<_> = [&attached, &dormant, &starting]
        .into_iter()
        .map(|key| {
            (
                key.clone(),
                h.worker
                    .state
                    .services
                    .runtime
                    .release_capture(&key.session),
                h.worker.state.services.runtime.lease(&key.session),
            )
        })
        .collect();
    assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    let runtime = h.worker.state.services.runtime.test_runtime();
    let (starts, stops, running) = {
        let runtime = runtime.lock().unwrap();
        (
            runtime.start_calls,
            runtime.stop_calls.clone(),
            runtime.running.clone(),
        )
    };
    assert_eq!(starts, setup_starts + 1);
    assert!(stops.is_empty());
    let jobs = h.jobs.lock().unwrap().len();
    // Measure command admission/execution with no pump or job execution here.
    // run_once still performs admission, command/query and eviction processing.
    let before_commands = h.trace.lock().unwrap().commands.clone();
    let request = h
        .backend
        .command(Command::PrepareWorkspaceRelease {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    let original = request.id().clone();
    assert_ne!(original, prompt_id);
    h.worker.inner.run_once();
    for _ in 0..2 {
        assert_eq!(request.id(), &original);
        let outcome = request.try_poll().unwrap();
        assert!(
            matches!(&outcome, RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting),
            "original preparation: {outcome:?}"
        );
        assert_eq!(prompt.id(), &prompt_id);
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(
            h.worker.pending_prompt_outcome(&prompt_id),
            Some(octarium_api::requests::RetainedOutcome::Pending(
                octarium_api::requests::RequestPhase::Executing
            ))
        ));
    }
    assert_eq!(
        h.trace.lock().unwrap().commands,
        before_commands,
        "preparation must preserve every historical command without any new suffix"
    );
    assert_eq!(before_commands, setup_commands);
    assert_eq!(
        h.worker
            .state
            .sessions
            .prompts
            .get(&starting.session)
            .map(|slot| slot as *const _),
        Some(owner)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .deferred_prompt(&starting.session),
        Some(unsent.clone())
    );
    assert_eq!(
        h.worker.preparation_prompt_version(&starting.session),
        Some(unsent.version)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .start_attempt(&starting.session),
        Some(&start_attempt)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .is_starting(&starting.session)
    );
    assert_eq!(h.jobs.lock().unwrap().len(), jobs);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert_eq!(
        h.worker
            .state
            .sessions
            .sessions
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<_>>(),
        members
    );
    for (key, capture, lease) in captures {
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .release_capture(&key.session),
            capture
        );
        assert_eq!(h.worker.state.services.runtime.lease(&key.session), lease);
    }
    let after_runtime = {
        let runtime = runtime.lock().unwrap();
        (
            runtime.start_calls,
            runtime.stop_calls.clone(),
            runtime.running.clone(),
        )
    };
    assert_eq!(after_runtime, (starts, stops, running));
    assert_eq!(h.worker.state.lifecycle.next_preparation, sequence);
    assert_eq!(h.worker.state.sessions.opening.open_epochs, epochs);
    assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    for key in [&attached, &dormant, &starting] {
        assert!(h.worker.state.sessions.contains(&key.session));
    }
    assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), setup_prompts.len());
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .all(
                |(session, _, command)| session != &starting.session || command["type"] != "prompt"
            )
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .is_empty()
    );
}

#[test]
fn held_real_poll_preparation_preserves_opening_editor_and_original_outcome() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "prepare-held-poll");
        editor_arrival(&mut h, &key, "retained during poll contention");
        let before = public_snapshot(&mut h, &key);
        let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
        let held = hold_poll(&mut h);
        let prepare = h
            .backend
            .command(if workspace {
                Command::PrepareWorkspaceRelease {
                    workspace: h.workspace.clone(),
                }
            } else {
                Command::PrepareSessionCloseAt {
                    session: key.clone(),
                    incarnation: epoch,
                    lease: h.worker.state.services.runtime.lease(&key.session),
                }
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Err(error)) = prepare.try_poll().unwrap() else {
            panic!("original preparation must refuse actual poll contention");
        };
        assert_eq!(error.code, ErrorCode::Busy);
        assert_eq!(
            h.worker.state.sessions.opening.open_epochs[&key.session],
            epoch
        );
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
        assert_eq!(
            h.worker.state.interaction.editor_text.sequence(),
            before.editor_text.as_ref().unwrap().version.get()
        );
        drop(held);
        assert_eq!(
            public_snapshot(&mut h, &key).editor_text,
            before.editor_text
        );
        let runtime = h.worker.state.services.runtime.test_runtime();
        assert!(runtime.lock().unwrap().stop_calls.is_empty());
        assert!(matches!(
            prepare.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy
        ));
    }
}

#[test]
fn failed_preflight_preserves_unsent_prompt_then_explicit_prepare_has_valid_proof() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = h.session_key("prepare-unsent");
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
        h.worker.open_session(key.clone()).unwrap();
        let prompt = admit_test_prompt(&mut h, &key, "original pending text");
        let unsent = h
            .worker
            .state
            .services
            .runtime
            .deferred_prompt(&key.session)
            .unwrap();
        assert_eq!(unsent.text, "original pending text");
        let capture = h
            .worker
            .state
            .services
            .runtime
            .release_capture(&key.session)
            .unwrap();
        assert!(
            h.worker.state.services.runtime.is_starting(&key.session),
            "actual start worker is pending"
        );
        let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let command = if workspace {
            Command::PrepareWorkspaceRelease {
                workspace: h.workspace.clone(),
            }
        } else {
            Command::PrepareSessionCloseAt {
                session: key.clone(),
                incarnation: epoch,
                lease: None,
            }
        };
        let failed = h.backend.command(command.clone()).unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            failed.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting
        ));
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        assert!(h.worker.state.sessions.prompts.contains_key(&key.session));
        assert_eq!(
            h.worker.state.sessions.opening.open_epochs[&key.session],
            epoch
        );
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
        drop(held);
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .release_capture(&key.session)
                .unwrap(),
            capture
        );

        // Complete the real factory once, without adopting its result. Unlike
        // a merely queued start, this physical runtime cannot be captured yet.
        h.run_jobs();
        assert!(h.worker.state.services.runtime.is_starting(&key.session));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .lease(&key.session)
                .is_none()
        );
        assert!(runtime.lock().unwrap().running.contains_key(&key.session));
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        let occupied_capture = h
            .worker
            .state
            .services
            .runtime
            .release_capture(&key.session);
        assert!(matches!(&occupied_capture, Err(error) if error.code == ErrorCode::Starting));
        // A distinct request still refuses Starting without consuming payload.
        let unlocked = h.backend.command(command.clone()).unwrap();
        assert_ne!(unlocked.id(), failed.id());
        h.worker.inner.run_once();
        assert!(matches!(
            unlocked.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting
        ));
        assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.command_count("prompt"), 0);
        assert_eq!(
            h.worker.state.sessions.opening.open_epochs[&key.session],
            epoch
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .release_capture(&key.session),
            occupied_capture
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .deferred_prompt(&key.session),
            Some(unsent.clone())
        );
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
        assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
        // Adopt that same original completion. Hold only the real transport
        // mutex during one pump: attachment can advance, but try_lock cannot
        // accept the authorized prompt. Unanswered get_state is not a barrier;
        // its bootstrap admission may itself return Busy under this contention.
        let held = runtime.lock().unwrap();
        h.worker.inner.pump();
        drop(held);
        // No pump/drain or job execution may intervene before fresh preparation.
        assert!(!h.worker.state.services.runtime.is_starting(&key.session));
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        let started = h
            .worker
            .state
            .services
            .runtime
            .lease(&key.session)
            .expect("original actual start attached its lease");
        assert_eq!(started.session, key);
        let pending = prompt.try_poll().unwrap();
        assert!(
            matches!(pending, RequestPoll::Pending),
            "original prompt after attachment: {pending:?}"
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .deferred_prompt(&key.session),
            Some(unsent.clone())
        );
        assert_eq!(
            h.worker.preparation_prompt_version(&key.session),
            Some(unsent.version)
        );
        assert_eq!(h.command_count("prompt"), 0);
        let current_epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
        assert_ne!(
            current_epoch, epoch,
            "attachment invalidates the old opening epoch"
        );

        // A separate explicit request after proved no-effect refusal. The
        // original failed completion is never replayed or revived.
        if !workspace {
            // Old epoch wins StaleRevision precedence. Current epoch plus old
            // observed absence separately isolates StaleGeneration refusal.
            for (stale_command, expected) in [
                (command.clone(), ErrorCode::StaleRevision),
                (
                    Command::PrepareSessionCloseAt {
                        session: key.clone(),
                        incarnation: current_epoch,
                        lease: None,
                    },
                    ErrorCode::StaleGeneration,
                ),
            ] {
                let stale = h.backend.command(stale_command).unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    stale.try_poll().unwrap(),
                    RequestPoll::Ready(Err(error)) if error.code == expected
                ));
                assert_eq!(
                    h.worker
                        .state
                        .services
                        .runtime
                        .deferred_prompt(&key.session),
                    Some(unsent.clone())
                );
                assert!(h.worker.state.lifecycle.session_closes.is_empty());
                assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
            }
            assert!(matches!(prompt.try_poll().unwrap(), RequestPoll::Pending));
            assert!(h.worker.state.lifecycle.session_closes.is_empty());
            assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
        }
        let fresh = if workspace {
            command
        } else {
            Command::PrepareSessionCloseAt {
                session: key.clone(),
                incarnation: current_epoch,
                lease: Some(started.clone()),
            }
        };
        let prepare = h.backend.command(fresh).unwrap();
        assert_ne!(prepare.id(), failed.id());
        assert_ne!(prepare.id(), unlocked.id());
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(result)) = prepare.try_poll().unwrap() else {
            panic!("new explicit preparation");
        };
        assert!(matches!(
            prompt.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected
        ));
        let token = match result {
            CommandResult::SessionClosePrepared { token, .. } => {
                h.worker
                    .validate_release_capture(
                        &h.worker.state.lifecycle.session_closes[&token.sequence].capture,
                    )
                    .unwrap();
                token
            }
            CommandResult::Prepared(preparation) => {
                h.worker
                    .validate_workspace_capture(preparation.token.sequence)
                    .unwrap();
                preparation.token
            }
            _ => panic!("expected preparation"),
        };
        let cancel = h
            .backend
            .command(if workspace {
                Command::CancelWorkspaceRelease { token }
            } else {
                Command::CancelSessionClose { token }
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            cancel.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), 0);
        assert!(matches!(
            failed.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting
        ));
        assert!(matches!(
            unlocked.try_poll().unwrap(),
            RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting
        ));
        assert!(
            matches!(prompt.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .deferred_prompt(&key.session)
                .is_none()
        );
        assert_eq!(
            h.worker.state.services.runtime.lease(&key.session),
            Some(started)
        );
        assert_eq!(h.trace.lock().unwrap().start_calls, 1);
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls
                .is_empty()
        );
    }
}

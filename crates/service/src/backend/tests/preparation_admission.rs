use std::time::Instant;

use octarium_api::{
    CommandResult, SessionKey,
    requests::{PREPARATION_ADMISSION_BUDGET, RequestPhase},
};

use super::{preparation::hold_poll, *};
use crate::OUTCOME_CAPACITY;

fn bounded(h: &Harness, key: &SessionKey, workspace: bool, deadline: Instant) -> Command {
    if workspace {
        Command::PrepareWorkspaceReleaseBy {
            workspace: h.workspace.clone(),
            admission_deadline: deadline,
        }
    } else {
        Command::PrepareSessionCloseAtBy {
            session: key.clone(),
            incarnation: h.worker.state.sessions.opening.open_epochs[&key.session],
            lease: h.worker.state.services.runtime.lease(&key.session),
            admission_deadline: deadline,
        }
    }
}

#[test]
fn close_commit_waits_for_original_runtime_capture_without_refusal_or_replay() {
    for attached in [false, true] {
        for outcome in ["ready", "cancel", "stale"] {
            let mut h = harness();
            let poll_owner = open_and_attach(&mut h, "close-commit-poll-owner");
            let key = if attached {
                poll_owner
            } else {
                let key = h.session_key("close-commit-dormant");
                h.worker.open_session(key.clone()).unwrap();
                key
            };
            h.drain_runtime();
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
                panic!("original preparation must succeed before contention");
            };
            let held = hold_poll(&mut h);
            let commit = h
                .backend
                .command(Command::CommitSessionClose {
                    token: token.clone(),
                })
                .unwrap();
            let original = commit.id().clone();
            h.worker.inner.run_once();
            assert!(
                matches!(commit.try_poll().unwrap(), RequestPoll::Pending),
                "an idle close must wait for its original capture, not refuse Busy"
            );
            assert_eq!(
                h.backend.inner.command_completions.lock().unwrap()[&original]
                    .phase()
                    .unwrap(),
                RequestPhase::Queued
            );
            assert!(
                h.worker
                    .state
                    .lifecycle
                    .session_closes
                    .contains_key(&token.sequence)
            );
            let duplicate = if attached && outcome == "ready" {
                let duplicate = h
                    .backend
                    .command(Command::CommitSessionClose {
                        token: token.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    duplicate.try_poll().unwrap(),
                    RequestPoll::Pending
                ));
                Some(duplicate)
            } else {
                None
            };
            if outcome == "cancel" {
                assert_eq!(
                    h.backend.cancel(&original).unwrap(),
                    Cancellation::CancelledBeforeExecution
                );
            } else if outcome == "stale" {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .conversation_mut();
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(6));
            h.worker.inner.run_once();
            h.drain_runtime();
            h.worker.inner.pump();
            assert_eq!(commit.id(), &original);
            if let Some(duplicate) = duplicate {
                assert!(matches!(
                    duplicate.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::Released { .. }))
                ));
            }
            match outcome {
                "ready" => {
                    assert!(matches!(
                        commit.try_poll().unwrap(),
                        RequestPoll::Ready(Ok(_))
                    ));
                    assert!(!h.worker.state.sessions.contains(&key.session));
                }
                "cancel" | "stale" => {
                    let code = if outcome == "cancel" {
                        ErrorCode::Cancelled
                    } else {
                        ErrorCode::StaleRevision
                    };
                    assert!(
                        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == code)
                    );
                    assert!(h.worker.state.sessions.contains(&key.session));
                    assert!(
                        h.worker
                            .state
                            .lifecycle
                            .session_closes
                            .contains_key(&token.sequence)
                    );
                }
                _ => unreachable!(),
            }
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
            assert_eq!(stops.len(), usize::from(attached && outcome == "ready"));
            assert!(
                h.backend.inner.command_started.lock().unwrap().is_empty(),
                "preparation/cancel/refusal terminal custody released"
            );
        }
    }
}

fn no_effects(h: &Harness, key: &SessionKey, epoch: u64, sequence: u64) {
    assert_eq!(
        h.worker.state.sessions.opening.open_epochs[&key.session],
        epoch
    );
    assert_eq!(h.worker.state.lifecycle.next_preparation, sequence);
    assert!(h.worker.state.lifecycle.session_closes.is_empty());
    assert!(h.worker.state.lifecycle.workspace_releases.is_empty());
}

#[test]
fn contended_close_commit_expires_without_stopping_and_late_unlock_cannot_revive_it() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "close-commit-expiry");
    h.drain_runtime();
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
        panic!("close token");
    };
    let held = hold_poll(&mut h);
    let commit = h
        .backend
        .command(Command::CommitSessionClose {
            token: token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    h.worker
        .inner
        .advance_preparation_admission(Instant::now() + PREPARATION_ADMISSION_BUDGET);
    assert!(
        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    drop(held);
    h.worker.inner.pump();
    assert!(
        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert!(
        h.worker
            .state
            .lifecycle
            .session_closes
            .contains_key(&token.sequence)
    );
    assert!(h.worker.state.sessions.contains(&key.session));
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
fn repeated_expired_close_commits_cancel_original_preparations_without_growth_or_stop() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "close-expiry-cleanup");
    h.drain_runtime();
    let lease = h.worker.state.services.runtime.lease(&key.session);
    let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
    for _ in 0..4 {
        assert!(h.worker.state.lifecycle.session_closes.is_empty());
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
            panic!("original close token")
        };
        let held = hold_poll(&mut h);
        let commit = h
            .backend
            .command(Command::CommitSessionClose {
                token: token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
        h.worker
            .inner
            .advance_preparation_admission(Instant::now() + PREPARATION_ADMISSION_BUDGET);
        let RequestPoll::Ready(Err(error)) = commit.try_poll().unwrap() else {
            panic!("original commit must expire before execution")
        };
        assert_eq!(error.code, ErrorCode::DeadlineExceeded);
        assert_eq!(error.detail, "preparation admission deadline exceeded");
        assert!(
            error.resource.is_none(),
            "client definite-refusal provenance"
        );
        assert_eq!(h.worker.state.lifecycle.session_closes.len(), 1);
        assert!(
            h.worker
                .state
                .lifecycle
                .session_closes
                .contains_key(&token.sequence)
        );
        drop(held);
        h.worker.inner.pump();
        assert!(
            matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(e))
            if e.code == ErrorCode::DeadlineExceeded)
        );
        // The client cleanup state sends this exact original token, never a
        // second commit or a token looked up through replacement authority.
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
        assert!(
            h.worker.state.lifecycle.session_closes.is_empty(),
            "no preparation-count growth"
        );
        assert!(h.worker.state.sessions.contains(&key.session));
        assert_eq!(h.worker.state.services.runtime.lease(&key.session), lease);
        assert_eq!(
            h.worker.state.sessions.opening.open_epochs[&key.session],
            epoch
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
}

#[test]
fn real_held_poll_keeps_original_queued_and_cancel_wins_without_effects() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-cancel");
        editor_arrival(&mut h, &key, "preserved editor");
        let before = public_snapshot(&mut h, &key);
        let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
        let sequence = h.worker.state.lifecycle.next_preparation;
        let held = hold_poll(&mut h);
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + PREPARATION_ADMISSION_BUDGET,
            ))
            .unwrap();
        let id = request.id().clone();
        h.worker.inner.run_once();
        assert_eq!(
            h.backend.inner.command_completions.lock().unwrap()[&id]
                .phase()
                .unwrap(),
            RequestPhase::Queued
        );
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        no_effects(&h, &key, epoch, sequence);
        assert_eq!(
            h.backend.cancel(&id).unwrap(),
            Cancellation::CancelledBeforeExecution
        );
        h.worker.inner.pump();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
        );
        no_effects(&h, &key, epoch, sequence);
        drop(held); // genuine producer join, including unwind cleanup
        assert_eq!(
            public_snapshot(&mut h, &key).editor_text,
            before.editor_text
        );
    }
}

#[test]
fn real_held_poll_expiry_is_terminal_for_original_request_and_late_ready_cannot_revive_it() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-expiry");
        let epoch = h.worker.state.sessions.opening.open_epochs[&key.session];
        let held = hold_poll(&mut h);
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + Duration::from_millis(20),
            ))
            .unwrap();
        h.worker.inner.run_once();
        std::thread::sleep(Duration::from_millis(25));
        h.worker.inner.pump();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
        );
        no_effects(&h, &key, epoch, 0);
        drop(held);
        h.worker.inner.pump();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
        );
        no_effects(&h, &key, epoch, 0);
    }
}

#[test]
fn ready_after_real_contention_applies_original_draft_once_without_ui_frame_or_busy_replay() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-ready");
        let held = hold_poll(&mut h);
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + PREPARATION_ADMISSION_BUDGET,
            ))
            .unwrap();
        let id = request.id().clone();
        h.worker.inner.run_once();
        for _ in 0..10 {
            assert_eq!(h.worker.inner.run_once(), 0);
        }
        assert_eq!(request.id(), &id);
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        drop(held);
        std::thread::sleep(Duration::from_millis(6));
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(result)) = request.try_poll().unwrap() else {
            panic!("original queued request must prepare after actual producer join")
        };
        let token = match result {
            CommandResult::SessionClosePrepared { token, .. } => token,
            CommandResult::Prepared(preparation) => preparation.token,
            _ => panic!("unexpected preparation"),
        };
        assert_eq!(token.sequence, 1);
        for _ in 0..10 {
            h.worker.inner.run_once();
        }
        assert_eq!(h.worker.state.lifecycle.next_preparation, 1);
        assert_eq!(
            h.worker.state.lifecycle.session_closes.len()
                + h.worker.state.lifecycle.workspace_releases.len(),
            1
        );
        assert_eq!(
            h.backend.cancel(&id).unwrap(),
            Cancellation::AlreadyCompleted
        );
    }
}

#[test]
fn first_logical_witness_refuses_changed_opening_and_workspace_membership_without_recapture() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-witness");
        let held = hold_poll(&mut h);
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + PREPARATION_ADMISSION_BUDGET,
            ))
            .unwrap();
        h.worker.inner.run_once();
        if workspace {
            let added = h
                .backend
                .command(Command::CreateSession {
                    workspace: h.workspace.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(
                added.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
        } else {
            // Exercise the real opening invalidator; ordinary OpenSession on
            // an already retained session intentionally reuses its incarnation.
            h.worker.inner.invalidate_workspace_opening(&key.workspace);
        }
        std::thread::sleep(Duration::from_millis(6));
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
        );
        assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
        drop(held);
    }
}

#[test]
fn first_witness_refuses_actual_resource_removal_and_replacement() {
    for workspace in [false, true] {
        for replace in [false, true] {
            let mut h = harness();
            let key = open_and_attach(&mut h, "admission-replacement");
            let held = hold_poll(&mut h);
            let request = h
                .backend
                .command(bounded(
                    &h,
                    &key,
                    workspace,
                    Instant::now() + PREPARATION_ADMISSION_BUDGET,
                ))
                .unwrap();
            h.worker.inner.run_once();
            h.worker.inner.remove_session(&key.session).unwrap();
            if replace {
                h.worker.inner.open_session(key.clone()).unwrap();
            }
            std::thread::sleep(Duration::from_millis(6));
            h.worker.inner.run_once();
            assert!(
                matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if matches!(error.code, ErrorCode::NotOpen | ErrorCode::StaleRevision))
            );
            assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
            drop(held);
        }
    }
}

#[test]
fn poison_starting_and_observed_generation_refuse_without_parking_or_effects() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-poison");
        h.drain_runtime();
        let runtime = h.worker.state.services.runtime.test_runtime();
        assert!(
            std::thread::spawn(move || {
                let _guard = runtime.lock().unwrap();
                panic!("controlled actual runtime mutex poison");
            })
            .join()
            .is_err()
        );
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + PREPARATION_ADMISSION_BUDGET,
            ))
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::WorkerFailed)
        );
        assert_eq!(h.worker.state.lifecycle.next_preparation, 0);

        let mut h = harness();
        let key = h.session_key("admission-starting");
        h.worker.state.services.offline_reader = Arc::new(|_| Ok(local_catalog("a")));
        h.worker.open_session(key.clone()).unwrap();
        let original = admit_test_prompt(&mut h, &key, "unsent original");
        h.run_jobs(); // Real factory completed, original completion not adopted.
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
        let request = h
            .backend
            .command(bounded(
                &h,
                &key,
                workspace,
                Instant::now() + PREPARATION_ADMISSION_BUDGET,
            ))
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Starting)
        );
        assert!(matches!(original.try_poll().unwrap(), RequestPoll::Pending));
        assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
    }
    let mut h = harness();
    let key = open_and_attach(&mut h, "admission-generation");
    let mut lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    lease.generation += 1;
    let request = h
        .backend
        .command(Command::PrepareSessionCloseAtBy {
            session: key.clone(),
            incarnation: h.worker.state.sessions.opening.open_epochs[&key.session],
            lease: Some(lease),
            admission_deadline: Instant::now() + PREPARATION_ADMISSION_BUDGET,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleGeneration)
    );
    assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
}

#[test]
fn parked_pool_and_channel_have_separate_bounded_capacity_and_cancellation_releases_pool() {
    for workspace in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "admission-capacity");
        let held = hold_poll(&mut h);
        let command = bounded(
            &h,
            &key,
            workspace,
            Instant::now() + PREPARATION_ADMISSION_BUDGET,
        );
        let requests: Vec<_> = (0..REQUEST_CAPACITY)
            .map(|_| h.backend.command(command.clone()).unwrap())
            .collect();
        assert!(
            matches!(h.backend.command(command.clone()), Err(error) if error.code == ErrorCode::QueueFull)
        );
        h.worker.inner.run_once();
        assert!(
            requests
                .iter()
                .all(|r| matches!(r.try_poll().unwrap(), RequestPoll::Pending))
        );
        let refused = h.backend.command(command.clone()).unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(refused.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy && error.detail.contains("parked preparation capacity"))
        );
        for request in &requests {
            assert_eq!(
                h.backend.cancel(request.id()).unwrap(),
                Cancellation::CancelledBeforeExecution
            );
        }
        h.worker.inner.run_once();
        let next = h.backend.command(command).unwrap();
        h.worker.inner.run_once();
        assert!(matches!(next.try_poll().unwrap(), RequestPoll::Pending));
        h.backend.cancel(next.id()).unwrap();
        h.worker.inner.run_once();
        assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
        drop(held);
    }
}

#[test]
fn distant_deadline_is_clamped_to_new_backend_budget_and_probe_is_not_tight_spin() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "admission-clamp");
    let held = hold_poll(&mut h);
    let request = h
        .backend
        .command(bounded(
            &h,
            &key,
            true,
            Instant::now() + Duration::from_secs(60),
        ))
        .unwrap();
    let started = Instant::now();
    h.worker.inner.run_once();
    while started.elapsed() < PREPARATION_ADMISSION_BUDGET + Duration::from_millis(20) {
        h.worker.inner.run_once();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert_eq!(h.worker.state.lifecycle.next_preparation, 0);
    drop(held);
}

#[test]
fn unrelated_session_admission_does_not_invalidate_parked_session_witness() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "admission-unrelated");
    let held = hold_poll(&mut h);
    let request = h
        .backend
        .command(bounded(
            &h,
            &key,
            false,
            Instant::now() + PREPARATION_ADMISSION_BUDGET,
        ))
        .unwrap();
    h.worker.inner.run_once();
    let unrelated = h
        .backend
        .command(Command::CreateSession {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(CommandResult::SessionCreated(unrelated))) =
        unrelated.try_poll().unwrap()
    else {
        panic!("actual unrelated resource must be retained")
    };
    h.worker
        .state
        .services
        .registry
        .assign_session(&h.workspace.workspace, unrelated.session)
        .unwrap();
    drop(held);
    std::thread::sleep(Duration::from_millis(6));
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { session, .. })) if session == key)
    );
    assert_eq!(h.worker.state.lifecycle.next_preparation, 1);
}

#[test]
fn original_preparation_completion_eviction_preserves_other_subsystem_ids_and_observer_result() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "admission-retention");
    let legacy = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let request = h
        .backend
        .command(bounded(
            &h,
            &key,
            false,
            Instant::now() + PREPARATION_ADMISSION_BUDGET,
        ))
        .unwrap();
    assert_eq!(
        h.backend.cancel(request.id()).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    h.worker.inner.run_once();
    assert!(
        h.backend
            .inner
            .command_completions
            .lock()
            .unwrap()
            .contains_key(request.id())
    );
    for _ in 0..OUTCOME_CAPACITY {
        let query = h.backend.query(Query::Registry).unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            query.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
    let completions = h.backend.inner.command_completions.lock().unwrap();
    assert!(!completions.contains_key(request.id()));
    assert!(
        completions.contains_key(legacy.id()),
        "other subsystem retention remains unchanged"
    );
    drop(completions);
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
    );
    let expired = h
        .backend
        .query(Query::RequestOutcome {
            request: request.id().clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        expired.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Expired
        )))
    ));
}

#[test]
fn close_admission_retries_transient_registry_contention_instead_of_refusing_busy() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "registry-contention");
    let request = h
        .backend
        .command(bounded(
            &h,
            &key,
            false,
            Instant::now() + PREPARATION_ADMISSION_BUDGET,
        ))
        .unwrap();

    // Contend the workspace registry mutex across initial admission.
    let registry = h.worker.state.services.registry.clone();
    let guard = registry.test_lock_registry();
    h.worker.inner.run_once();
    assert!(
        matches!(request.try_poll().unwrap(), RequestPoll::Pending),
        "transient registry contention must park and retry instead of refusing Busy"
    );

    // Release and confirm the close preparation succeeds on the next probe.
    drop(guard);
    std::thread::sleep(Duration::from_millis(6));
    h.worker.inner.run_once();
    assert!(
        matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { session, .. }))
                if session == key
        ),
        "close preparation must succeed once registry contention clears"
    );

    // Also verify re-probing contention after initial capture does not refuse Busy.
    let mut h = harness();
    let key = open_and_attach(&mut h, "registry-contention-reprobe");
    let registry = h.worker.state.services.registry.clone();
    let held = hold_poll(&mut h);
    let second = h
        .backend
        .command(bounded(
            &h,
            &key,
            false,
            Instant::now() + PREPARATION_ADMISSION_BUDGET,
        ))
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(second.try_poll().unwrap(), RequestPoll::Pending));
    let guard = registry.test_lock_registry();
    drop(held);
    std::thread::sleep(Duration::from_millis(6));
    h.worker.inner.run_once();
    assert!(
        matches!(second.try_poll().unwrap(), RequestPoll::Pending),
        "registry contention during re-probe must keep retrying instead of refusing Busy"
    );
    drop(guard);
    std::thread::sleep(Duration::from_millis(6));
    h.worker.inner.run_once();
    assert!(matches!(
        second.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { session, .. }))
            if session == key
    ));
}

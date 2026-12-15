use octarium_api::CommandResult;

use super::*;

#[test]
fn exact_release_deadline_failure_survives_silent_worker_late_ack_and_cancel() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "silent-stop");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let release = h
        .backend
        .command(Command::ReleaseSession {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(release.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(
        h.backend.cancel(release.id()).unwrap(),
        Cancellation::TooLate
    );
    h.worker.inner.advance_releases(
        std::time::Instant::now()
            + crate::sessions::service::STOP_TIMEOUT
            + Duration::from_millis(1),
    );
    assert!(
        matches!(release.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(release.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert!(
        matches!(prompt_outcome(&mut h, release.id()), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    let stops = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .stop_calls
        .len();
    assert_eq!(stops, 1);
    h.worker
        .inner
        .advance_releases(std::time::Instant::now() + Duration::from_secs(10));
    h.run_jobs();
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .len(),
        stops
    );
    assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
}

#[test]
fn exact_release_wrong_late_outcome_never_releases_a_real_replacement() {
    for stop_completed in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "replacement-stop");
        let original = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let release = h
            .backend
            .command(Command::ReleaseSession {
                lease: original.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(release.try_poll().unwrap(), RequestPoll::Pending));
        if stop_completed {
            h.run_jobs();
        }
        let runtime = h.worker.state.services.runtime.test_runtime();
        let replacement = runtime
            .lock()
            .unwrap()
            .start(octarium_agent_protocol::AgentLaunchRequest {
                fresh_membership_epoch: None,
                session: key.session.clone(),
                workspace: h.project_root.to_path_buf(),
                storage_root: Some(h.worker.state.services.runtime.session_root().to_path_buf()),
                resume: None,
                selection: RecordedSelection::default(),
            })
            .unwrap()
            .generation;
        assert_ne!(replacement, original.generation);
        h.worker
            .state
            .services
            .runtime
            .attach_started_runtime(&key.session, replacement)
            .unwrap();
        if !stop_completed {
            h.run_jobs();
        }
        h.worker.inner.pump();
        assert!(
            matches!(release.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleGeneration)
        );
        assert!(
            matches!(prompt_outcome(&mut h, release.id()), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::StaleGeneration)
        );
        assert_eq!(h.worker.attached_generation(&key), Some(replacement));
        assert_eq!(
            runtime.lock().unwrap().running.get(&key.session),
            Some(&replacement)
        );
        assert_eq!(
            runtime.lock().unwrap().stop_calls.len(),
            usize::from(stop_completed)
        );
        let query = h
            .backend
            .query(Query::Session {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::QueryResult::Session(snapshot))) if snapshot.generation == Some(replacement))
        );
        let mut latest = None;
        while let octarium_api::events::SubscriptionPoll::Event(event) =
            bootstrap.subscription.try_poll().unwrap()
        {
            match event.value {
                octarium_api::events::BackendEvent::SessionReleased(_) => {
                    panic!("replacement falsely released")
                }
                octarium_api::events::BackendEvent::SessionChanged(snapshot) => {
                    latest = snapshot.generation
                }
                _ => {}
            }
        }
        assert_eq!(latest, Some(replacement));
    }
}

#[test]
fn exact_release_worker_errors_are_retained_and_publish_no_success() {
    for fault in 0..6 {
        let mut h = harness();
        let key = open_and_attach(&mut h, "failed-stop");
        let other = open_and_attach(&mut h, "foreign-stop");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let foreign = h
            .worker
            .state
            .services
            .runtime
            .lease(&other.session)
            .unwrap();
        let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
        let release = h
            .backend
            .command(Command::ReleaseSession {
                lease: lease.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let expected = match fault {
            0 => {
                runtime.lock().unwrap().stop_outcomes.insert(
                    key.session.clone(),
                    RuntimeStopOutcome::Stopped {
                        session_id: foreign.session.session.clone(),
                        generation: foreign.generation,
                        code: None,
                    },
                );
                ErrorCode::UnknownOutcome
            }
            1 => {
                runtime.lock().unwrap().stop_outcomes.insert(
                    key.session.clone(),
                    RuntimeStopOutcome::Stopped {
                        session_id: key.session.clone(),
                        generation: foreign.generation,
                        code: None,
                    },
                );
                ErrorCode::UnknownOutcome
            }
            2 => {
                runtime.lock().unwrap().stop_outcomes.insert(
                    key.session.clone(),
                    RuntimeStopOutcome::TimedOut {
                        session_id: key.session.clone(),
                        generation: lease.generation,
                    },
                );
                ErrorCode::DeadlineExceeded
            }
            3 => {
                runtime.lock().unwrap().running.remove(&key.session);
                ErrorCode::NotRunning
            }
            4 => {
                runtime.lock().unwrap().stop_outcomes.insert(
                    key.session.clone(),
                    RuntimeStopOutcome::Stopped {
                        session_id: key.session.clone(),
                        generation: lease.generation,
                        code: None,
                    },
                );
                ErrorCode::UnknownOutcome
            }
            _ => {
                let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _guard = runtime.lock().unwrap();
                    panic!("poisoned test runtime");
                }));
                assert!(poisoned.is_err());
                ErrorCode::WorkerFailed
            }
        };
        h.run_jobs();
        h.worker.inner.pump();
        assert!(
            matches!(release.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert!(
            matches!(prompt_outcome(&mut h, release.id()), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == expected && error.resource == Some(Box::new(octarium_api::identity::ResourceKey::Session(key.clone()))))
        );
        let mut diagnosed = false;
        while let octarium_api::events::SubscriptionPoll::Event(event) =
            bootstrap.subscription.try_poll().unwrap()
        {
            match event.value {
                octarium_api::events::BackendEvent::SessionReleased(_) => {
                    panic!("failed stop published Released")
                }
                octarium_api::events::BackendEvent::Diagnostic { resource, error } => {
                    assert_eq!(
                        resource,
                        octarium_api::identity::ResourceKey::Session(key.clone())
                    );
                    assert_eq!(error.code, expected);
                    diagnosed = true;
                }
                _ => {}
            }
        }
        assert!(diagnosed);
        assert_eq!(h.worker.attached_generation(&key), Some(lease.generation));
        assert_eq!(
            h.worker.attached_generation(&other),
            Some(foreign.generation)
        );
        h.worker
            .inner
            .advance_releases(std::time::Instant::now() + Duration::from_secs(10));
        assert!(
            matches!(release.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
    }
}

#[test]
fn exact_release_natural_exit_after_commit_is_evidence_before_commit_is_stale() {
    for after_commit in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "natural-exit");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let preparation = exact_preparation(&mut h);
        exact_approve(&mut h, &preparation);
        let mut held_stop = None;
        let commit = if after_commit {
            let request = h
                .backend
                .command(Command::CommitWorkspaceRelease {
                    token: preparation.token.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
            held_stop = Some(std::mem::take(&mut *h.jobs.lock().unwrap()));
            Some(request)
        } else {
            None
        };
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(0) },
        });
        h.worker.state.services.runtime.request_poll();
        h.run_jobs();
        if let Some(jobs) = held_stop {
            for job in jobs {
                job();
            }
        }
        // Stop's NotRunning result and the actual queued exit are claimed in
        // this same production pump. Only the exact exit proves termination.
        h.worker.inner.pump();
        if let Some(commit) = commit {
            assert!(matches!(
                commit.try_poll().unwrap(),
                RequestPoll::Ready(Ok(_))
            ));
            let progress = exact_progress(&mut h, &preparation.token);
            assert_eq!(progress.released, vec![lease]);
            assert!(progress.failures.is_empty());
            assert!(!h.worker.state.sessions.contains(&key.session));
        } else {
            let commit = h
                .backend
                .command(Command::CommitWorkspaceRelease {
                    token: preparation.token.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(
                commit.try_poll().unwrap(),
                RequestPoll::Ready(Err(_))
            ));
            let progress = exact_progress(&mut h, &preparation.token);
            assert!(progress.released.is_empty());
            assert!(!progress.failures.is_empty());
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
            assert!(h.worker.state.sessions.contains(&key.session));
        }
    }
}

#[test]
fn exact_workspace_partial_teardown_retains_progress_authority_and_observers() {
    let mut h = harness();
    let a = open_and_attach(&mut h, "partial-a");
    let b = open_and_attach(&mut h, "partial-b");
    let dormant = h.session_key("partial-dormant");
    h.worker.open_session(dormant.clone()).unwrap();
    let a_lease = h.worker.state.services.runtime.lease(&a.session).unwrap();
    let b_lease = h.worker.state.services.runtime.lease(&b.session).unwrap();
    let preparation = exact_preparation(&mut h);
    exact_approve(&mut h, &preparation);
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let request = commit.id().clone();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    assert!(!h.worker.state.sessions.contains(&dormant.session));
    let progress = exact_progress(&mut h, &preparation.token);
    assert_eq!(progress.pending.len(), 2);
    assert!(progress.released.is_empty());
    assert_eq!(
        h.backend.cancel(commit.id()).unwrap(),
        Cancellation::TooLate
    );
    let duplicate = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    drop(commit);
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .stop_outcomes
        .insert(
            b.session.clone(),
            RuntimeStopOutcome::TimedOut {
                session_id: b.session.clone(),
                generation: b_lease.generation,
            },
        );
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(duplicate.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::PartialTeardown)
    );
    assert!(
        matches!(prompt_outcome(&mut h, &request), octarium_api::requests::RetainedOutcome::Command(Err(error)) if error.code == ErrorCode::PartialTeardown)
    );
    for _ in 0..2 {
        let progress = exact_progress(&mut h, &preparation.token);
        assert!(progress.pending.is_empty());
        assert_eq!(progress.released, vec![a_lease.clone()]);
        assert_eq!(progress.failures.len(), 1);
        assert_eq!(progress.failures[0].code, ErrorCode::DeadlineExceeded);
        assert_eq!(
            progress.failures[0].resource,
            Some(Box::new(octarium_api::identity::ResourceKey::Session(
                b.clone()
            )))
        );
    }
    assert!(!h.worker.state.sessions.contains(&a.session));
    assert!(h.worker.state.sessions.contains(&b.session));
    assert_eq!(h.worker.attached_generation(&b), Some(b_lease.generation));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .len(),
        2
    );
}

#[test]
fn exact_failed_workspace_authority_survives_real_preparation_pressure() {
    let mut h = harness();
    let live = open_and_attach(&mut h, "pressure-live");
    let dormant = h.session_key("pressure-dormant");
    h.worker.open_session(dormant.clone()).unwrap();
    let lease = h
        .worker
        .state
        .services
        .runtime
        .lease(&live.session)
        .unwrap();
    let preparation = exact_preparation(&mut h);
    exact_approve(&mut h, &preparation);
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .stop_outcomes
        .insert(
            live.session.clone(),
            RuntimeStopOutcome::TimedOut {
                session_id: live.session.clone(),
                generation: lease.generation,
            },
        );
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::PartialTeardown)
    );
    assert!(!h.worker.state.sessions.contains(&dormant.session));
    for _ in 1..crate::OUTCOME_CAPACITY {
        let prepare = h
            .backend
            .command(Command::PrepareSessionClose {
                session: live.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            prepare.try_poll().unwrap(),
            RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared { .. }))
        ));
    }
    let overflow = h
        .backend
        .command(Command::PrepareSessionClose {
            session: live.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(overflow.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    let progress = exact_progress(&mut h, &preparation.token);
    assert!(progress.pending.is_empty());
    assert_eq!(progress.failures.len(), 1);
    assert_eq!(progress.failures[0].code, ErrorCode::DeadlineExceeded);
    assert!(h.worker.state.sessions.contains(&live.session));
    assert!(h.worker.opening_workspace_prepared(&h.workspace));
}

#[test]
fn exact_close_tokens_reject_dormant_reopen_revision_and_start_changes_without_consumption() {
    for change in 0..3 {
        let mut h = harness();
        let key = h.session_key("close-capture");
        h.worker.open_session(key.clone()).unwrap();
        let prepare = h
            .backend
            .command(Command::PrepareSessionClose {
                session: key.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared {
            token, ..
        })) = prepare.try_poll().unwrap()
        else {
            panic!("close token");
        };
        match change {
            0 => {
                let second = h
                    .backend
                    .command(Command::PrepareSessionClose {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.inner.run_once();
                let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared {
                    token: second,
                    ..
                })) = second.try_poll().unwrap()
                else {
                    panic!("second token");
                };
                let close = h
                    .backend
                    .command(Command::CommitSessionClose { token: second })
                    .unwrap();
                h.worker.inner.run_once();
                assert!(matches!(
                    close.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(_))
                ));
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
            }
            1 => {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .conversation_mut();
            }
            _ => {
                // Adversarial fixture: mutate the underlying runtime behind
                // the captured token. Public intents refuse prepared owners.
                h.worker
                    .state
                    .services
                    .runtime
                    .ensure_runtime(&key.session, Default::default())
                    .unwrap();
            }
        }
        let commit = h
            .backend
            .command(Command::CommitSessionClose {
                token: token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if matches!(error.code, ErrorCode::StaleRevision | ErrorCode::StaleGeneration))
        );
        assert!(
            h.worker
                .state
                .lifecycle
                .session_closes
                .contains_key(&token.sequence)
        );
        assert!(h.worker.state.sessions.contains(&key.session));
        let cancel = h
            .backend
            .command(Command::CancelSessionClose { token })
            .unwrap();
        h.worker.inner.run_once();
        assert!(matches!(
            cancel.try_poll().unwrap(),
            RequestPoll::Ready(Ok(_))
        ));
    }
}

#[test]
fn exact_workspace_complete_preflight_precedes_every_effect_and_retains_cancel() {
    for revision_change in [false, true] {
        let mut h = harness();
        let live = open_and_attach(&mut h, "preflight-live");
        let dormant = h.session_key("preflight-dormant");
        h.worker.open_session(dormant.clone()).unwrap();
        let preparation = exact_preparation(&mut h);
        exact_approve(&mut h, &preparation);
        if revision_change {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&dormant.session)
                .unwrap()
                .conversation_mut();
        } else {
            let close = h
                .backend
                .command(Command::PrepareSessionClose {
                    session: dormant.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared {
                token,
                ..
            })) = close.try_poll().unwrap()
            else {
                panic!("dormant close");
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
        }
        for command in [
            Command::ApproveWorkspaceRelease {
                token: preparation.token.clone(),
                leases: preparation.leases.clone(),
            },
            Command::CommitWorkspaceRelease {
                token: preparation.token.clone(),
            },
        ] {
            let request = h.backend.command(command).unwrap();
            h.worker.inner.run_once();
            assert!(
                matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
            );
        }
        let validate = h
            .backend
            .query(Query::ValidateWorkspaceRelease {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(validate.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleRevision)
        );
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_calls
                .len(),
            0
        );
        assert!(h.worker.attached_generation(&live).is_some());
        assert!(
            !h.worker.state.lifecycle.workspace_releases[&preparation.token.sequence].committed
        );
        let progress = exact_progress(&mut h, &preparation.token);
        assert!(progress.released.is_empty());
        assert_eq!(progress.pending.len(), 1);
        assert_eq!(progress.failures.len(), 1);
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
}

#[test]
fn exact_release_controls_hold_original_completion_until_terminal_ack() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "exact-release-held");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let release = h
        .backend
        .command(Command::ReleaseSession {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    eprintln!("held stop result: {:?}", release.try_poll().unwrap());
    assert!(matches!(release.try_poll().unwrap(), RequestPoll::Pending));
    let duplicate = h
        .backend
        .command(Command::ReleaseSession {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        duplicate.try_poll().unwrap(),
        RequestPoll::Pending
    ));
    assert!(matches!(
        prompt_outcome(&mut h, release.id()),
        octarium_api::requests::RetainedOutcome::Pending(_)
    ));
    let request = release.id().clone();
    drop(release);
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(duplicate.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::CommandResult::Released { lease: actual })) if actual == lease)
    );
    assert!(
        matches!(prompt_outcome(&mut h, &request), octarium_api::requests::RetainedOutcome::Command(Ok(value)) if matches!(&*value, octarium_api::CommandResult::Released { lease: actual } if actual == &lease))
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .len(),
        1
    );
    assert_eq!(h.worker.attached_generation(&key), None);
}

#[test]
fn exact_attached_close_observers_share_stop_and_preserve_original_request_ids() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "close-observers");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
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
    let first = h
        .backend
        .command(Command::CommitSessionClose {
            token: token.clone(),
        })
        .unwrap();
    let second = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    for observer in [&first, &second] {
        assert!(matches!(observer.try_poll().unwrap(), RequestPoll::Pending));
        assert!(matches!(
            prompt_outcome(&mut h, observer.id()),
            octarium_api::requests::RetainedOutcome::Pending(_)
        ));
        assert_eq!(
            h.backend.cancel(observer.id()).unwrap(),
            Cancellation::TooLate
        );
    }
    assert_ne!(first.id(), second.id());
    let original = first.id().clone();
    drop(first);
    h.run_jobs();
    h.worker.inner.pump();
    assert!(
        matches!(second.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::CommandResult::Released { lease: actual })) if actual == lease)
    );
    for request in [&original, second.id()] {
        assert!(
            matches!(prompt_outcome(&mut h, request), octarium_api::requests::RetainedOutcome::Command(Ok(result)) if matches!(&*result, octarium_api::CommandResult::Released { lease: actual } if actual == &lease))
        );
    }
    assert!(!h.worker.state.sessions.contains(&key.session));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop_calls
            .len(),
        1
    );
}

#[test]
fn exact_workspace_success_progress_and_events_wait_for_each_terminal_ack() {
    let mut h = harness();
    let a = open_and_attach(&mut h, "success-a");
    let b = open_and_attach(&mut h, "success-b");
    h.run_jobs();
    let preparation = exact_preparation(&mut h);
    let progress = exact_progress(&mut h, &preparation.token);
    assert_eq!(progress.pending, preparation.leases);
    assert!(progress.released.is_empty());
    exact_approve(&mut h, &preparation);
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    let mut jobs = std::mem::take(&mut *h.jobs.lock().unwrap());
    assert_eq!(jobs.len(), 2);
    jobs.pop_front().unwrap()();
    h.worker.inner.pump();
    let progress = exact_progress(&mut h, &preparation.token);
    assert_eq!(progress.pending.len(), 1);
    assert_eq!(progress.released.len(), 1);
    assert!(progress.failures.is_empty());
    assert!(matches!(commit.try_poll().unwrap(), RequestPoll::Pending));
    let cancel = h
        .backend
        .command(Command::CancelWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(cancel.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    jobs.pop_front().unwrap()();
    h.worker.inner.pump();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. }))
    ));
    for _ in 0..2 {
        let progress = exact_progress(&mut h, &preparation.token);
        assert!(progress.pending.is_empty());
        assert!(progress.failures.is_empty());
        assert_eq!(progress.released.len(), 2);
        for lease in &preparation.leases {
            assert!(progress.released.contains(lease));
        }
    }
    assert!(!h.worker.state.sessions.contains(&a.session));
    assert!(!h.worker.state.sessions.contains(&b.session));
    let mut released = Vec::new();
    let mut workspace_events = 0;
    while let octarium_api::events::SubscriptionPoll::Event(event) =
        bootstrap.subscription.try_poll().unwrap()
    {
        match event.value {
            octarium_api::events::BackendEvent::SessionReleased(lease) => released.push(lease),
            octarium_api::events::BackendEvent::WorkspaceReleased(workspace) => {
                assert_eq!(workspace, h.workspace);
                workspace_events += 1;
            }
            _ => {}
        }
    }
    assert_eq!(released.len(), 2);
    assert_eq!(workspace_events, 1);
    for lease in preparation.leases {
        assert!(released.contains(&lease));
    }
    assert!(matches!(
        prompt_outcome(&mut h, commit.id()),
        octarium_api::requests::RetainedOutcome::Command(Ok(_))
    ));
}

#[test]
fn exact_release_controls_workspace_requires_approval_and_closes_dormant() {
    let mut h = harness();
    let key = h.session_key("exact-dormant");
    h.worker.open_session(key.clone()).unwrap();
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
        panic!("preparation");
    };
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    eprintln!("unapproved commit result: {:?}", commit.try_poll().unwrap());
    assert!(
        matches!(commit.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
    );
    assert!(h.worker.state.sessions.contains(&key.session));
    let approve = h
        .backend
        .command(Command::ApproveWorkspaceRelease {
            token: preparation.token.clone(),
            leases: preparation.leases,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        approve.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(octarium_api::CommandResult::Applied { .. }))
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    for _ in 0..2 {
        let progress = h
            .backend
            .query(Query::WorkspaceReleaseProgress {
                token: preparation.token.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(progress.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::QueryResult::ReleaseProgress(progress))) if progress.pending.is_empty() && progress.released.is_empty() && progress.failures.is_empty())
        );
    }
}

/// Release observers must wait for stop registration: while the commit is
/// pending no stop is submitted, a duplicate commit joins the original, and
/// the commit dispatches exactly one stop for the observed generation.
#[test]
fn actual_release_observers_wait_for_stop_registration() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "held-stop-accounting");
    let generation = h
        .worker
        .attached_generation(&key)
        .expect("attached generation");
    let preparation = exact_preparation(&mut h);
    assert_eq!(preparation.leases.len(), 1);
    assert_eq!(preparation.leases[0].generation, generation);
    exact_approve(&mut h, &preparation);
    h.run_jobs();
    h.worker.inner.run_once();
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
    let original = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token.clone(),
        })
        .unwrap();
    let request_id = original.id().clone();
    h.worker.inner.run_once();
    assert!(matches!(original.try_poll().unwrap(), RequestPoll::Pending));
    let duplicate = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(original.try_poll().unwrap(), RequestPoll::Pending));
    assert!(matches!(
        duplicate.try_poll().unwrap(),
        RequestPoll::Pending
    ));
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
    h.run_jobs();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.run_once();
    h.worker.inner.pump();
    assert!(matches!(
        original.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert!(matches!(
        duplicate.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(original.id(), &request_id);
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
}

use std::time::Instant;

use octarium_api::{CommandResult, SubscriptionPoll, requests::RetainedOutcome};
use octarium_sessions::service::STOP_TIMEOUT;

use super::*;

#[test]
fn host_retirement_waits_for_invalidated_removed_opening_producers_and_original_queues() {
    let mut h = harness();
    let key = h.session_key("retired-opening");
    h.saved_fixture(&key.session.0);
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.pump();
    // The saved read and automatic catalog are now genuinely scheduled.
    let held = std::mem::take(&mut *h.jobs.lock().unwrap());
    assert!(!held.is_empty());
    let preparation = exact_preparation(&mut h);
    exact_approve(&mut h, &preparation);
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(!h.worker.state.sessions.contains(&key.session));
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    h.worker.pump();
    assert!(
        !h.worker.inner.finish_retirement().unwrap(),
        "invalidated producers still own work after resource removal"
    );
    assert!(!h.worker.inner.finish_retirement().unwrap());
    for job in held {
        job();
    }
    h.run_jobs();
    h.worker.pump();
    assert!(h.worker.inner.finish_retirement().unwrap());
    assert!(
        h.backend
            .command(Command::OpenSession { session: key })
            .is_err()
    );
    assert!(open.try_poll().is_ok());
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: commit.id().clone(),
        })
        .unwrap();
    assert!(query.id().sequence > commit.id().sequence);
    assert!(matches!(
        query.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(RetainedOutcome::Command(
            Ok(_)
        ))))
    ));
}

#[test]
fn host_retirement_fence_waits_for_real_held_poll_and_never_reschedules_it() {
    let mut h = harness();
    h.worker.pump();
    assert!(!h.jobs.lock().unwrap().is_empty());
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(!h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(!h.worker.inner.finish_retirement().unwrap());
    h.run_jobs();
    h.worker.pump();
    assert!(h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(h.worker.inner.finish_retirement().unwrap());
    h.worker.pump();
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn host_retirement_keeps_a_panicked_catalog_producer_missing_result_after_invalidation() {
    let mut h = harness();
    h.worker.state.services.offline_reader = Arc::new(|_| panic!("owned catalog producer panic"));
    let key = h.session_key("panic-catalog");
    let open = h
        .backend
        .command(Command::OpenSession { session: key })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.run_jobs()));
    assert!(panic.is_err());
    let preparation = exact_preparation(&mut h);
    exact_approve(&mut h, &preparation);
    let commit = h
        .backend
        .command(Command::CommitWorkspaceRelease {
            token: preparation.token,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        commit.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    h.run_jobs();
    h.worker.pump();
    assert_eq!(
        h.worker
            .state
            .sessions
            .opening
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert!(open.try_poll().is_ok());
}

#[test]
fn host_retirement_waits_for_late_physical_stop_after_retained_deadline_failure() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "retirement-late-stop");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let issued = h.issued("prompt");
    h.reply(&key, lease.generation, &issued, true, None);
    let release = h
        .backend
        .command(Command::ReleaseSession { lease })
        .unwrap();
    h.worker.run_once();
    let held = std::mem::take(&mut *h.jobs.lock().unwrap());
    h.worker
        .inner
        .advance_releases(Instant::now() + STOP_TIMEOUT);
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(!h.worker.state.services.runtime.retirement_ready().unwrap());
    for job in held {
        job();
    }
    h.run_jobs();
    h.worker.pump();
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert!(h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(h.worker.inner.finish_retirement().unwrap());
}

#[test]
fn host_retirement_unowned_zero_results_cannot_discharge_real_pending_producers() {
    let mut h = harness();
    assert!(h.worker.state.services.runtime.request_poll());
    let pending_jobs = h.jobs.lock().unwrap().len();
    h.worker.state.services.runtime.test_unowned_poll().unwrap();
    h.worker.inner.begin_retirement();
    assert_eq!(h.worker.state.services.runtime.receive_poll_batch(), None);
    assert!(!h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(!h.worker.state.services.runtime.request_poll());
    assert_eq!(h.jobs.lock().unwrap().len(), pending_jobs);
    h.run_jobs();
    h.worker.pump();
    assert!(h.worker.state.services.runtime.retirement_ready().unwrap());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());

    let mut h = harness();
    let bootstrap = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let discovery = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let pending_jobs = h.jobs.lock().unwrap().len();
    assert!(pending_jobs > 0);
    h.worker
        .state
        .sessions
        .opening
        .test_unowned_result(h.workspace.clone())
        .unwrap();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    h.worker.pump();
    assert!(!h.worker.state.sessions.opening.retirement_ready().unwrap());
    assert!(matches!(
        discovery.try_poll().unwrap(),
        RequestPoll::Pending
    ));
    assert_eq!(h.jobs.lock().unwrap().len(), pending_jobs);
    assert!(matches!(
        bootstrap.subscription.try_poll().unwrap(),
        SubscriptionPoll::Empty
    ));
    h.run_jobs();
    h.worker.pump();
    assert!(matches!(
        discovery.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::Sessions(_)))
    ));
    assert!(h.worker.state.sessions.opening.retirement_ready().unwrap());
    assert!(h.worker.inner.finish_retirement().unwrap());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
}

#[test]
fn host_retirement_producer_exhaustion_refuses_actual_launch_without_wrap_or_jobs() {
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .test_producer_sequence(u64::MAX);
    assert!(!h.worker.state.services.runtime.request_poll());
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert!(!h.worker.state.services.runtime.request_poll());
    assert!(h.jobs.lock().unwrap().is_empty());
    let mut h = harness();
    h.worker
        .state
        .sessions
        .opening
        .test_producer_sequence(u64::MAX);
    for _ in 0..2 {
        let request = h
            .backend
            .query(Query::DiscoverSessions {
                workspace: h.workspace.clone(),
            })
            .unwrap();
        h.worker.inner.run_once();
        assert!(
            matches!(request.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Closed)
        );
        assert!(h.jobs.lock().unwrap().is_empty());
        assert_eq!(
            h.worker
                .state
                .sessions
                .opening
                .retirement_ready()
                .unwrap_err()
                .code,
            ErrorCode::WorkerFailed
        );
    }
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .test_producer_sequence(u64::MAX);
    let key = h.session_key("exhausted-start");
    let open = h
        .backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        open.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    let rename = h
        .backend
        .command(rename_command(&h, &key, "intent".into()))
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(
        rename.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert!(!h.worker.state.services.runtime.is_starting(&key.session));
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
}

#[test]
fn host_retirement_drains_a_real_wake_after_the_last_held_poll_without_periodic_rescheduling() {
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .set_worker_wake(Arc::new(|| {}));
    assert!(h.worker.state.services.runtime.request_poll());
    h.run_jobs();
    let wake = h
        .worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .event_ready_wake
        .clone()
        .unwrap();
    wake();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert_eq!(
        h.worker.state.services.runtime.receive_poll_batch(),
        Some(true)
    );
    assert!(!h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(h.worker.state.services.runtime.request_poll());
    assert!(!h.worker.inner.finish_retirement().unwrap());
    h.run_jobs();
    assert_eq!(
        h.worker.state.services.runtime.receive_poll_batch(),
        Some(false)
    );
    assert!(h.worker.state.services.runtime.retirement_ready().unwrap());
    assert!(!h.worker.state.services.runtime.request_poll());
    assert!(h.worker.inner.finish_retirement().unwrap());
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn host_retirement_waits_for_held_runtime_work_before_surfacing_opening_producer_failure() {
    let mut h = harness();
    assert!(h.worker.state.services.runtime.request_poll());
    let held_poll = h.jobs.lock().unwrap().pop_front().unwrap();
    h.worker.state.services.offline_reader = Arc::new(|_| panic!("mixed owner catalog panic"));
    let open = h
        .backend
        .command(Command::OpenSession {
            session: h.session_key("mixed-producer-fault"),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.run_jobs())).is_err());
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker
            .state
            .sessions
            .opening
            .retirement_producers_running()
            .unwrap()
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert_eq!(
        h.worker
            .state
            .sessions
            .opening
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert!(!h.worker.inner.finish_retirement().unwrap());
    assert!(!h.worker.inner.finish_retirement().unwrap());
    let original = format!("{:?}", open.try_poll().unwrap());
    held_poll();
    h.worker.inner.pump();
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(format!("{:?}", open.try_poll().unwrap()), original);
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);

    let mut h = harness();
    assert!(h.worker.state.services.runtime.request_poll());
    drop(h.jobs.lock().unwrap().pop_front().unwrap());
    let query = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        h.worker
            .state
            .sessions
            .opening
            .retirement_producers_running()
            .unwrap()
    );
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert!(!h.worker.inner.finish_retirement().unwrap());
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        query.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::Sessions(_)))
    ));
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
}

#[test]
fn host_retirement_requires_real_receive_claim_after_healthy_physical_submission_for_both_owners() {
    let mut h = harness();
    assert!(h.worker.state.services.runtime.request_poll());
    h.run_jobs();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert!(!h.worker.state.services.runtime.retirement_ready().unwrap());
    assert_eq!(
        h.worker.state.services.runtime.receive_poll_batch(),
        Some(false)
    );
    assert!(h.worker.state.services.runtime.retirement_ready().unwrap());
    let mut h = harness();
    let query = h
        .backend
        .query(Query::DiscoverSessions {
            workspace: h.workspace.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker
            .state
            .sessions
            .opening
            .retirement_producers_running()
            .unwrap()
    );
    assert!(!h.worker.state.sessions.opening.retirement_ready().unwrap());
    assert!(matches!(query.try_poll().unwrap(), RequestPoll::Pending));
    h.worker.inner.pump();
    assert!(matches!(
        query.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::Sessions(_)))
    ));
    assert!(h.worker.state.sessions.opening.retirement_ready().unwrap());
    assert!(h.worker.inner.finish_retirement().unwrap());
}

#[test]
fn host_retirement_keeps_missing_runtime_submission_and_post_submission_wake_panic_as_faults() {
    let mut h = harness();
    assert!(h.worker.state.services.runtime.request_poll());
    let owned_unexecuted_job = h.jobs.lock().unwrap().pop_front().unwrap();
    drop(owned_unexecuted_job);
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );

    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .set_worker_wake(Arc::new(|| panic!("owned wake after submission")));
    assert!(h.worker.state.services.runtime.request_poll());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h.run_jobs())).is_err());
    h.backend.begin_retirement().unwrap();
    h.worker.inner.begin_retirement();
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .retirement_producers_running()
            .unwrap()
    );
    assert_eq!(
        h.worker.state.services.runtime.receive_poll_batch(),
        Some(false)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .retirement_ready()
            .unwrap_err()
            .code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(
        h.worker.inner.finish_retirement().unwrap_err().code,
        ErrorCode::WorkerFailed
    );
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

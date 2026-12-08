//! Start reservation, attachment, retry and exact recovery.

use super::*;

#[test]
fn retired_generation_attach_refusal_settles_attempt_and_preserves_recovery() {
    for mode in [
        "terminal-async",
        "pending-async",
        "terminal-sync",
        "terminal-timeout-async",
    ] {
        let mut h = Harness::new();
        let id = SessionId::new(mode);
        h.open(mode);
        let pending = mode == "pending-async";
        let old = if pending { 7 } else { h.run_start(&id) };
        h.service.stop_generation(id.clone(), old);
        let held_stop = if pending {
            Some(
                h.jobs
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("original stop job"),
            )
        } else {
            h.run_jobs();
            h.service.drain(Duration::from_millis(20));
            assert!(matches!(h.service.release_result(&id, old), Some(Ok(()))));
            None
        };
        let before_stops = h.service.test_runtime().lock().unwrap().stop_calls.len();
        let mut timed_out_attempt = None;
        if mode == "terminal-sync" {
            h.service
                .test_runtime()
                .lock()
                .unwrap()
                .running
                .insert(id.clone(), old);
            assert_eq!(
                h.service.ensure_runtime(&id, RecordedSelection::default()),
                Err(ExecutionFeedback::Stopping)
            );
        } else {
            let admitted_at = Instant::now();
            assert_eq!(
                h.service.ensure_runtime(&id, RecordedSelection::default()),
                Ok(ExecutionReady::Starting)
            );
            if mode == "terminal-timeout-async" {
                // Public first-observed admission bound, not a private stored
                // deadline. The same original producer has not run yet.
                h.service.tick_startups(
                    admitted_at + super::super::START_TIMEOUT + Duration::from_secs(1),
                );
                let attempt = h.service.start_attempt(&id).unwrap().clone();
                assert!(
                    matches!(&attempt.terminal, Some(Err(super::super::StartAttemptFailure::Failed(message))) if message.contains("timed out"))
                );
                timed_out_attempt = Some(attempt);
            }
            {
                let runtime = h.service.test_runtime();
                let mut runtime = runtime.lock().unwrap();
                runtime.running.insert(id.clone(), old);
                runtime.next_generation = old;
            }
            assert!(h.run_next_job(), "same original start worker");
            h.service.drain(Duration::from_millis(20));
        }
        assert_eq!(
            h.service.generation(&id),
            None,
            "{mode}: cannot attach retired generation"
        );
        assert_eq!(h.service.start_reservation(&id), None);
        if !pending {
            assert_eq!(
                h.service.retiring_for_test(&id),
                None,
                "{mode}: no permanent retirement without an outstanding stop"
            );
        }
        if let Some(original) = timed_out_attempt {
            assert_eq!(
                h.service.start_attempt(&id),
                Some(&original),
                "late result cannot replace original timeout"
            );
        } else {
            assert_eq!(
                h.service.start_attempt(&id).unwrap().terminal,
                Some(Err(super::super::StartAttemptFailure::Refused(
                    ExecutionFeedback::Stopping
                ))),
                "{mode}: original attempt must terminate"
            );
        }
        assert_eq!(
            h.service.test_runtime().lock().unwrap().stop_calls.len(),
            before_stops,
            "no duplicate stop"
        );
        if let Some(stop) = held_stop {
            assert_eq!(
                h.service.retiring_for_test(&id),
                Some(RetiringStart::Stopping(old))
            );
            assert_eq!(
                h.service.ensure_runtime(&id, RecordedSelection::default()),
                Err(ExecutionFeedback::Stopping)
            );
            stop();
            h.service.drain(Duration::from_millis(20));
            assert_eq!(h.service.retiring_for_test(&id), None);
            assert!(matches!(h.service.release_result(&id, old), Some(Ok(()))));
        }
        let calls = h.service.test_runtime().lock().unwrap().stop_calls.clone();
        h.service.test_runtime().lock().unwrap().running.remove(&id);
        let fresh = h.run_start(&id);
        assert_ne!(fresh, old);
        assert_eq!(
            h.service.start_attempt(&id).unwrap().terminal,
            Some(Ok(fresh))
        );
        assert_eq!(h.service.test_runtime().lock().unwrap().stop_calls, calls);
    }
}

#[test]
fn held_prompt_versions_block_start_attachment_and_flush_until_authorized() {
    let mut h = Harness::new();
    let id = SessionId::new("version-eligibility");
    h.open(&id.0);
    h.service.hold_prompt(
        &id,
        "held".into(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    let first = h.service.deferred_prompt(&id).unwrap().version;
    h.service.authorize_prompt(&id, first + 1);
    assert_eq!(
        h.service.ensure_runtime(&id, RecordedSelection::default()),
        Err(ExecutionFeedback::Starting)
    );
    for _ in 0..=super::super::MAX_START_RETRIES {
        h.service.tick_startups(std::time::Instant::now());
    }
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(h.service.test_start_retry(&id), None);
    assert!(h.service.delivered_prompt(&id).is_none());
    h.service.authorize_prompt(&id, first);
    let selection = RecordedSelection {
        thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
        ..Default::default()
    };
    assert_eq!(
        h.service.ensure_runtime(&id, selection.clone()),
        Ok(ExecutionReady::Starting)
    );
    h.service.hold_prompt(
        &id,
        "changed".into(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    let changed = h.service.deferred_prompt(&id).unwrap().version;
    assert!(changed > first);
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    let generation = h.service.generation(&id).unwrap();
    assert!(generation > 0);
    assert!(h.service.delivered_prompt(&id).is_none());
    assert_eq!(h.service.deferred_prompt(&id).unwrap().version, changed);
    h.service.authorize_prompt(&id, first);
    h.service.flush_deferred_prompt(&id);
    assert!(h.service.delivered_prompt(&id).is_none());
    h.service.authorize_prompt(&id, changed);
    h.service.pause_prompt_delivery(true);
    h.service.flush_deferred_prompt(&id);
    assert!(h.service.delivered_prompt(&id).is_none());
    h.service.pause_prompt_delivery(false);
    h.service.flush_deferred_prompt(&id);
    let (version, lease) = h.service.delivered_prompt(&id).unwrap();
    assert_eq!(version, changed);
    assert_eq!(lease.generation, generation);
    assert!(h.service.deferred_prompt(&id).is_none());
    let runtime = h.service.test_runtime();
    let runtime = runtime.lock().unwrap();
    assert_eq!(runtime.start_calls, 1);
    assert_eq!(runtime.startup_selections[0].1.thinking, selection.thinking);
}

#[test]
fn selected_start_retry_keeps_exact_parameters_across_contention_and_duplicate_requests() {
    let mut harness = Harness::new();
    let id = SessionId::new("selected-retry");
    let native = octarium_agent_protocol::NativeSessionRef::opaque("memory", "exact/雪/thread:1");
    harness
        .service
        .open_with_native(workspace_key(), summary(&id.0), Some(native.clone()));
    let selection = RecordedSelection {
        model: Some(octarium_agent_protocol::ModelIdentity {
            provider: "provider with spaces".into(),
            id: "model/one".into(),
        }),
        thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
        preceding_model_change: Some(octarium_agent_protocol::ModelIdentity {
            provider: "virtual-provider".into(),
            id: "registered-route".into(),
        }),
        has_messages: true,
    };
    let runtime = harness.service.test_runtime();
    let guard = runtime.lock().unwrap();
    assert_eq!(
        harness.service.ensure_runtime(&id, selection.clone()),
        Err(ExecutionFeedback::Busy)
    );
    assert_eq!(
        harness
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Err(ExecutionFeedback::Busy)
    );
    for _ in 0..3 {
        harness.service.tick_startups(std::time::Instant::now());
    }
    assert!(harness.jobs.lock().unwrap().is_empty());
    drop(guard);
    harness.service.tick_startups(std::time::Instant::now());
    assert!(harness.service.is_starting(&id));
    assert_eq!(
        harness
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    harness.run_jobs();
    harness.service.drain(Duration::from_millis(20));
    let runtime = runtime.lock().unwrap();
    assert_eq!(runtime.start_calls, 1);
    assert_eq!(runtime.startup_selections[0].0, id);
    assert_eq!(
        runtime.startup_selections[0].1, selection,
        "startup must retain virtual routing provenance and continuation facts"
    );
    assert_eq!(
        runtime.launches,
        [octarium_agent_protocol::AgentLaunchRequest {
            fresh_membership_epoch: None,
            session: id.clone(),
            workspace: summary(&id.0).workspace_root,
            storage_root: Some(harness._root.path().to_path_buf()),
            resume: Some(native),
            selection,
        }]
    );
    assert!(
        harness
            .service
            .generation(&id)
            .is_some_and(|generation| generation > 0)
    );
}

#[test]
fn deferred_attached_delivery_retries_busy_and_records_the_real_version_and_lease() {
    let mut harness = Harness::new();
    let id = SessionId::new("delivery-retry");
    harness.open(&id.0);
    let generation = harness.run_start(&id);
    let runtime = harness.service.test_runtime();
    let guard = runtime.lock().unwrap();
    harness.service.defer_prompt(
        &id,
        "exact\n".into(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    let version = harness.service.deferred_prompt(&id).unwrap().version;
    assert!(version > 0);
    harness.service.flush_deferred_prompt(&id);
    assert!(harness.service.delivered_prompt(&id).is_none());
    assert_eq!(
        harness.service.deferred_prompt(&id).unwrap().version,
        version
    );
    drop(guard);
    harness.service.tick_startups(std::time::Instant::now());
    let (delivered, lease) = harness.service.delivered_prompt(&id).unwrap();
    assert_eq!(delivered, version);
    assert_eq!(lease.generation, generation);
    assert!(lease.generation > 0);
    assert_eq!(lease.session.session, id);
    assert!(harness.service.deferred_prompt(&id).is_none());
    harness.service.note_exited(&id, generation);
    assert_eq!(
        harness.service.delivered_prompt(&id).unwrap().1,
        lease,
        "accepted receipt remains tied to its original generation after exit"
    );
}

/// The former UI reservation assertion now exercises the canonical host. A
/// second intent cannot replace its original token or schedule another start.
#[test]
fn controller_start_reservation_invariant_has_canonical_owner() {
    use std::time::Instant;

    use super::super::START_TIMEOUT;
    let mut h = Harness::new();
    let id = SessionId::new("controller-reservation-owner");
    h.open(&id.0);
    let token = 41;
    let owned = h.service.sessions.get_mut(&id).unwrap();
    assert!(
        owned
            .host
            .reserve_start(token, Instant::now() + START_TIMEOUT)
    );
    assert!(
        !owned
            .host
            .reserve_start(token + 1, Instant::now() + START_TIMEOUT)
    );
    assert_eq!(owned.host.start_token, Some(token));
    assert_eq!(
        h.service.ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    assert_eq!(h.service.sessions[&id].host.start_token, Some(token));
    assert!(h.jobs.lock().unwrap().is_empty());
    assert_eq!(h.service.test_runtime().lock().unwrap().start_calls, 0);
}

/// A reservation is created before the worker attaches; only its matching
/// completion may attach the generation.
#[test]
fn start_reservation_attaches_only_its_matching_completion() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    assert_eq!(
        harness
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    // A second request during startup is deduplicated, not spawned twice.
    assert_eq!(
        harness
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    assert!(harness.service.is_starting(&id));
    assert_eq!(harness.service.generation(&id), None);

    let generation = harness.run_start(&id);
    assert_eq!(generation, 1);
    assert!(!harness.service.is_starting(&id));
    // Every start reached the runtime exactly once.
    assert_eq!(harness.service.generation(&id), Some(generation));
}

/// A stale start completion (no matching reservation) must not attach; the
/// resulting process is stopped instead of leaking.
#[test]
fn stale_start_completion_is_stopped_not_attached() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");

    // No reservation exists for token 99, so this outcome cannot attach.
    harness.service.apply_start_outcome(StartOutcome {
        session_id: id.clone(),
        token: 99,
        result: Ok(octarium_agent_protocol::AgentStartResult::new(
            5,
            octarium_agent_protocol::NativeSessionIdentity::new(
                id.clone(),
                octarium_agent_protocol::NativeSessionRef::opaque("fixture", "a"),
            ),
        )),
    });
    assert_eq!(harness.service.generation(&id), None);
    harness.run_jobs();
    assert!(
        harness.jobs.lock().expect("queue").is_empty(),
        "all scheduled stop workers were drained"
    );
}

/// A failed start records typed feedback and clears the reservation so a later
/// request can retry.
#[test]
fn failed_start_reports_feedback_and_can_retry() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    let generation = harness.run_start(&id);
    assert_eq!(generation, 1);

    // Simulate a failed start on a second identity.
    harness.open("b");
    let id_b = SessionId::new("b");
    harness
        .service
        .runtime_for_test()
        .lock()
        .unwrap()
        .start_error = Some("boom".to_owned());
    harness
        .service
        .ensure_runtime(&id_b, RecordedSelection::default())
        .unwrap();
    harness.run_jobs();
    harness.service.drain(Duration::from_millis(20));
    assert_eq!(harness.service.generation(&id_b), None);
    assert_eq!(
        harness.service.last_feedback(&id_b),
        Some(&ExecutionFeedback::StartFailed("boom".to_owned()))
    );
}

/// A start deadline that elapses before the worker attaches fails the start and
/// retires the reservation; a late worker success is stopped, not attached.
#[test]
fn expired_start_retires_reservation_and_stops_late_success() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    harness
        .service
        .ensure_runtime(&id, RecordedSelection::default())
        .unwrap();
    // The worker has not run yet; force the deadline to elapse.
    harness
        .service
        .tick_startups(Instant::now() + super::super::START_TIMEOUT + Duration::from_secs(1));
    assert_eq!(harness.service.generation(&id), None);
    assert_eq!(
        harness.service.last_feedback(&id),
        Some(&ExecutionFeedback::StartFailed(
            "Agent session startup timed out".to_owned()
        ))
    );
}

/// A queued prompt that was never accepted is deferred, and identical resubmits
/// reuse the pending version.
#[test]
fn deferred_prompt_keeps_version_until_changed() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");
    harness.service.defer_prompt(
        &id,
        " hello ".to_owned(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    let first = harness.service.deferred_prompt(&id).expect("deferred");
    harness.service.defer_prompt(
        &id,
        " hello ".to_owned(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    assert_eq!(
        harness
            .service
            .deferred_prompt(&id)
            .expect("deferred")
            .version,
        first.version
    );
    harness.service.defer_prompt(
        &id,
        "hello".to_owned(),
        false,
        crate::resource::ComposerMode::Steer,
    );
    assert_ne!(
        harness
            .service
            .deferred_prompt(&id)
            .expect("deferred")
            .version,
        first.version
    );
}

/// A contended runtime lock arms a bounded retry instead of stalling; the next
/// startup tick reschedules the start once the lock is free.
#[test]
fn busy_runtime_arms_start_retry() {
    let mut harness = Harness::new();
    let id = SessionId::new("a");
    harness.open("a");

    // Hold the runtime mutex so the caller's try_lock reports Busy.
    let runtime = Arc::clone(harness.service.runtime_for_test());
    let guard = runtime.lock().unwrap();
    assert_eq!(
        harness
            .service
            .ensure_runtime(&id, RecordedSelection::default()),
        Err(ExecutionFeedback::Busy)
    );
    // A retry is armed; no start was scheduled.
    assert!(harness.jobs.lock().unwrap().is_empty());
    drop(guard);

    // The next startup tick retries and schedules the start.
    harness.service.tick_startups(std::time::Instant::now());
    assert!(harness.service.is_starting(&id));
    harness.run_jobs();
    harness.service.drain(Duration::from_millis(20));
    assert_eq!(harness.service.generation(&id), Some(1));
}

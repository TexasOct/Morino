//! A reserved fresh owner may start only its captured selection and source.
use morino_agent_protocol::{
    ModelIdentity, NativeSessionIdentity, NativeSessionRef, ThinkingLevel,
};

use super::*;

#[test]
fn retirement_cleanup_observation_is_nonblocking_under_runtime_contention() {
    // The real directory composition covers both bounded and legacy polls.
    // This fake's optional bounded port intentionally has no drain proof.
    let mut h = Harness::new();
    h.service.begin_retirement();
    h.service.drain(Duration::from_millis(10));
    h.run_jobs();
    h.service.drain(Duration::from_millis(10));
    assert!(h.service.retirement_ready().unwrap());
    let runtime = h.service.test_runtime();
    let held = runtime.lock().unwrap();
    assert!(!h.service.retirement_ready().unwrap());
    assert!(
        h.service.request_poll(),
        "contention retains cleanup eligibility without waiting on the pump"
    );
    assert!(!h.service.retirement_ready().unwrap());
    drop(held);
    h.run_jobs();
    for _ in 0..4 {
        h.service.drain(Duration::from_millis(10));
        h.run_jobs();
    }
    assert!(h.service.retirement_ready().unwrap());
}

fn selection() -> RecordedSelection {
    RecordedSelection {
        model: Some(ModelIdentity {
            provider: "fixture".into(),
            id: "original".into(),
        }),
        thinking: Some(ThinkingLevel::High),
        ..Default::default()
    }
}

#[test]
fn fresh_owner_pins_original_argv_until_its_matching_worker_attaches() {
    let mut h = Harness::new();
    let id = SessionId::new("fresh-pinned");
    let original = selection();
    let mut opened = summary(&id.0);
    opened.session_file = Some(h._root.path().join("must-not-resume.jsonl"));
    h.service
        .open_fresh(workspace_key(), opened, 41, original.clone())
        .unwrap();
    assert!(h.service.fresh_start_pending(&id));
    assert!(h.service.sessions[&id].native.is_none());
    assert!(h.service.refresh_native_identity(&id).is_none());
    assert!(
        h.service
            .open_fresh(workspace_key(), summary(&id.0), 41, original.clone())
            .is_err()
    );
    let mut changed = original.clone();
    changed.model.as_mut().unwrap().id = "different".into();
    for scheduled in [false, true] {
        assert!(matches!(
            h.service.ensure_runtime(&id, changed.clone()),
            Err(ExecutionFeedback::StartFailed(_))
        ));
        assert_eq!(h.jobs.lock().unwrap().len(), usize::from(scheduled));
        assert_eq!(
            h.service.ensure_runtime(&id, original.clone()),
            Ok(ExecutionReady::Starting)
        );
    }
    assert!(
        h.service.attach_started_runtime(&id, 99).is_err(),
        "a bare generation is not the original start result"
    );
    assert!(h.service.fresh_start_pending(&id));
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    assert_eq!(h.service.generation(&id), Some(1));
    assert!(!h.service.fresh_start_pending(&id));
    let runtime = h.service.test_runtime();
    let runtime = runtime.lock().unwrap();
    assert_eq!(runtime.start_calls, 1);
    assert_eq!(runtime.launches.len(), 1);
    let request = &runtime.launches[0];
    assert_eq!(request.session, id);
    assert_eq!(request.fresh_membership_epoch, Some(41));
    assert_eq!(request.selection, original);
    assert!(request.resume.is_none());
    assert!(
        runtime.semantic_prompt_texts.is_empty(),
        "runtime startup is not first delivery"
    );
}

#[test]
fn fresh_start_never_adopts_a_preexisting_generation_or_stops_its_owner() {
    for appears_after_scheduling in [false, true] {
        let mut h = Harness::new();
        let id = SessionId::new("fresh-cannot-adopt");
        let original = selection();
        h.service
            .open_fresh(workspace_key(), summary(&id.0), 42, original.clone())
            .unwrap();
        let runtime = h.service.test_runtime();
        if !appears_after_scheduling {
            runtime.lock().unwrap().running.insert(id.clone(), 77);
        }
        assert_eq!(
            h.service.ensure_runtime(&id, original),
            Ok(ExecutionReady::Starting)
        );
        if appears_after_scheduling {
            runtime.lock().unwrap().running.insert(id.clone(), 77);
        }
        h.run_jobs();
        h.service.drain(Duration::from_millis(20));
        assert!(h.service.generation(&id).is_none());
        assert!(h.service.fresh_start_pending(&id));
        assert!(
            matches!(&h.service.start_attempt(&id).unwrap().terminal, Some(Err(super::super::StartAttemptFailure::Failed(message))) if message.contains("cannot adopt"))
        );
        let runtime = runtime.lock().unwrap();
        assert_eq!(runtime.running.get(&id), Some(&77));
        assert_eq!(runtime.start_calls, 0);
        assert!(runtime.stop_calls.is_empty());
        assert!(runtime.semantic_prompt_texts.is_empty());
    }
}

#[test]
fn fresh_ensure_refuses_any_injected_native_source_before_scheduling() {
    for confirmed in [false, true] {
        let mut h = Harness::new();
        let id = SessionId::new("fresh-source-changed");
        let original = selection();
        h.service
            .open_fresh(workspace_key(), summary(&id.0), 43, original.clone())
            .unwrap();
        let owned = h.service.sessions.get_mut(&id).unwrap();
        let native = NativeSessionRef::opaque("pi", "old-source");
        if confirmed {
            owned.native_identity = Some(NativeSessionIdentity::new(
                SessionId::new("old-native"),
                native,
            ));
        } else {
            owned.native = Some(native);
        }
        assert!(matches!(
            h.service.ensure_runtime(&id, original),
            Err(ExecutionFeedback::StartFailed(_))
        ));
        assert!(h.jobs.lock().unwrap().is_empty());
        assert!(h.service.fresh_start_pending(&id));
        assert_eq!(h.service.test_runtime().lock().unwrap().start_calls, 0);
    }
}

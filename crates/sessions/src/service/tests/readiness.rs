//! Startup ownership boundaries for the resident readiness continuation.
use octarium_domain::session::PromptImage;

use super::*;

#[test]
fn exhausted_start_token_refuses_before_runtime_and_preserves_unsent_payload() {
    let mut h = Harness::new();
    let id = SessionId::new("exhausted-start-token");
    h.open(&id.0);
    let root = h._root.path().join("unscheduled-session-root");
    h.service.session_root = root.clone();
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "YWJj".into(),
        display_name: Some("original.png".into()),
    };
    h.service.defer_prompt_with_images(
        &id,
        "  original unsent\n".into(),
        vec![image],
        true,
        ComposerMode::FollowUp,
    );
    let original = h.service.deferred_prompt(&id).unwrap();
    h.service.next_start_token = u64::MAX;
    let runtime = h.service.test_runtime();
    // Exhaustion must be decided before even contended runtime status admission.
    let guard = runtime.lock().unwrap();
    for _ in 0..2 {
        assert_eq!(
            h.service.ensure_runtime(&id, RecordedSelection::default()),
            Err(ExecutionFeedback::StartFailed(
                "runtime startup identity exhausted".into()
            ))
        );
        assert_eq!(h.service.next_start_token, u64::MAX);
        assert_eq!(h.service.generation(&id), None);
        assert_eq!(h.service.sessions[&id].host.start_token, None);
        assert_eq!(h.service.sessions[&id].host.start_retry, None);
        assert!(h.service.sessions[&id].startup_selection.is_none());
        let retained = h.service.deferred_prompt(&id).unwrap();
        assert_eq!(retained.version, original.version);
        assert_eq!(retained.text, original.text);
        assert_eq!(retained.images, original.images);
        assert_eq!(retained.queue, original.queue);
        assert_eq!(retained.mode, original.mode);
        assert!(h.service.delivered_prompt(&id).is_none());
        assert!(h.jobs.lock().unwrap().is_empty());
        assert!(!root.exists());
    }
    assert_eq!(guard.start_calls, 0);
    assert!(guard.ordinary_commands.is_empty());
}

#[test]
fn final_start_token_keeps_original_completion_and_never_wraps() {
    let mut h = Harness::new();
    let id = SessionId::new("final-start-token");
    let other = SessionId::new("after-final-start-token");
    h.open(&id.0);
    h.open(&other.0);
    h.service.next_start_token = u64::MAX - 1;
    assert_eq!(
        h.service.ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    assert_eq!(h.service.sessions[&id].host.start_token, Some(u64::MAX));
    assert_eq!(
        h.service.ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Starting)
    );
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    assert_eq!(
        h.service
            .ensure_runtime(&other, RecordedSelection::default()),
        Err(ExecutionFeedback::StartFailed(
            "runtime startup identity exhausted".into()
        ))
    );
    assert_eq!(h.service.next_start_token, u64::MAX);
    assert_eq!(h.service.sessions[&other].host.start_token, None);
    assert_eq!(h.jobs.lock().unwrap().len(), 1);
    assert!(h.run_next_job());
    h.service.drain(Duration::from_millis(20));
    assert_eq!(h.service.generation(&id), Some(1));
    assert_eq!(h.service.generation(&other), None);
    assert_eq!(h.service.test_runtime().lock().unwrap().start_calls, 1);
    assert_eq!(
        h.service.ensure_runtime(&id, RecordedSelection::default()),
        Ok(ExecutionReady::Attached)
    );
    assert_eq!(h.service.next_start_token, u64::MAX);
    h.run_jobs();
    h.service.drain(Duration::from_millis(20));
    assert_eq!(h.service.test_runtime().lock().unwrap().start_calls, 1);
}

//! Typed API request production uses the canonical Pi allocator and validation.
use morino_domain::session::subagents::{
    SubagentInspectionRequest, SubagentInspectionTarget,
    observation::{ObservationIdentity, ObservationTarget},
};

use super::{Backend, ErrorCode, harness};

fn target() -> ObservationTarget {
    ObservationTarget {
        identity: ObservationIdentity {
            owner_session_uuid: "owner".into(),
            provider_id: "pi-subagents".into(),
            run_id: "run".into(),
            node_id: "child".into(),
        },
        epoch: "epoch".into(),
    }
}

#[test]
fn typed_request_producers_preserve_exact_payloads_without_execution() {
    let h = harness();
    let api = h.backend.handle();
    let original = target();
    let inspection = api
        .new_subagent_inspection(SubagentInspectionTarget::Observation(original.clone()), 100)
        .unwrap();
    let SubagentInspectionRequest::Observation(inspection) = inspection;
    assert_eq!(inspection.target, original);
    assert_eq!(inspection.limit, 100);
    let text = "  exact 😀\n";
    let steering = api
        .new_subagent_steering(original.clone(), text.into())
        .unwrap();
    assert_eq!(steering.target, original);
    assert_eq!(steering.message, text);
    assert!(!steering.receipt_only);
    assert_ne!(inspection.request_id, steering.request_id);
    for id in [&inspection.request_id, &steering.request_id] {
        assert!(id.starts_with("inspect_"));
        assert_eq!(id.len(), 40);
    }
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert!(h.jobs.lock().unwrap().is_empty());
}

#[test]
fn typed_request_producers_retain_canonical_validation_refusals() {
    let h = harness();
    for lines in [0, 201] {
        assert_eq!(
            h.backend
                .new_subagent_inspection(SubagentInspectionTarget::Observation(target()), lines)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    for text in [String::new(), "  \n".into(), "x".repeat(8193)] {
        assert_eq!(
            h.backend
                .new_subagent_steering(target(), text)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    let mut stale = target();
    stale.epoch.clear();
    assert_eq!(
        h.backend
            .new_subagent_steering(stale, "text".into())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert!(h.trace.lock().unwrap().commands.is_empty());
    assert_eq!(h.trace.lock().unwrap().start_calls, 0);
}

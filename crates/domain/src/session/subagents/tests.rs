use serde_json::{Value, json};

use super::*;
use crate::session::{
    conversation::ConversationPhase, event::SessionEvent, projection::ConversationState,
};

fn snapshot(runs: Value) -> SubagentSnapshot {
    serde_json::from_value(json!({
        "kind":STATUS_KIND, "version":1, "generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,
            "maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},
        "runs":runs
    }))
    .unwrap()
}

fn settled_with_snapshot(observation: SubagentSnapshot) -> ConversationState {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::Subagents(SubagentEvent::Snapshot(Some(
        Box::new(observation),
    ))));
    assert_eq!(state.phase, ConversationPhase::Settled);
    state
}

#[test]
fn live_descendants_retain_settled_parent_and_require_a_close_decision() {
    for status in ["queued", "running"] {
        for nested in [false, true] {
            let child = json!({
                "id":"child", "kind":"subagent", "label":"child",
                "state":status, "children":[]
            });
            let node = if nested {
                json!({"id":"workflow", "kind":"workflow", "label":"workflow",
                    "state":"complete", "children":[child]})
            } else {
                child
            };
            let state = settled_with_snapshot(snapshot(json!([node])));
            assert!(state.activities.is_empty());
            assert!(state.is_idle(), "the parent remains settled");
            assert!(
                state.has_retained_extension_work(),
                "{status}, nested={nested}"
            );
            assert!(state.blocks_archive(), "{status}, nested={nested}");
        }
    }
}

#[test]
fn terminal_status_trees_allow_normal_idle_retirement() {
    for status in [
        "complete", "failed", "partial", "paused", "stopped", "rejected",
    ] {
        let state = settled_with_snapshot(snapshot(json!([{
            "id":"run", "kind":"subagent", "label":"run",
            "state":status, "children":[]
        }])));
        assert!(state.is_idle(), "{status}");
        assert!(!state.blocks_archive(), "{status}");
    }
}

#[test]
fn omitted_status_work_cannot_admit_parent_retirement() {
    let empty = snapshot(json!([]));
    assert!(!empty.blocks_parent_retirement());
    for field in ["runs", "children", "bytes"] {
        let mut bounded = empty.clone();
        match field {
            "runs" => bounded.omitted.runs = 1,
            "children" => bounded.omitted.children = 1,
            "bytes" => bounded.omitted.byte_limit_exceeded = true,
            _ => unreachable!(),
        }
        assert!(bounded.blocks_parent_retirement(), "{field}");
    }
}

#[test]
fn pending_host_monitor_retains_a_completed_outer_step() {
    for status in ["pending", "running", "done", "cancelled", "error"] {
        let observation = snapshot(json!([{
            "id":"host", "kind":"host-step", "label":"host", "state":"complete",
            "hostStep":{"kind":"command","state":status}, "children":[]
        }]));
        assert_eq!(
            observation.blocks_parent_retirement(),
            matches!(status, "pending" | "running"),
            "{status}"
        );
    }
}

#[test]
fn provider_owns_notices_and_can_settle_a_bounded_status_tree() {
    let mut bounded = snapshot(json!([]));
    bounded.omitted.runs = 97;
    let mut state = settled_with_snapshot(bounded);
    state.apply(SessionEvent::SessionLiveness(SessionLiveness {
        active: true,
        subagents_registered: true,
    }));
    assert!(state.is_idle());
    assert!(state.has_retained_extension_work());
    assert!(state.blocks_archive());
    state.apply(SessionEvent::SessionLiveness(SessionLiveness {
        active: false,
        subagents_registered: false,
    }));
    assert!(
        state.has_retained_extension_work(),
        "an absent provider cannot settle omitted work"
    );
    state.apply(SessionEvent::SessionLiveness(SessionLiveness {
        active: false,
        subagents_registered: true,
    }));
    assert!(state.is_idle());
    assert!(!state.has_retained_extension_work());
    assert!(!state.blocks_archive());
    state.apply(SessionEvent::QueueUpdate {
        steering: vec!["next prompt".into()],
        follow_up: vec![],
    });
    assert!(
        !state.is_idle(),
        "provider quiescence does not settle queued prompts"
    );
}

#[test]
fn a_malformed_status_keeps_unknown_work_live_until_it_is_reconciled() {
    let mut state = settled_with_snapshot(snapshot(json!([])));
    state.apply(SessionEvent::Subagents(SubagentEvent::Malformed {
        widget_key: "subagent-async".into(),
        message: "bad status".into(),
    }));
    assert!(state.subagents.is_none());
    assert!(state.has_retained_extension_work());
    state.apply(SessionEvent::Subagents(SubagentEvent::Snapshot(Some(
        Box::new(snapshot(json!([]))),
    ))));
    assert!(!state.has_retained_extension_work());
    state.apply(SessionEvent::Subagents(SubagentEvent::Malformed {
        widget_key: "subagent-inspect".into(),
        message: "bad inspection".into(),
    }));
    assert!(
        !state.has_retained_extension_work(),
        "inspection errors do not represent execution work"
    );
}

#[test]
fn active_observed_subagents_retain_parent_until_completed_or_disconnected() {
    use crate::session::projection::ConversationSnapshot;

    let mut state = ConversationState::default();
    let active_obs: observation::ObservationSnapshot = serde_json::from_value(json!({
        "kind": observation::OBSERVATION_KIND,
        "version": 1,
        "ownerSessionUuid": "owner",
        "epoch": "codex:owner:1",
        "revision": 1,
        "coverage": { "complete": true, "modes": [], "limitations": [] },
        "roots": [{
            "identity": {
                "ownerSessionUuid": "owner",
                "providerId": "codex",
                "runId": "child-1",
                "nodeId": "child-1"
            },
            "kind": "agent",
            "label": "Volta",
            "state": "running",
            "children": []
        }],
        "activeExecutions": 1,
        "omitted": { "roots": 0, "nodes": 0, "history": 0 }
    }))
    .unwrap();
    state.apply(SessionEvent::Subagents(SubagentEvent::Observation(
        observation::ObservationEvent::Snapshot(Some(Box::new(active_obs.clone()))),
    )));
    assert!(state.has_retained_extension_work());
    assert!(state.requires_close_confirmation());
    assert!(ConversationSnapshot::from(&state).has_retained_extension_work());

    let mut completed_obs = active_obs;
    completed_obs.revision = 2;
    completed_obs.active_executions = 0;
    completed_obs.roots[0].state = SubagentState::Complete;
    state.apply(SessionEvent::Subagents(SubagentEvent::Observation(
        observation::ObservationEvent::Snapshot(Some(Box::new(completed_obs))),
    )));
    assert!(!state.has_retained_extension_work());
    assert!(!state.requires_close_confirmation());
    assert!(!ConversationSnapshot::from(&state).has_retained_extension_work());

    let mut active_again: observation::ObservationSnapshot = serde_json::from_value(json!({
        "kind": observation::OBSERVATION_KIND,
        "version": 1,
        "ownerSessionUuid": "owner",
        "epoch": "codex:owner:1",
        "revision": 3,
        "coverage": { "complete": true, "modes": [], "limitations": [] },
        "roots": [{
            "identity": {
                "ownerSessionUuid": "owner",
                "providerId": "codex",
                "runId": "child-2",
                "nodeId": "child-2"
            },
            "kind": "agent",
            "label": "Godel",
            "state": "running",
            "children": []
        }],
        "activeExecutions": 1,
        "omitted": { "roots": 0, "nodes": 0, "history": 0 }
    }))
    .unwrap();
    active_again.revision = 3;
    state.apply(SessionEvent::Subagents(SubagentEvent::Observation(
        observation::ObservationEvent::Snapshot(Some(Box::new(active_again))),
    )));
    assert!(state.has_retained_extension_work());
    state.subagent_observation.disconnect();
    assert!(!state.has_retained_extension_work());
    assert!(!state.requires_close_confirmation());
    assert!(!ConversationSnapshot::from(&state).has_retained_extension_work());
}

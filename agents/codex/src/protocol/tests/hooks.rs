//! Pinned 0.165 hook lifecycle contracts; these never execute a user hook.
mod retention;
use octarium_domain::{ActivityState, ConversationPhase, session::hook::HookState};

use super::*;

fn hook(id: &str, turn: Value, status: &str) -> Value {
    json!({"threadId":"thread","turnId":turn,"run":{
        "id":id,"eventName":"postModelRequest","handlerType":"command","executionMode":"sync",
        "scope":"turn","sourcePath":"/fixture/hooks.json","source":"user","displayOrder":0,
        "status":status,"statusMessage":null,"startedAt":100,"completedAt":null,"durationMs":null,"entries":[]
    }})
}

#[test]
fn internal_hooks_never_escape_the_adapter_in_live_or_history_output() {
    for event_name in ["preToolUse", "postToolUse", "userPromptSubmit", "stop"] {
        let mut p = projection();
        let mut conversation = octarium_domain::ConversationState::default();
        conversation.phase = ConversationPhase::Streaming;
        let before = p.history(None).unwrap();
        for (index, status) in ["running", "completed", "failed", "blocked", "stopped"]
            .into_iter()
            .enumerate()
        {
            let mut raw = hook(&format!("internal-{index}"), json!("turn"), status);
            raw["run"]["eventName"] = json!(event_name);
            raw["run"]["entries"] = json!([{"kind":"error","text":"internal hook detail"}]);
            let method = if status == "running" {
                "hook/started"
            } else {
                "hook/completed"
            };
            let events = p.notification(method, &raw).unwrap();
            assert!(
                events.is_empty(),
                "{status} must not produce a neutral stream event: {events:?}"
            );
            for event in events {
                conversation.apply(event);
            }
        }
        // Classification precedes the typed decoder: malformed/future internal
        // facts must not leak back out as visible Unknown/raw rows either.
        for (field, value) in [
            ("status", json!("future")),
            ("handlerType", json!("future")),
            (
                "entries",
                json!([{"kind":"future","text":"keep internally"}]),
            ),
            ("durationMs", json!(-1)),
        ] {
            let mut raw = hook("malformed", json!("turn"), "failed");
            raw["run"]["eventName"] = json!(event_name);
            raw["run"][field] = value;
            assert!(p.notification("hook/completed", &raw).unwrap().is_empty());
        }
        let mut conflicting = hook("same", json!("turn"), "completed");
        conflicting["run"]["eventName"] = json!(event_name);
        for status in ["completed", "running", "failed", "completed"] {
            conflicting["run"]["status"] = json!(status);
            // Deliberately mismatch method/status, including terminal replays.
            assert!(
                p.notification("hook/started", &conflicting)
                    .unwrap()
                    .is_empty()
            );
        }
        let after = p.history(None).unwrap();
        assert_eq!(after.hooks, before.hooks);
        assert_eq!(after.hook_retention, before.hook_retention);
        assert_eq!(after.entries, before.entries);
        assert!(conversation.timeline.is_empty());
        assert!(conversation.activities.is_empty());
        assert_eq!(conversation.phase, ConversationPhase::Streaming);
        assert!(p.turn.is_none());
    }
}

#[test]
fn internal_hook_classification_does_not_suppress_unknown_hooks_or_foreign_threads() {
    let mut p = projection();
    for event_name in [
        Value::Null,
        json!("PreToolUse"),
        json!("preToolUseExtra"),
        json!("PostToolUse"),
        json!("postToolUseExtra"),
        json!("UserPromptSubmit"),
        json!("usePromptSubmit"),
        json!("userPromptSubmitExtra"),
        json!("Stop"),
        json!("stopExtra"),
        json!("future"),
    ] {
        let mut raw = hook("other", json!("turn"), "running");
        raw["run"]["eventName"] = event_name;
        assert!(
            matches!(p.notification("hook/started", &raw).unwrap().as_slice(),
            [SessionEvent::Unknown { raw: evidence, .. }] if evidence == &raw)
        );
    }
    for event_name in ["preToolUse", "postToolUse", "userPromptSubmit", "stop"] {
        let mut foreign = hook("foreign", json!("turn"), "running");
        foreign["run"]["eventName"] = json!(event_name);
        foreign["threadId"] = json!("other");
        assert!(p.notification("hook/started", &foreign).is_err());
    }
    assert!(p.history(None).unwrap().hooks.is_empty());
}

#[test]
fn hook_timeout_is_one_observation_not_a_tool_failure_or_turn_settlement() {
    let mut p = projection();
    let started = hook("pre:call", json!("turn"), "running");
    let events = p.notification("hook/started", &started).unwrap();
    assert!(
        matches!(events.as_slice(), [SessionEvent::HookRetentionUpdated(_), SessionEvent::HookObserved(observed)]
        if observed.state == HookState::Running && observed.live)
    );
    assert!(p.turn.is_none(), "hooks do not start or rejoin turns");
    assert!(p.notification("hook/started", &started).unwrap().is_empty());
    let mut ended = hook("pre:call", json!("turn"), "failed");
    ended["run"]["durationMs"] = json!(10001);
    ended["run"]["completedAt"] = json!(110);
    ended["run"]["entries"] = json!([{"kind":"error","text":"hook timed out after 10s"}]);
    let final_events = p.notification("hook/completed", &ended).unwrap();
    assert!(
        matches!(final_events.as_slice(), [SessionEvent::HookRetentionUpdated(_), SessionEvent::HookObserved(observed)]
        if observed.state == HookState::Failed && observed.duration == Some(std::time::Duration::from_millis(10001)))
    );
    let mut conversation = octarium_domain::ConversationState::default();
    conversation.phase = ConversationPhase::Streaming;
    for event in events.into_iter().chain(final_events) {
        conversation.apply(event);
    }
    assert_eq!(conversation.timeline.len(), 1);
    assert!(
        conversation.activities.is_empty(),
        "no tool outcome comes from a hook"
    );
    assert_eq!(conversation.phase, ConversationPhase::Streaming);
    assert!(p.notification("hook/completed", &ended).unwrap().is_empty());
    assert!(matches!(
        p.notification("hook/started", &started).unwrap().as_slice(),
        [SessionEvent::Unknown { .. }]
    ));
    assert!(p.history(None).unwrap().entries.is_empty());
    assert_eq!(p.history(None).unwrap().hooks.len(), 1);
}

#[test]
fn published_hook_events_update_the_same_row_without_owning_the_turn() {
    for event_name in [
        "preModelRequest",
        "postModelRequest",
        "permissionRequest",
        "preCompact",
        "postCompact",
        "sessionStart",
        "sessionEnd",
        "subagentStart",
        "subagentStop",
        "interrupt",
    ] {
        let mut p = projection();
        let mut state = octarium_domain::ConversationState::default();
        state.phase = ConversationPhase::Streaming;
        let mut started = hook("same-run", json!("turn"), "running");
        started["run"]["eventName"] = json!(event_name);
        let mut completed = started.clone();
        completed["run"]["status"] = json!("completed");
        completed["run"]["completedAt"] = json!(101);
        completed["run"]["durationMs"] = json!(1000);
        for (method, raw, expected) in [
            ("hook/started", &started, HookState::Running),
            ("hook/completed", &completed, HookState::Completed),
        ] {
            let events = p.notification(method, raw).unwrap();
            assert!(events.iter().any(|event| matches!(event, SessionEvent::HookObserved(observed) if observed.event_name == event_name && observed.state == expected)));
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::Unknown { .. }))
            );
            for event in events {
                state.apply(event);
            }
            assert_eq!(state.timeline.len(), 1, "{event_name}");
            assert_eq!(state.phase, ConversationPhase::Streaming);
            assert!(state.activities.is_empty());
            assert!(p.turn.is_none());
        }
        assert!(
            p.notification("hook/completed", &completed)
                .unwrap()
                .is_empty()
        );
        assert_eq!(p.history(None).unwrap().hooks.len(), 1);
    }
}

#[test]
fn hook_identity_is_scoped_and_history_running_is_only_last_observed() {
    let mut p = projection();
    for turn in [Value::Null, json!("one"), json!("two")] {
        assert!(
            matches!(p.notification("hook/started", &hook("same", turn, "running")).unwrap().as_slice(),
            [SessionEvent::HookRetentionUpdated(_), SessionEvent::HookObserved(hook)] if hook.live)
        );
    }
    let batch = p.history(None).unwrap();
    assert_eq!(batch.hooks.len(), 3);
    assert!(
        batch
            .hooks
            .iter()
            .all(|hook| !hook.live && hook.state == HookState::Running)
    );
    assert_eq!(
        batch
            .hooks
            .iter()
            .map(|hook| &hook.id)
            .collect::<HashSet<_>>()
            .len(),
        3
    );
    assert!(batch.entries.is_empty());
    assert_eq!(batch.leaf_id, None);
    assert!(
        p.records.is_empty(),
        "observations do not create native items"
    );
    assert!(
        p.notification("hook/started", &hook("same", json!("one"), "running"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn malformed_future_and_conflicting_hooks_keep_source_evidence() {
    let mut p = projection();
    for (field, value) in [
        ("status", json!("future")),
        ("handlerType", json!("future")),
        ("entries", json!([{"kind":"future","text":"keep"}])),
        ("durationMs", json!(-1)),
    ] {
        let mut raw = hook("bad", json!("turn"), "failed");
        raw["run"][field] = value;
        assert!(
            matches!(p.notification("hook/completed", &raw).unwrap().as_slice(),
            [SessionEvent::Unknown { raw: evidence, .. }] if evidence == &raw)
        );
    }
    assert!(p.history(None).unwrap().hooks.is_empty());
    let done = hook("done", json!("turn"), "blocked");
    p.notification("hook/completed", &done).unwrap();
    let conflicting = hook("done", json!("turn"), "completed");
    assert!(matches!(
        p.notification("hook/completed", &conflicting)
            .unwrap()
            .as_slice(),
        [SessionEvent::Unknown { .. }]
    ));
    assert_eq!(p.history(None).unwrap().hooks[0].state, HookState::Blocked);
    let mut foreign = hook("foreign", json!("turn"), "running");
    foreign["threadId"] = json!("other");
    assert!(p.notification("hook/started", &foreign).is_err());
}

#[test]
fn hook_capacity_refusal_preserves_all_active_observations() {
    let mut p = projection();
    for id in 0..128 {
        p.notification(
            "hook/started",
            &hook(&format!("live-{id}"), json!("turn"), "running"),
        )
        .unwrap();
    }
    let before = p.history(None).unwrap();
    let overflow = p
        .notification("hook/started", &hook("overflow", json!("turn"), "running"))
        .unwrap();
    assert!(
        matches!(overflow.as_slice(), [SessionEvent::HookRetentionUpdated(retained)] if retained.omitted_observations == 1)
    );
    let after = p.history(None).unwrap();
    assert_eq!(after.hooks, before.hooks);
    assert_eq!(after.entries, before.entries);
    assert_eq!(after.leaf_id, before.leaf_id);
    assert_eq!(p.history(None).unwrap().hooks.len(), 128);
}

#[test]
fn native_tool_status_is_not_inferred_from_missing_or_future_payload_fields() {
    for status in [Value::Null, json!("future"), json!("inProgress")] {
        let item = json!({"type":"commandExecution","status":status,"command":"fixture"});
        assert!(crate::tools::CompletedTool::parse(&item).is_err());
        assert!(crate::tools::messages(&item, "id", None).is_none());
    }
    let item = json!({"type":"webSearch","query":"fixture"});
    assert_eq!(crate::tools::presentation(&item).state, None);
    assert!(
        matches!(crate::tools::started(&item, "id").unwrap().as_slice(),
        [SessionEvent::ToolStart { .. }, SessionEvent::ToolPresentationUpdated { presentation, .. }, SessionEvent::ToolOutputUpdated { final_output: false, .. }]
        if presentation.state == Some(ActivityState::Running))
    );
    assert!(matches!(
        crate::tools::CompletedTool::parse(&item)
            .unwrap()
            .unwrap()
            .events(&item, "id"),
        [
            SessionEvent::ToolPresentationUpdated { .. },
            SessionEvent::ToolOutputUpdated {
                final_output: true,
                ..
            },
            SessionEvent::ToolEnd {
                state: ActivityState::Succeeded,
                ..
            }
        ]
    ));
    let mut future = item;
    future["status"] = json!("future");
    assert!(
        crate::tools::CompletedTool::parse(&future)
            .unwrap()
            .is_none()
    );
}

#[test]
fn internal_hooks_are_excluded_from_history_and_public_retention_defensively() {
    let mut p = projection();
    for event_name in ["preToolUse", "postToolUse", "userPromptSubmit", "stop"] {
        let mut raw = hook(event_name, json!("turn"), "completed");
        raw["run"]["eventName"] = json!(event_name);
        p.hooks.push(raw);
    }
    let history = p.history(None).unwrap();
    assert!(history.hooks.is_empty());
    assert!(history.hook_retention.unwrap().retained_ids.is_empty());
}

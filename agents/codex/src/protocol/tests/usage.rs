use morino_domain::{ConversationState, HistoryApplyMode};

use super::*;

fn usage() -> Value {
    json!({"threadId":"thread","turnId":"turn","tokenUsage":{
        "last":{"inputTokens":20,"cachedInputTokens":5,"outputTokens":8,"reasoningOutputTokens":3,"totalTokens":28},
        "total":{"inputTokens":200,"cachedInputTokens":50,"outputTokens":80,"reasoningOutputTokens":30,"totalTokens":280},
        "modelContextWindow":1000}})
}
fn completed(projection: &mut Projection) {
    projection
        .notification(
            "item/completed",
            &json!({"threadId":"thread","turnId":"turn",
        "item":{"id":"user","type":"userMessage","content":[{"type":"text","text":"hello"}]}}),
        )
        .unwrap();
    projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap();
}

#[test]
fn usage_updates_context_without_chat_rows_and_is_retained_in_current_history() {
    let mut projection = projection();
    completed(&mut projection);
    let params = usage();
    let mut state = ConversationState::default();
    for event in projection
        .notification("thread/tokenUsage/updated", &params)
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(
        state.context_tokens,
        Some(28),
        "latest usage, never cumulative or double-counted cache/reasoning"
    );
    let reported = state.usage.as_ref().unwrap();
    assert_eq!(reported.total.total, 280);
    assert_eq!(reported.last.cached_input, 5);
    assert_eq!(reported.last.reasoning_output, 3);
    assert_eq!(reported.model.as_deref(), Some("fixture-model"));
    assert!(state.timeline.is_empty());
    assert!(
        projection.turn.is_none(),
        "usage is not execution authority"
    );
    let mut replay = ConversationState::default();
    replay.apply_history_batch(projection.history(None).unwrap(), HistoryApplyMode::Full);
    assert_eq!(replay.context_tokens, Some(28));
    assert_eq!(replay.usage.as_ref().unwrap().total.total, 280);
    assert_eq!(replay.timeline.len(), 1, "usage must not add a chat row");
}

#[test]
fn public_history_does_not_invent_usage_or_accept_historical_occupancy() {
    let mut hydrated = projection();
    for id in ["turn", "next"] {
        hydrated
            .hydrate_terminal_turn(&json!({"id":id,"status":"completed"}))
            .unwrap();
        hydrated
            .hydrate_record(&json!({"turnId":id,
            "item":{"id":"input","type":"userMessage","content":[]}}))
            .unwrap();
    }
    for id in ["turn", "next"] {
        let mut replay = usage();
        replay["turnId"] = json!(id);
        assert!(
            hydrated
                .notification("thread/tokenUsage/updated", &replay)
                .unwrap()
                .is_empty()
        );
        assert!(hydrated.history(None).unwrap().usage.is_none());
    }
    hydrated
        .accepted_turn(&json!({"turn":{"id":"live"}}))
        .unwrap();
    let mut live = usage();
    live["turnId"] = json!("live");
    assert!(matches!(
        hydrated
            .notification("thread/tokenUsage/updated", &live)
            .unwrap()
            .as_slice(),
        [SessionEvent::UsageUpdated(_)]
    ));
    let reported = hydrated.history(None).unwrap().usage.unwrap();
    assert_eq!(reported.total.total, 280);
    assert_eq!(reported.context_tokens, Some(28));
    assert_eq!(reported.context_window, Some(1000));
}

#[test]
fn malformed_counts_and_foreign_usage_do_not_replace_valid_facts() {
    let mut projection = projection();
    completed(&mut projection);
    projection
        .notification("thread/tokenUsage/updated", &usage())
        .unwrap();
    for (field, value) in [
        ("inputTokens", json!(-1)),
        ("totalTokens", json!(u64::MAX)),
        ("cachedInputTokens", Value::Null),
    ] {
        let mut params = usage();
        params["tokenUsage"]["last"][field] = value;
        assert!(matches!(
            projection
                .notification("thread/tokenUsage/updated", &params)
                .unwrap()
                .as_slice(),
            [SessionEvent::Unknown { .. }]
        ));
        assert_eq!(
            projection
                .history(None)
                .unwrap()
                .usage
                .unwrap()
                .context_tokens,
            Some(28)
        );
    }
    let mut foreign = usage();
    foreign["threadId"] = json!("other");
    assert!(
        projection
            .notification("thread/tokenUsage/updated", &foreign)
            .is_err()
    );
}

#[test]
fn usage_is_bounded_outside_history_capacity_and_does_not_accumulate() {
    let mut projection = projection();
    completed(&mut projection);
    let entries = projection.history.len();
    let bytes = projection.history_bytes;
    for count in 0..4200 {
        let mut params = usage();
        params["tokenUsage"]["total"]["totalTokens"] = json!(count);
        projection
            .notification("thread/tokenUsage/updated", &params)
            .unwrap();
    }
    assert_eq!(projection.history.len(), entries);
    assert_eq!(projection.history_bytes, bytes);
    assert_eq!(
        projection.history(None).unwrap().usage.unwrap().total.total,
        4199
    );
    let mut state = ConversationState::default();
    let event = SessionEvent::UsageUpdated(projection.usage.clone().unwrap());
    state.apply(event.clone());
    state.apply(event);
    assert_eq!(state.usage.unwrap().total.total, 4199);
}

#[test]
fn usage_identity_belongs_to_its_turn_and_late_old_turn_cannot_win() {
    let mut projection = projection();
    completed(&mut projection);
    projection.selection.model.as_mut().unwrap().id = "next-model".into();
    projection
        .notification("thread/tokenUsage/updated", &usage())
        .unwrap();
    assert_eq!(
        projection.usage.as_ref().unwrap().model.as_deref(),
        Some("fixture-model")
    );
    projection
        .accepted_turn(&json!({"turn":{"id":"next"}}))
        .unwrap();
    let mut next = usage();
    next["turnId"] = json!("next");
    next["tokenUsage"]["total"]["totalTokens"] = json!(560);
    projection
        .notification("thread/tokenUsage/updated", &next)
        .unwrap();
    assert!(
        projection
            .notification("thread/tokenUsage/updated", &usage())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        projection.usage.as_ref().unwrap().model.as_deref(),
        Some("next-model")
    );
    assert_eq!(projection.usage.as_ref().unwrap().total.total, 560);
}

//! Producer durations are typed facts, never inferred from message adjacency.
use std::time::Duration;

use octarium_domain::{
    ConversationState, HistoryApplyMode, TimelineItem, session::message::MessageDuration,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, decode_record, normalize_message},
};
use serde_json::{Value, json};

fn apply(state: &mut ConversationState, raw: Value) {
    let DecodedRecord::Event(event) = decode_record(raw) else {
        panic!("event")
    };
    state.apply(*event);
}

#[test]
fn source_duration_normalizes_tool_and_response_scopes_and_preserves_original() {
    for (role, expected) in [
        (
            "assistant",
            Some(MessageDuration::Response(Duration::from_millis(57321))),
        ),
        (
            "toolResult",
            Some(MessageDuration::ToolExecution(Duration::from_millis(57321))),
        ),
        ("custom", None),
        ("user", None),
        ("system", None),
        ("future", None),
    ] {
        let raw = json!({"role":role,"durationMs":57321,"content":"exact source"});
        let message = normalize_message(raw.clone());
        assert_eq!(message.reported_duration, expected, "{role}");
        assert_eq!(message.raw, raw);
    }
    for bad in [
        Value::Null,
        json!(-1),
        json!(1.25),
        json!("57"),
        json!(true),
        json!({}),
        json!([]),
    ] {
        let raw = json!({"role":"toolResult","durationMs":bad,"content":"keep"});
        let message = normalize_message(raw.clone());
        assert!(message.reported_duration.is_none());
        assert_eq!(message.raw, raw);
    }
    assert_eq!(
        normalize_message(json!({"role":"toolResult","durationMs":0})).reported_duration,
        Some(MessageDuration::ToolExecution(Duration::ZERO))
    );
    assert!(
        normalize_message(json!({"role":"assistant","timestamp":1}))
            .reported_duration
            .is_none()
    );
}

#[test]
fn source_duration_saved_append_and_live_message_paths_agree() {
    let raw = json!({"role":"toolResult","toolCallId":"call","toolName":"read","content":"exact\n  output","durationMs":17});
    let entry = json!({"type":"message","id":"result","message":raw});
    for mode in ["history", "append", "message"] {
        let mut state = ConversationState::default();
        match mode {
            "history" => {
                state.apply_history_batch(
                    decode_history_batch(json!({"entries":[entry],"leafId":"result"})),
                    HistoryApplyMode::Full,
                );
            }
            "append" => apply(&mut state, json!({"type":"entry_appended","entry":entry})),
            _ => apply(&mut state, json!({"type":"message_end","message":raw})),
        }
        let (TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)) =
            &state.timeline[0]
        else {
            panic!("result")
        };
        assert_eq!(
            message.reported_duration,
            Some(MessageDuration::ToolExecution(Duration::from_millis(17)))
        );
        assert_eq!(message.raw, raw);
        assert!(
            state.tool_timings.is_empty(),
            "source execution is not a local observation"
        );
    }
}

#[test]
fn source_duration_tool_end_uses_top_level_fact_not_nested_output_or_timestamp() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        json!({"type":"tool_execution_start","toolCallId":"call","toolName":"read","args":{}}),
    );
    apply(
        &mut state,
        json!({"type":"tool_execution_end","toolCallId":"call","toolName":"read","durationMs":57321,
        "result":{"durationMs":999,"timestamp":123,"content":[{"type":"text","text":"output"}]},"isError":false}),
    );
    assert_eq!(
        state.activities["call"].execution_duration,
        Some(Duration::from_millis(57321))
    );
    assert!(state.tool_timings.is_empty());
    apply(
        &mut state,
        json!({"type":"tool_execution_start","toolCallId":"call","toolName":"read","args":{}}),
    );
    assert!(
        state.activities["call"].execution_duration.is_none(),
        "new start does not inherit old completion"
    );
    apply(
        &mut state,
        json!({"type":"tool_execution_end","toolCallId":"call","toolName":"other","durationMs":99,"result":{}}),
    );
    assert!(
        state.activities["call"].execution_duration.is_none(),
        "different tool cannot borrow duration by ID alone"
    );
}

use octarium_domain::session::{
    activity::ActivityState,
    conversation::ConversationPhase,
    message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
    projection::{ConversationState, StreamingBlock},
};
use octarium_pi::protocol::PiEvent;
use serde_json::json;

#[test]
fn reducer_assembles_content_by_index_and_accepts_authoritative_end() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::MessageStart {
        message: NormalizedMessage::new(MessageRole::Assistant, Vec::new(), json!({})),
    });
    state.apply(PiEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: "Hel".into(),
        },
    });
    state.apply(PiEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 1,
            delta: "plan".into(),
        },
    });
    state.apply(PiEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: "lo".into(),
        },
    });
    assert_eq!(
        state.streaming.as_ref().unwrap().blocks.get(&0),
        Some(&StreamingBlock::Text("Hello".into()))
    );

    state.apply(PiEvent::MessageEnd {
        message: NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text("Hello!".into())],
            json!({"role":"assistant"}),
        ),
    });
    assert!(state.streaming.is_none());
    assert_eq!(state.timeline.len(), 1);
}

#[test]
fn tool_progress_replaces_cumulative_payload_and_correlates_by_id_and_name() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-1".into(),
        tool_name: "bash".into(),
        args: json!({"command":"ls"}),
    });
    state.apply(PiEvent::ToolUpdate {
        tool_call_id: "call-1".into(),
        tool_name: "bash".into(),
        partial_result: json!({"content":"second cumulative value"}),
    });
    assert_eq!(
        state.activities["call-1"].latest,
        Some(json!({"content":"second cumulative value"}))
    );

    let mut result = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("done".into())],
        json!({"role":"toolResult", "toolCallId":"call-1", "toolName":"bash"}),
    );
    result.tool_call_id = Some("call-1".into());
    result.tool_name = Some("bash".into());
    state.apply(PiEvent::MessageEnd { message: result });
    assert_eq!(state.activities["call-1"].state, ActivityState::Succeeded);
}

#[test]
fn block_end_replaces_the_assembled_delta() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: "partial".into(),
        },
    });
    state.apply(PiEvent::MessageUpdate {
        delta: MessageDelta::TextEnd {
            index: 0,
            content: "authoritative".into(),
        },
    });
    assert_eq!(
        state.streaming.unwrap().blocks.get(&0),
        Some(&StreamingBlock::Text("authoritative".into()))
    );
}

#[test]
fn compaction_end_distinguishes_retry_abort_and_success() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::CompactionStart { raw: json!({}) });
    state.apply(PiEvent::CompactionEnd {
        result: None,
        aborted: false,
        will_retry: true,
        error_message: Some("retry".into()),
        raw: json!({}),
    });
    assert_eq!(state.phase, ConversationPhase::Retrying);
    assert_eq!(state.activities["compaction"].state, ActivityState::Queued);

    state.apply(PiEvent::CompactionEnd {
        result: None,
        aborted: true,
        will_retry: false,
        error_message: None,
        raw: json!({}),
    });
    assert_eq!(
        state.activities["compaction"].state,
        ActivityState::Cancelled
    );

    // A cancelled operation is terminal. Success belongs to a new start.
    state.apply(PiEvent::CompactionStart { raw: json!({}) });
    state.apply(PiEvent::CompactionEnd {
        result: Some(json!({"summary":"done"})),
        aborted: false,
        will_retry: false,
        error_message: None,
        raw: json!({}),
    });
    assert_eq!(
        state.activities["compaction"].state,
        ActivityState::Succeeded
    );
}

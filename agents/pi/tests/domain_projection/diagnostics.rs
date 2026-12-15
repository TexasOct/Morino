use octarium_domain::session::{
    conversation::{ConversationPhase, HistoryApplyMode, TimelineItem},
    projection::ConversationState,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, PiEvent, decode_record, normalize_message},
};
use serde_json::json;

#[test]
fn provider_error_survives_settlement_until_a_new_attempt() {
    let mut state = ConversationState::default();
    let DecodedRecord::Event(event) = decode_record(json!({
        "type":"message_end",
        "message":{"role":"assistant","content":[{"type":"thinking","thinking":""}],
            "stopReason":"error","errorMessage":"Upstream HTTP/2 stream failed"}
    })) else {
        panic!("message end must decode as an event");
    };
    state.apply(*event);
    assert_eq!(state.phase, ConversationPhase::Failed);
    state.apply(PiEvent::AgentSettled);
    assert_eq!(state.phase, ConversationPhase::Failed);
    assert!(!state.blocks_archive());
    assert!(state.is_idle());

    state.apply(PiEvent::RetryStart { raw: json!({}) });
    assert_eq!(state.phase, ConversationPhase::Retrying);
    state.apply(PiEvent::AgentStart);
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(
            json!({"role":"assistant","content":"recovered","stopReason":"stop"}),
        ),
    });
    state.apply(PiEvent::AgentSettled);
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert_eq!(state.timeline.len(), 2);
}

#[test]
fn historical_errors_preserve_text_without_overwriting_current_phase() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::AgentStart);
    state.apply_history_batch(
        decode_history_batch(json!({"leafId":"success","entries":[
            {"type":"message","id":"failure","message":{"role":"assistant","content":[],
                "stopReason":"error","errorMessage":"old failure"}},
            {"type":"message","id":"success","message":{"role":"assistant","content":"done","stopReason":"stop"}}
        ]})),
        HistoryApplyMode::Full,
    );
    assert_eq!(state.phase, ConversationPhase::Streaming);
    let TimelineItem::HistoryMessage(message) = &state.timeline[0] else {
        unreachable!()
    };
    assert_eq!(message.error_message.as_deref(), Some("old failure"));
    state.apply(PiEvent::AgentSettled);
    assert_eq!(state.phase, ConversationPhase::Settled);
}

#[test]
fn terminal_compaction_error_is_visible_but_retry_and_abort_are_not_failures() {
    for (aborted, will_retry) in [(false, false), (false, true), (true, false)] {
        let mut state = ConversationState::default();
        state.apply(PiEvent::CompactionStart { raw: json!({}) });
        state.apply(PiEvent::CompactionEnd {
            result: None,
            aborted,
            will_retry,
            error_message: Some("\tcompaction failed\n".into()),
            raw: json!({}),
        });
        if !aborted && !will_retry {
            assert_eq!(state.phase, ConversationPhase::Failed);
            assert!(
                matches!(&state.timeline[..], [TimelineItem::Compaction(item)]
                if item.state == octarium_domain::ActivityState::Failed && item.error.as_deref() == Some("\tcompaction failed\n"))
            );
            state.apply(PiEvent::AgentSettled);
            assert_eq!(state.phase, ConversationPhase::Failed);
        } else {
            assert!(
                matches!(&state.timeline[..], [TimelineItem::Compaction(item)]
                if item.state == if aborted { octarium_domain::ActivityState::Cancelled } else { octarium_domain::ActivityState::Queued })
            );
            assert_ne!(state.phase, ConversationPhase::Failed);
        }
    }
}

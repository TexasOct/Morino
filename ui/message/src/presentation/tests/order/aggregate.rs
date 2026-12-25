//! A result atom can own several sparse blocks under one source identity.
use morino_domain::session::provenance::StreamEpoch;

use super::*;

#[test]
fn anonymous_result_uses_earliest_contributing_sequence_not_last_block() {
    for sequences in [
        vec![(2, 40), (8, 20)],
        vec![(2, 20), (8, 40)],
        vec![(8, 20)],
    ] {
        let mut state = ConversationState::default();
        let mut result = NormalizedMessage::new(MessageRole::ToolResult, vec![], json!({}));
        result.tool_call_id = Some("original".into());
        result.tool_name = Some("read".into());
        state.apply(SessionEvent::MessageStart { message: result });
        let draft = state.streaming.as_mut().unwrap();
        draft.blocks = BTreeMap::from([
            (2, ContentBlock::Text("early output".into())),
            (8, ContentBlock::Text("later output".into())),
        ])
        .into();
        state.apply(SessionEvent::ToolStart {
            tool_call_id: "independent".into(),
            tool_name: "read".into(),
            args: json!({"path":"other"}),
        });
        state
            .activities
            .get_mut("independent")
            .unwrap()
            .start_sequence = Some(30);
        let metadata = state.streaming.as_mut().unwrap().message.as_mut().unwrap();
        metadata.observation_sequence = None;
        metadata.block_sequences = sequences.into_iter().collect();
        let epoch = StreamEpoch {
            epoch: 12,
            generation: Some(1),
            producer_message_id: None,
            role: MessageRole::ToolResult,
            tool_call_id: Some("original".into()),
            tool_name: Some("read".into()),
            is_error: false,
        };
        let mut p = Presentation::default();
        let mut input = observed(&state, 1);
        input.active = Some(&epoch);
        p.update_read(input, |_, _| true);
        let order = p.native_stream_order(input);
        assert_eq!(order.len(), 1, "aggregate shares one source key");
        assert_eq!(
            order.values().next(),
            Some(&Some(20)),
            "minimum known contributing sequence survives missing/later sparse blocks"
        );
        let result = p.rows.iter().position(|r| matches!(&r.body, DisplayBody::Information(i) if i.sections.iter().any(|s| s.contents.iter().any(|c| c.text.contains("early output"))))).unwrap();
        let tool = p.rows.iter().position(|r| matches!(&r.body, DisplayBody::Information(i) if i.sections.iter().any(|s| s.contents.iter().any(|c| c.text.contains("other"))))).unwrap();
        assert!(result < tool, "result started before independent tool");
    }
}

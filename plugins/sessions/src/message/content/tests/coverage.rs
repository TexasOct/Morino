//! Consumer controls use neutral facts, deliberately unrelated source shapes.
use morino_domain::session::message::{
    ContentBlock, MessageRole, NormalizedMessage, PayloadCoverage,
};
use serde_json::json;

use super::super::{Content, metadata};

#[test]
fn neutral_coverage_controls_display_without_decoding_source_fields() {
    let source = json!({"differentAgent":{"chunks":["kept"]},"content":"not a Pi block"});
    let mut message = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("  source text\n\tkept\n".into())],
        source.clone(),
    );
    message.coverage = PayloadCoverage::normalized(vec![json!({"opaque":[1,2]})]);
    let prepared = metadata(&message);
    assert!(!prepared.owns_payload);
    assert_eq!(prepared.contents.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&prepared[0].text).unwrap(),
        json!({"opaque":[1,2]})
    );
    assert_eq!(
        Content::blocks(&message.blocks, false)[0].text.as_ref(),
        "  source text\n\tkept\n"
    );
    assert_eq!(message.raw, source);

    message.coverage = PayloadCoverage::source_envelope();
    let prepared = metadata(&message);
    assert!(prepared.owns_payload);
    assert_eq!(prepared.contents.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&prepared[0].text).unwrap(),
        source
    );
    assert_eq!(
        message.blocks.len(),
        1,
        "preparing a view never mutates source facts"
    );
}

#[test]
fn unproven_user_and_assistant_payloads_remain_inspectable() {
    use std::collections::BTreeMap;

    use morino_domain::{ConversationPhase, TimelineItem};

    use crate::message::{
        input::{TranscriptRead, TranscriptRevision},
        presentation::{DisplayBody, Presentation},
    };
    for role in [MessageRole::User, MessageRole::Assistant] {
        let raw = json!({"differentAgent":{"future":[1,2]}});
        let mut message = NormalizedMessage::new(role, vec![], raw.clone());
        message.coverage = PayloadCoverage::source_envelope();
        let timeline = [TimelineItem::Message(message)];
        let activities = BTreeMap::new();
        let input = TranscriptRead::new(
            &timeline,
            None,
            false,
            &ConversationPhase::Settled,
            &activities,
            TranscriptRevision::Canonical(1),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        );
        let mut presentation = Presentation::default();
        presentation.update_read(input, |_, _| true);
        let DisplayBody::Information(info) = &presentation.rows[0].body else {
            panic!("inspectable source")
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&info.sections[0].contents[0].text).unwrap(),
            raw
        );
    }
}

#[test]
fn neutral_message_constructor_does_not_interpret_a_pi_shaped_json_value() {
    let message = NormalizedMessage::new(
        MessageRole::Custom("other-source".into()),
        vec![ContentBlock::Text("explicit neutral content".into())],
        json!({"content":[{"type":"future"}],"customType":"not-dispatch"}),
    );
    assert!(!metadata(&message).owns_payload);
    assert!(metadata(&message).is_empty());
}

//! Agent-neutral display facts, with no producer DTO or JSON classification.
use super::*;
use crate::{
    domain::{
        ConversationPhase, TimelineItem,
        session::message::{
            ContentBlock, MessageNotice, MessageNoticeFact, MessageNoticeKind, NormalizedMessage,
        },
    },
    presentation::Presentation,
    transcript_input::{TranscriptRead, TranscriptRevision},
};

fn project(message: NormalizedMessage) -> Vec<TranscriptRow> {
    // `WireNormalizedMessage` re-exports the domain message, so the wire shape is
    // exercised by a serde round trip rather than a type conversion.
    let message = serde_json::from_value::<octarium_domain::session::message::NormalizedMessage>(
        serde_json::to_value(&message).unwrap(),
    )
    .unwrap();
    let timeline = [TimelineItem::Message(message)];
    let mut presentation = Presentation::default();
    let activities = std::collections::BTreeMap::new();
    presentation.update_read(
        TranscriptRead::new(
            &timeline,
            None,
            false,
            &ConversationPhase::Settled,
            &activities,
            TranscriptRevision::Canonical(0),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            None,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    canonical_children(rows::project(
        435,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    ))
}

#[test]
fn notice_rendering_accepts_neutral_metadata_without_any_native_producer_structure() {
    for (kind, title) in [
        (MessageNoticeKind::Info, "Info"),
        (MessageNoticeKind::Attention, "Attention required"),
        (MessageNoticeKind::LongRunning, "Long-running notice"),
        (MessageNoticeKind::Result, "Result notice"),
        (MessageNoticeKind::DeliveryFailed, "Delivery failed"),
        (MessageNoticeKind::DeliveryPartial, "Partially delivered"),
        (MessageNoticeKind::DeliveryRecovered, "Delivery recovered"),
    ] {
        let source = "Backend text with no native notice envelope.\n  **literal**\n";
        let mut message = NormalizedMessage::new(
            MessageRole::Custom("other-backend-event".into()),
            vec![ContentBlock::Text(source.into())],
            serde_json::Value::Null,
        );
        message.notice = Some(MessageNotice {
            kind,
            summary: vec![MessageNoticeFact::Text("External subject".into())],
        });
        let rows = project(message);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.title, title);
        assert_eq!(row.summary, "External subject");
        assert!(row.compact_info && row.disclosure);
        assert!(!row.group && !row.error);
        assert_eq!(row.activity_state, None);
        assert!(row.status.is_empty());
        assert_eq!(row.sections.len(), 1);
        assert_eq!(row.sections[0].text.as_ref(), source);
        assert_eq!(row.sections[0].kind, ReadingKind::Plain);
    }
}

#[test]
fn plain_messages_need_no_notice_schema_and_producer_looking_text_is_not_classified() {
    let source = "Subagent needs attention: scout\n<pi_subagents_notice>\n  original text\n";
    let plain = NormalizedMessage::new(
        MessageRole::Custom("other-backend-event".into()),
        vec![ContentBlock::Text(source.into())],
        serde_json::Value::Null,
    );
    assert!(plain.notice.is_none());
    let rows = project(plain);
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].activity_visual, ActivityVisual::Notice);
    assert_eq!(rows[0].sections[0].text.as_ref(), source);

    let markdown = "## Ordinary reply\n\n- **Markdown** stays prose\n";
    let rows = project(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(markdown.into())],
        serde_json::Value::Null,
    ));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].presentation, RowPresentation::Assistant);
    assert_eq!(rows[0].sections[0].kind, ReadingKind::Markdown);
    assert_eq!(rows[0].sections[0].text.as_ref(), markdown);
}

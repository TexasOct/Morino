use morino_domain::session::{history::EntryMeta, message::MessageTimestamp};
use morino_plugin_sdk::i18n::format::SentAt;

use super::*;

#[test]
fn canonical_send_time_uses_unique_exact_entry_id_and_refreshes_without_rekey() {
    let mut user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("raw source".into())],
        json!({"timestamp":"not authority"}),
    );
    user.source_entry_id = Some("user-entry".into());
    let timeline = vec![TimelineItem::Message(user)];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    let entries = vec![EntryMeta::new(
        Some("user-entry".into()),
        None,
        Some("2026-11-12T23:05:00Z".into()),
        json!({}),
    )];
    assert!(presentation.update_read(
        read(&timeline, &activities).with_history_entries(&entries),
        |_, _| true
    ));
    let key = presentation.rows[0].key;
    assert_eq!(
        presentation.rows[0].sent_at,
        SentAt::parse("2026-11-12T23:05:00Z")
    );
    assert!(!presentation.update_read(
        read(&timeline, &activities).with_history_entries(&entries),
        |_, _| true
    ));
    for entries in [
        vec![],
        vec![EntryMeta::new(
            Some("other".into()),
            None,
            Some("2026-11-12T23:05:00Z".into()),
            json!({}),
        )],
        vec![EntryMeta::new(
            Some("user-entry".into()),
            None,
            None,
            json!({}),
        )],
        vec![EntryMeta::new(
            Some("user-entry".into()),
            None,
            Some("invalid".into()),
            json!({}),
        )],
        vec![entries[0].clone(), entries[0].clone()],
    ] {
        presentation.update_read(
            read(&timeline, &activities).with_history_entries(&entries),
            |_, _| true,
        );
        assert_eq!(presentation.rows[0].sent_at, None);
        assert_eq!(presentation.rows[0].key, key);
    }
    assert!(presentation.update_read(
        read(&timeline, &activities).with_history_entries(&entries),
        |_, _| true
    ));
    assert_eq!(
        presentation.rows[0].sent_at,
        SentAt::parse("2026-11-12T23:05:00Z")
    );
    assert_eq!(presentation.rows[0].key, key);
}

#[test]
fn absent_canonical_id_and_nonuser_never_borrow_nearby_send_time() {
    let activities = BTreeMap::new();
    let entries = vec![EntryMeta::new(
        Some("nearby".into()),
        None,
        Some("2026-11-12T23:05:00Z".into()),
        json!({}),
    )];
    for role in [MessageRole::User, MessageRole::Assistant] {
        let mut message = NormalizedMessage::new(
            role.clone(),
            vec![ContentBlock::Text("body".into())],
            json!({}),
        );
        if role == MessageRole::Assistant {
            message.source_entry_id = Some("nearby".into());
        }
        let timeline = vec![TimelineItem::Message(message)];
        let mut presentation = Presentation::default();
        presentation.update_read(
            read(&timeline, &activities).with_history_entries(&entries),
            |_, _| true,
        );
        assert!(presentation.rows.iter().all(|row| row.sent_at.is_none()));
    }
}

#[test]
fn producer_message_time_precedes_entry_append_time() {
    let mut user = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    );
    user.source_entry_id = Some("user-entry".into());
    user.reported_at = Some(MessageTimestamp::from_millis(1_794_644_039_383));
    let timeline = vec![TimelineItem::Message(user)];
    let activities = BTreeMap::new();
    let entries = vec![EntryMeta::new(
        Some("user-entry".into()),
        None,
        Some("2026-11-14T08:14:02.000Z".into()),
        json!({}),
    )];
    let mut presentation = Presentation::default();
    presentation.update_read(
        read(&timeline, &activities).with_history_entries(&entries),
        |_, _| true,
    );
    assert_eq!(
        presentation.rows[0].sent_at,
        SentAt::from_millis(1_794_644_039_383)
    );
}

#[test]
fn tool_result_row_uses_the_producer_instant_not_its_call_or_entry() {
    let mut call = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "call-1".into(),
            name: "bash".into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    );
    call.reported_at = Some(MessageTimestamp::from_millis(1_794_644_030_000));
    let mut result = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("ok".into())],
        json!({}),
    );
    result.tool_call_id = Some("call-1".into());
    result.tool_name = Some("bash".into());
    result.reported_at = Some(MessageTimestamp::from_millis(1_794_644_040_000));
    let timeline = vec![TimelineItem::Message(call), TimelineItem::Message(result)];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    presentation.update_read(read(&timeline, &activities), |_, _| true);
    let row = presentation
        .rows
        .iter()
        .find(|row| {
            matches!(
                &row.body,
                DisplayBody::Information(info) if info.kind == InformationKind::Tool
            )
        })
        .expect("a tool row");
    assert_eq!(row.sent_at, SentAt::from_millis(1_794_644_040_000));
}

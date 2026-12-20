use octarium_domain::session::message as domain_message;

use super::*;

mod notice;

#[test]
fn streaming_blocks_keep_schema_19_json_bytes() {
    let payload = "你好🙂\r\n\t\0\"\\".repeat(500);
    let escaped = serde_json::to_string(&payload).unwrap();
    let mut stream = octarium_domain::session::projection::StreamingMessage::default();
    stream.blocks.extend([
        (2, domain_message::ContentBlock::Text(payload.clone())),
        (5, domain_message::ContentBlock::Thinking(payload.clone())),
        (
            12,
            domain_message::ContentBlock::ToolCall {
                id: "id".into(),
                name: "tool".into(),
                arguments: serde_json::json!({"known":true}).into(),
                argument_buffer: payload,
            },
        ),
        (
            18,
            domain_message::ContentBlock::Image {
                mime_type: Some("image/png".into()),
                data: None,
            },
        ),
        (
            25,
            domain_message::ContentBlock::Unknown(serde_json::json!([false, 17]).into()),
        ),
    ]);
    let expected = [
        r#"{"message":null,"closed":false,"state":null,"blocks":{"2":{"Text":"#,
        &escaped, r#"},"5":{"Thinking":"#, &escaped,
        r#"},"12":{"ToolCall":{"id":"id","name":"tool","arguments":{"known":true},"argument_buffer":"#,
        &escaped, r#"}},"18":{"Image":{"mime_type":"image/png","data":null}},"25":{"Unknown":[false,17]}},"tool_presentations":{},"result_presentation":null}"#,
    ].concat();
    assert_eq!(serde_json::to_vec(&stream).unwrap(), expected.as_bytes());
    let decoded: WireStreamingMessage = serde_json::from_slice(expected.as_bytes()).unwrap();
    assert_eq!(decoded, stream);
}

#[test]
fn transcript_roundtrips_through_owned_types() {
    let transcript = octarium_domain::session::provenance::TranscriptSnapshot {
        sources: 2,
        stream: 1,
        active: Some(octarium_domain::session::provenance::StreamEpoch {
            epoch: 4,
            generation: Some(9),
            producer_message_id: Some("message-4".into()),
            role: domain_message::MessageRole::Assistant,
            tool_call_id: None,
            tool_name: Some("read".into()),
            is_error: false,
        }),
        retained: None,
        completed: Vec::new(),
    };
    let encoded = serde_json::to_value(&transcript).unwrap();
    let decoded: WireTranscriptSnapshot = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.stream, 1);
    assert_eq!(decoded.active.as_ref().unwrap().epoch, 4);
}

#[test]
fn timeline_work_duration_preserves_wire_shape_and_bounds() {
    let item = WireTimelineItem::WorkDuration(std::time::Duration::from_millis(250));
    let encoded = serde_json::to_value(&item).unwrap();
    assert_eq!(
        encoded,
        serde_json::json!({"WorkDuration": {"elapsed_ms": 250}})
    );
    assert_eq!(
        serde_json::from_value::<WireTimelineItem>(encoded).unwrap(),
        item
    );
    let oversized = serde_json::json!({
        "WorkDuration": { "elapsed_ms": crate::clock::MAX_WIRE_ELAPSED_MS + 1 }
    });
    assert!(serde_json::from_value::<WireTimelineItem>(oversized).is_err());
}

fn snapshot_with_history(history_entries: Vec<WireEntryMetadata>) -> WireConversationSnapshot {
    WireConversationSnapshot {
        timeline: Vec::new(),
        work_completion: None,
        timeline_sequences: Vec::new(),
        suspended_streams: Vec::new(),
        hook_retention: None,
        plan: None,
        work_elapsed_ms: Some(WireElapsedMs::new(1_500).unwrap()),
        streaming: None,
        streaming_hidden: false,
        steering_queue: Vec::new(),
        follow_up_queue: Vec::new(),
        activities: BTreeMap::new(),
        tool_timings: BTreeMap::new(),
        pending_extension_request: None,
        extension_deadline_remaining_ms: Some(WireRemainingMs::new(2_500).unwrap()),
        extension_statuses: BTreeMap::new(),
        extension_widgets: BTreeMap::new(),
        subagents: None,
        subagent_observation: WireRetainedObservation::default(),
        subagent_protocol_error: None,
        session_liveness: None,
        subagent_status_uncertain: false,
        extension_title: None,
        phase: WireConversationPhase::Settled,
        last_entry_id: None,
        leaf_id: None,
        current_provider: None,
        current_model: None,
        current_thinking_level: None,
        context_tokens: None,
        usage: None,
        history_entries,
        hidden_history_entries: Vec::new(),
        hidden_live_messages: Vec::new(),
        pending_appended_entries: Vec::new(),
        pending_history_updates: Vec::new(),
        durable_view: Default::default(),
        live_revision: Default::default(),
        observation_watermark: 0,
    }
}

#[test]
fn canonical_entry_kind_survives_full_snapshot_roundtrip() {
    let mut meta = octarium_domain::session::history::EntryMeta::new(
        Some("entry".into()),
        None,
        None,
        serde_json::json!({"raw": true}),
    );
    meta.canonical_kind = octarium_domain::session::history::CanonicalEntryKind::Message;
    let snapshot = snapshot_with_history(vec![WireEntryMetadata::from(&meta)]);
    let json = serde_json::to_string(&snapshot).unwrap();
    let decoded: WireConversationSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(
        decoded.history_entries[0].canonical_kind,
        WireCanonicalEntryKind::Message
    );
    let domain: octarium_domain::session::projection::ConversationSnapshot =
        decoded.try_into().unwrap();
    assert_eq!(
        domain.history_entries[0].canonical_kind,
        octarium_domain::session::history::CanonicalEntryKind::Message
    );
}

#[test]
fn hidden_history_keeps_raw_json_through_snapshot() {
    let source = r#"[true, {"raw":"\u4f60"}]"#;
    let mut snapshot = serde_json::to_value(snapshot_with_history(Vec::new())).unwrap();
    snapshot["hidden_history_entries"] = serde_json::json!(["RAW"]);
    let frame = snapshot.to_string().replace("\"RAW\"", source);

    let decoded: WireConversationSnapshot = serde_json::from_str(&frame).unwrap();
    let domain: octarium_domain::session::projection::ConversationSnapshot =
        decoded.try_into().unwrap();
    let encoded = WireConversationSnapshot::try_from(&domain).unwrap();
    assert!(serde_json::to_string(&encoded).unwrap().contains(source));
}

#[test]
fn legacy_entry_metadata_defaults_to_unknown_classification() {
    let legacy: WireEntryMetadata = serde_json::from_value(serde_json::json!({
        "id": "entry",
        "parent_id": null,
        "timestamp": null,
        "raw": null
    }))
    .unwrap();
    assert_eq!(legacy.canonical_kind, WireCanonicalEntryKind::Unknown);
    let domain: octarium_domain::session::history::EntryMeta = legacy.into();
    assert_eq!(
        domain.canonical_kind,
        octarium_domain::session::history::CanonicalEntryKind::Unknown
    );
    let other = WireEntryMetadata {
        id: Some("other".into()),
        parent_id: None,
        timestamp: None,
        raw: serde_json::Value::Null.into(),
        canonical_kind: WireCanonicalEntryKind::Other,
    };
    assert_eq!(
        serde_json::to_value(other).unwrap()["canonical_kind"],
        "other"
    );
}

#[test]
fn conversation_clock_fields_name_their_reference() {
    let mut value = serde_json::to_value(snapshot_with_history(Vec::new())).unwrap();
    assert_eq!(value["work_elapsed_ms"], 1_500);
    assert_eq!(value["extension_deadline_remaining_ms"], 2_500);
    assert!(value.get("work_started_at").is_none());
    assert!(value.get("pending_extension_deadline").is_none());
    let object = value.as_object_mut().expect("a snapshot object");
    object.remove("work_elapsed_ms");
    object.remove("extension_deadline_remaining_ms");
    let decoded: WireConversationSnapshot =
        serde_json::from_value(value).expect("clock fields remain optional on a mixed payload");
    assert!(decoded.work_elapsed_ms.is_none());
    assert!(decoded.extension_deadline_remaining_ms.is_none());
}

#[test]
fn oversized_clock_values_fail_to_decode() {
    let error = serde_json::from_value::<WireElapsedMs>(serde_json::json!(
        crate::clock::MAX_WIRE_ELAPSED_MS + 1
    ))
    .unwrap_err();
    assert!(error.to_string().contains("wire bound"));
}

#[test]
fn message_blocks_preserve_opaque_wire_json() {
    let source = r#"[{"ToolCall":{"id":"id","name":"tool","arguments":{"n": -0.0, "text": "\u4f60"},"argument_buffer":""}},{"Unknown":[18446744073709551615, null]}]"#;
    let blocks: Vec<domain_message::ContentBlock> = serde_json::from_str(source).unwrap();
    assert_eq!(serde_json::to_string(&blocks).unwrap(), source);
    let model: serde_json::Value = serde_json::from_str(source).unwrap();
    assert_eq!(
        serde_json::from_value::<Vec<domain_message::ContentBlock>>(model).unwrap(),
        blocks
    );
}

#[test]
fn message_roundtrips_with_deep_content() {
    let mut message = domain_message::NormalizedMessage::new(
        domain_message::MessageRole::Assistant,
        vec![domain_message::ContentBlock::Text("hello".into())],
        serde_json::json!({"raw": true}),
    );
    message.reported_duration = Some(domain_message::MessageDuration::Response(
        std::time::Duration::from_millis(1_250),
    ));
    message.reported_at = Some(domain_message::MessageTimestamp::from_millis(
        1_794_644_039_383,
    ));
    message
        .execution_ranges
        .insert(0, std::iter::once(0..2).collect());
    let wire = message.clone();
    let json = serde_json::to_value(&wire).unwrap();
    assert_eq!(json["reported_duration"]["elapsed_ms"], 1_250);
    assert_eq!(json["execution_ranges"]["0"][0]["end"], 2);
    assert_eq!(json["reported_at_ms"], 1_794_644_039_383_u64);
    let restored: domain_message::NormalizedMessage = serde_json::from_value(json).unwrap();
    assert_eq!(
        restored
            .reported_at
            .map(domain_message::MessageTimestamp::as_millis),
        Some(1_794_644_039_383)
    );
    assert_eq!(restored.role, domain_message::MessageRole::Assistant);
    assert_eq!(restored.blocks.len(), 1);
}

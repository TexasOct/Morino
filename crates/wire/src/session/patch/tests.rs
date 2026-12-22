use octarium_api::{
    BackendId, SessionKey, WorkspaceKey,
    commands::{ModelChoice, ThinkingChoice},
    snapshots::{Selection, SessionCommandInventory, SessionSettingsAvailability},
};
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

fn snapshot() -> SessionSnapshot {
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").unwrap(),
            workspace: WorkspaceId::new(),
        },
        session: SessionId::new("session"),
    };
    SessionSnapshot {
        reading_window: None,
        read_state: Default::default(),
        summary: octarium_domain::SessionSummary {
            id: key.session.clone(),
            session_file: None,
            workspace_root: "/tmp/session-update".into(),
            name: None,
            name_display: None,
            first_message: None,
            last_activity: 0,
            runtime_state: octarium_domain::RuntimeState::Idle,
            unread_activity: false,
        },
        key,
        opening: None,
        generation: Some(1),
        input_capabilities: None,
        permissions: vec![],
        permission_timeout: None,
        commands: None,
        transition_prepared: false,
        extension_request_version: None,
        editor_text: None,
        revision: 1,
        transcript: Default::default(),
        conversation: (&octarium_domain::ConversationState::default()).into(),
        settings: Default::default(),
        runtime: octarium_domain::RuntimeState::Idle,
        queue: vec![],
        queue_state: None,
    }
}

fn stream_pair() -> (SessionSnapshot, SessionSnapshot) {
    use octarium_domain::session::{
        message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
        projection::StreamingMessage,
        provenance::StreamEpoch,
    };
    let mut before = snapshot();
    let mut message =
        NormalizedMessage::new(MessageRole::Assistant, vec![], serde_json::Value::Null);
    message.observation_sequence = Some(11);
    let mut draft = StreamingMessage {
        message: Some(message),
        ..Default::default()
    };
    draft.blocks.insert(2, ContentBlock::Text("雪".repeat(512)));
    draft
        .blocks
        .insert(5, ContentBlock::Thinking("考えて".into()));
    draft.apply_delta(MessageDelta::ToolStart {
        index: 9,
        id: "call".into(),
        name: "read".into(),
    });
    draft.apply_delta(MessageDelta::ToolArguments {
        index: 9,
        delta: "{".into(),
    });
    before.conversation.streaming = Some(draft);
    before.transcript.sources = 7;
    before.transcript.stream = 3;
    before.transcript.active = Some(StreamEpoch {
        epoch: 3,
        generation: before.generation,
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    });
    let mut after = before.clone();
    // Production resource revision is the source epoch, not a delivery counter.
    after.transcript.stream += 2;
    let draft = after.conversation.streaming.as_mut().unwrap();
    draft.apply_delta(MessageDelta::Text {
        index: 2,
        delta: " 🦀".into(),
    });
    draft.apply_delta(MessageDelta::Thinking {
        index: 5,
        delta: "続き".into(),
    });
    draft.apply_delta(MessageDelta::ToolArguments {
        index: 9,
        delta: "\"path\":\".\"}".into(),
    });
    (before, after)
}

#[test]
fn stream_delta_sends_only_utf8_suffixes_for_negotiated_peers() {
    let (before, after) = stream_pair();
    let legacy = WireSessionUpdate::between_with_stream_delta(&before, &after, 7, None).unwrap();
    assert!(legacy.stream_delta.is_none());
    assert!(legacy.conversation.as_ref().unwrap().replaces_streaming());
    let legacy_size = serde_json::to_vec(&legacy).unwrap().len();
    let update = WireSessionUpdate::between_with_stream_delta(&before, &after, 7, Some(9)).unwrap();
    let delta = update.stream_delta.as_ref().unwrap();
    assert_eq!(
        delta.ops.iter().map(|op| op.slot).collect::<Vec<_>>(),
        [2, 5, 9]
    );
    assert_eq!(delta.ops[0].offset_bytes, "雪".len() * 512);
    assert_eq!(delta.ops[0].suffix, " 🦀");
    let payload = serde_json::to_vec(&update).unwrap();
    assert!(payload.len() < legacy_size);
    let decoded: WireSessionUpdate = serde_json::from_slice(&payload).unwrap();
    assert_eq!(decoded.apply(&before).unwrap(), after);
}

#[test]
fn stream_delta_rejects_replay_wrong_offset_and_source_without_mutating_baseline() {
    let (before, after) = stream_pair();
    let update = WireSessionUpdate::between_with_stream_delta(&before, &after, 7, Some(9)).unwrap();
    assert!(update.matches_delivery(7, 9));
    assert!(!update.matches_delivery(9, 9));
    assert!(!update.matches_delivery(6, 9));
    assert!(!update.matches_delivery(7, 10));
    assert!(update.clone().apply(&after).is_err());
    let mut invalid = update.clone();
    invalid.stream_delta.as_mut().unwrap().ops[1].offset_bytes -= 1;
    let unchanged = before.clone();
    assert!(invalid.apply(&before).is_err());
    assert_eq!(before, unchanged);
    let mut invalid = update.clone();
    invalid.stream_delta.as_mut().unwrap().stream.epoch += 1;
    assert!(invalid.apply(&before).is_err());
    let mut invalid = update;
    invalid.conversation = WireSessionUpdate::between_with_stream_delta(&before, &after, 7, None)
        .unwrap()
        .conversation;
    assert!(invalid.apply(&before).is_err());
    let mut replaced = after;
    replaced.summary.session_file = Some("/new-source".into());
    assert!(
        WireSessionUpdate::between_with_stream_delta(&before, &replaced, 7, Some(9))
            .unwrap()
            .stream_delta
            .is_none()
    );
}

fn roundtrip(before: &SessionSnapshot, after: &SessionSnapshot) -> serde_json::Value {
    let update = WireSessionUpdate::between_with_stream_delta(before, after, 7, None).unwrap();
    let bytes = serde_json::to_vec(&update).unwrap();
    let decoded: WireSessionUpdate = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(decoded.apply(before).unwrap(), *after);
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn slash_update_contains_neither_settings_nor_history_and_can_clear_catalog() {
    let before = snapshot();
    let mut after = before.clone();
    after.commands = Some(SessionCommandInventory::new(1, vec![]));
    let encoded = roundtrip(&before, &after);
    assert_eq!(encoded["base_revision"], 7);
    assert!(encoded.get("settings").is_none());
    assert!(encoded.get("conversation").is_none());
    assert!(encoded.get("transcript").is_none());
    assert_eq!(encoded["fields"].as_object().unwrap().len(), 1);
    roundtrip(&after, &before);
}

#[test]
fn catalog_update_does_not_convert_unrelated_fields() {
    let mut before = snapshot();
    // Full summary conversion rejects this path. A catalog-only update must
    // never visit it, or rebuild the unchanged summary while applying the patch.
    before.summary.workspace_root = Default::default();
    let mut after = before.clone();
    after.commands = Some(SessionCommandInventory::new(1, vec![]));
    let encoded = roundtrip(&before, &after);
    assert!(encoded.get("settings").is_none());
}

#[test]
fn model_and_thinking_updates_do_not_resend_each_others_catalog_or_history() {
    let mut before = snapshot();
    before.settings.confirmed = Some(Selection {
        model: Some(ModelChoice {
            provider: "p".into(),
            id: "a".into(),
        }),
        thinking: Some(ThinkingChoice("high".into())),
        ..Default::default()
    });
    before.settings.session_settings = Some(
        SessionSettingsAvailability::new(1, true, true).with_choices(
            vec![octarium_domain::session::settings::SessionOptionChoice::new("a", "Model A")],
            vec![octarium_domain::session::settings::SessionOptionChoice::new("high", "High")],
        ),
    );
    let mut thinking = before.clone();
    thinking.settings.confirmed.as_mut().unwrap().thinking = Some(ThinkingChoice("low".into()));
    let availability = thinking.settings.session_settings.as_mut().unwrap();
    availability.revision = 2;
    availability.thinking_choices =
        vec![octarium_domain::session::settings::SessionOptionChoice::new("low", "Low")];
    let encoded = roundtrip(&before, &thinking);
    let text = encoded.to_string();
    for unrelated in [
        "\"model\"",
        "\"models\"",
        "model_choices",
        "selected_model",
        "commands",
        "conversation",
        "transcript",
    ] {
        assert!(
            !text.contains(unrelated),
            "unrelated field {unrelated}: {text}"
        );
    }
    let mut model = before.clone();
    model
        .settings
        .confirmed
        .as_mut()
        .unwrap()
        .model
        .as_mut()
        .unwrap()
        .id = "b".into();
    let encoded = roundtrip(&before, &model);
    let text = encoded.to_string();
    for unrelated in [
        "thinking",
        "levels",
        "commands",
        "conversation",
        "transcript",
    ] {
        assert!(
            !text.contains(unrelated),
            "unrelated field {unrelated}: {text}"
        );
    }
}

#[test]
fn history_update_preserves_settings_and_slash_inventory() {
    let mut before = snapshot();
    before.commands = Some(SessionCommandInventory::new(3, vec![]));
    let mut after = before.clone();
    after.conversation.current_model = Some("history-model".into());
    let encoded = roundtrip(&before, &after);
    assert!(encoded.get("conversation").is_some());
    assert!(encoded.get("settings").is_none());
    assert_eq!(encoded["fields"], serde_json::json!({}));
}

#[test]
fn historical_coverage_is_patched_and_can_be_cleared_explicitly() {
    let before = snapshot();
    let mut after = before.clone();
    after.reading_window = Some(octarium_api::snapshots::ReadingWindow {
        timeline_start: 40,
        omitted_entries: 60,
    });
    roundtrip(&before, &after);
    roundtrip(&after, &before);
}

#[test]
fn mismatched_identity_and_missing_nested_baseline_are_rejected() {
    let before = snapshot();
    let mut after = before.clone();
    after.key.session = SessionId::new("other");
    assert!(WireSessionUpdate::between_with_stream_delta(&before, &after, 7, None).is_err());
    let mut update =
        WireSessionUpdate::between_with_stream_delta(&before, &before, 7, None).unwrap();
    update.key.session = "other".into();
    assert!(update.apply(&before).is_err());
    let mut populated = before.clone();
    populated.settings.confirmed = Some(Selection::default());
    let mut changed = populated.clone();
    changed.settings.confirmed.as_mut().unwrap().thinking = Some(ThinkingChoice("high".into()));
    let update =
        WireSessionUpdate::between_with_stream_delta(&populated, &changed, 7, None).unwrap();
    assert!(update.apply(&before).is_err());
}

#[test]
fn read_state_only_patch_roundtrips_without_timeline_or_settings() {
    let before = snapshot();
    let mut after = before.clone();
    let latest = octarium_api::MessageKey {
        session: before.key.clone(),
        source_epoch: 3,
        native_session: SessionId::new("native-patch"),
        entry_id: "entry-2".into(),
    };
    after.read_state = octarium_api::SessionReadState {
        read_through: Some(latest.clone()),
        unread: octarium_api::UnreadCount::Count(1),
        latest: Some(latest),
    };
    let encoded = roundtrip(&before, &after);
    assert!(encoded.get("settings").is_none());
    assert!(encoded.get("conversation").is_none());
    assert!(encoded.get("transcript").is_none());
    let fields = encoded["fields"].as_object().unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(
        fields["read_state"]["value"]["read_through"]["entry_id"],
        "entry-2"
    );
    roundtrip(&after, &before);
}

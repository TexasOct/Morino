use morino_domain::ConversationState;

use super::*;

mod correspondence;
mod hooks;
mod hydration;
mod native_notifications;
mod observations;
mod observed_output;
mod terminal;
mod tool_progress;
mod usage;

fn projection() -> Projection {
    Projection::new(
        "local",
        &json!({"thread":{"id":"thread"},"model":"fixture-model"}),
    )
    .unwrap()
}

#[test]
fn saved_native_history_allows_unknown_model_without_weakening_live_startup() {
    for thread in [
        json!({"id":"native-thread"}),
        json!({"id":"native-thread","model":null}),
    ] {
        let projection = Projection::from_saved_thread(&thread).unwrap();
        assert_eq!(projection.selection.session_id, "native-thread");
        assert!(projection.selection.model.is_none());
        assert!(projection.history(None).unwrap().entries.is_empty());
        assert!(
            Projection::new(
                "local-only",
                &json!({"thread":thread,"model":thread["model"]})
            )
            .is_err()
        );
    }
    let projection =
        Projection::from_saved_thread(&json!({"id":"native-thread","model":"recorded-model"}))
            .unwrap();
    assert_eq!(projection.selection.model.unwrap().id, "recorded-model");
    assert!(Projection::from_saved_thread(&json!({"id":"native-thread","model":""})).is_err());
}

#[test]
fn exact_thread_turn_item_scope_and_history_cursors_are_preserved() {
    let mut projection = projection();
    let user = json!({"threadId":"thread","turnId":"turn","item":{"id":"same","type":"userMessage","content":[{"type":"text","text":"hello"}]}});
    let events = projection.notification("item/completed", &user).unwrap();
    assert!(matches!(
        events.last(),
        Some(SessionEvent::EntryAppended { .. })
    ));
    let cursor = projection.history(None).unwrap().leaf_id.unwrap();
    let assistant = json!({"threadId":"thread","turnId":"turn","item":{"id":"reply","type":"agentMessage","text":""}});
    assert!(
        projection
            .notification("item/started", &assistant)
            .unwrap()
            .iter()
            .any(|e| matches!(e, SessionEvent::MessageStart { .. }))
    );
    let delta = json!({"threadId":"thread","turnId":"turn","itemId":"reply","delta":"answer"});
    assert!(matches!(
        projection
            .notification("item/agentMessage/delta", &delta)
            .unwrap()
            .as_slice(),
        [SessionEvent::MessageUpdate { .. }]
    ));
    let complete = json!({"threadId":"thread","turnId":"turn","item":{"id":"reply","type":"agentMessage","text":"answer"}});
    assert!(
        projection
            .notification("item/completed", &complete)
            .unwrap()
            .iter()
            .any(|e| matches!(e, SessionEvent::MessageEnd { .. }))
    );
    let history = projection.history(Some(&cursor)).unwrap();
    assert_eq!(history.entries.len(), 1);
    assert_eq!(
        history.entries[0].meta.parent_id.as_deref(),
        Some(cursor.as_str())
    );
    assert!(projection.history(Some("unknown-cursor")).is_err());
    let foreign = json!({"threadId":"foreign","turnId":"turn","itemId":"reply","delta":"not ours"});
    assert!(
        projection
            .notification("item/agentMessage/delta", &foreign)
            .is_err()
    );
    projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap();
    assert!(
        projection
            .notification("item/completed", &complete)
            .unwrap()
            .is_empty(),
        "replayed committed receipts must not restart a completed turn"
    );
    assert!(
        projection
            .accepted_turn(&json!({"turn":{"id":"turn"}}))
            .unwrap()
            .is_empty(),
        "late start response cannot restart a completed turn"
    );
    // Native item IDs are scoped by turn, not assumed globally unique.
    projection.notification("item/completed", &json!({"threadId":"thread","turnId":"turn-two","item":{"id":"same","type":"userMessage","content":[]}})).unwrap();
    assert!(projection.history(None).unwrap().entries.len() == 3);
}

#[test]
fn model_maps_input_modalities_to_image_input_metadata() {
    let multimodal = model(&json!({
        "model": "gpt-5.4",
        "displayName": "GPT-5.4",
        "inputModalities": ["text", "image"],
        "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]
    }))
    .unwrap();
    assert!(multimodal.supports_image_input());

    let text_only = model(&json!({
        "model": "gpt-text",
        "displayName": "GPT Text",
        "inputModalities": ["text"]
    }))
    .unwrap();
    assert!(!text_only.supports_image_input());
}

#[test]
fn failed_turn_remains_failed_after_settlement_even_without_an_active_message() {
    let mut projection = projection();
    let events = projection.notification("turn/completed", &json!({"threadId":"thread","turn":{"id":"failed","status":"failed","error":{"message":"fixture failure"}}})).unwrap();
    assert!(events.iter().any(
        |event| matches!(event, SessionEvent::MessageEnd { message } if message.was_failed())
    ));
    let mut conversation = ConversationState::default();
    for event in events {
        conversation.apply(event);
    }
    assert_eq!(conversation.phase, morino_domain::ConversationPhase::Failed);
}

#[test]
fn concurrent_deltas_never_redirect_to_another_active_item() {
    let mut projection = projection();
    projection.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"first","type":"agentMessage","text":""}})).unwrap();
    let other = projection
        .notification(
            "item/agentMessage/delta",
            &json!({"threadId":"thread","turnId":"turn","itemId":"other","delta":"not first"}),
        )
        .unwrap();
    assert!(matches!(other.as_slice(), [SessionEvent::Unknown { .. }]));
    let completed = projection.notification("item/completed", &json!({"threadId":"thread","turnId":"turn","item":{"id":"other","type":"reasoning","summary":["reason"]}})).unwrap();
    assert!(
        !completed
            .iter()
            .any(|event| matches!(event, SessionEvent::MessageEnd { .. }))
    );
}

#[test]
fn post_turn_subagent_activity_does_not_fail_or_reopen_completed_turn() {
    let mut projection = projection();
    projection
        .notification(
            "turn/started",
            &json!({"threadId":"thread","turn":{"id":"turn-1"}}),
        )
        .unwrap();
    projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn-1","status":"completed"}}),
        )
        .unwrap();
    let events = projection
        .notification(
            "item/completed",
            &json!({
                "threadId": "thread",
                "turnId": "turn-1",
                "item": {
                    "id": "subagent-completed-1",
                    "type": "subAgentActivity",
                    "kind": "completed",
                    "agentThreadId": "child-1",
                    "agentPath": "/root/worker"
                }
            }),
        )
        .unwrap();
    assert!(events.is_empty());
    assert!(projection.turn.is_none());
}

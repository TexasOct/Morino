use octarium_domain::{ConversationState, TimelineItem, session::message::MessageRole};

use super::*;

#[test]
fn terminal_retention_is_bounded_reported_and_does_not_stop_normal_turns() {
    let mut p = projection();
    let mut conversation = ConversationState::default();
    for index in 0..132 {
        let events = p
            .notification(
                "hook/completed",
                &hook(&format!("run-{index}"), json!("turn"), "completed"),
            )
            .unwrap();
        for event in events {
            conversation.apply(event);
        }
    }
    assert_eq!(p.history(None).unwrap().hooks.len(), 128);
    let retained = p.history(None).unwrap().hook_retention.unwrap();
    assert_eq!(retained.omitted_observations, 4);
    assert_eq!(
        conversation
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Hook(_)))
            .count(),
        128
    );
    assert_eq!(
        conversation
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::HookRetention(_)))
            .count(),
        1
    );
    assert!(conversation.activities.is_empty());
    assert!(p.turn.is_none());
}

#[test]
fn hook_context_is_normalized_content_not_execution_or_outcome() {
    let raw = json!({"id":"context","type":"hookPrompt","fragments":[
        {"hookRunId":"source-run","text":"injected context","future":"preserved"}
    ],"future":"outer"});
    let message = normalize(&raw);
    assert_eq!(message.role, MessageRole::System);
    assert_eq!(message.plain_text(), "injected context");
    assert!(message.annotation);
    assert!(message.tool_call_id.is_none());
    assert!(message.tool_presentations.is_empty());
    assert_eq!(message.raw, raw);
    assert!(!message.coverage.owns_payload());
    assert!(format!("{:?}", message.coverage.additional()).contains("preserved"));
    let mut future = raw;
    future["fragments"][0]["text"] = json!(42);
    let unknown = normalize(&future);
    assert!(matches!(unknown.role, MessageRole::Unknown(_)));
    assert!(unknown.coverage.owns_payload());
    assert_eq!(unknown.raw, future);
}

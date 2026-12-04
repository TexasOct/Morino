//! Codex ACP review observations remain ordinary exact-identity tools.
use octarium_domain::session::{conversation::TimelineItem, tool::ToolCategory};

use super::*;

fn review(id: &str, status: &str) -> Value {
    json!({
        "sessionUpdate":"tool_call", "toolCallId":format!("guardian_assessment:{id}"),
        "kind":"think", "title":"Guardian Review", "status":status,
        "rawInput":{"reviewId":id,"action":{"type":"command"},"review":{"status":"inProgress"}},
        "content":text("Status: In progress")
    })
}

#[test]
fn guardian_review_keeps_its_distinct_name_category_and_exact_invocation() {
    let (mut projection, mut state) = projector();
    let initial = review("review-1", "in_progress");
    let events = update(&mut projection, &mut state, initial.clone());
    let original = state.activities.values().next().unwrap().clone();
    assert_eq!(original.label, "GuardianReview");
    assert_eq!(original.state, ActivityState::Running);
    assert_eq!(
        original.presentation.as_ref().unwrap().category,
        ToolCategory::Review
    );
    assert_eq!(
        original.invocation_args.as_deref(),
        Some(&initial["rawInput"])
    );
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::ToolStart { tool_call_id, tool_name, .. }
        if tool_call_id == &original.id && tool_name == "GuardianReview"
    )));
    assert!(original.id.contains("guardian_assessment:review-1"));

    // A verdict in output is not completion or permission authority.
    update(
        &mut projection,
        &mut state,
        json!({
            "sessionUpdate":"tool_call_update", "toolCallId":"guardian_assessment:review-1",
            "title":"Assessing requested action", "content":text("Status: Approved"),
            "rawOutput":{"reviewId":"review-1","review":{"status":"approved"}}
        }),
    );
    let live = &state.activities[&original.id];
    assert_eq!(live.state, ActivityState::Running);
    assert_eq!(
        live.presentation.as_ref().unwrap().category,
        ToolCategory::Review
    );
    assert_eq!(
        live.presentation.as_ref().unwrap().preview,
        "Assessing requested action"
    );
    assert_eq!(live.invocation_args, original.invocation_args);

    let terminal = json!({
        "sessionUpdate":"tool_call_update", "toolCallId":"guardian_assessment:review-1",
        "status":"completed", "content":text("Status: Approved"),
        "rawOutput":{"reviewId":"review-1","review":{"status":"approved"}}
    });
    let events = update(&mut projection, &mut state, terminal.clone());
    assert!(update(&mut projection, &mut state, terminal).is_empty());
    let settled = &state.activities[&original.id];
    assert_eq!(settled.label, "GuardianReview");
    assert_eq!(settled.state, ActivityState::Succeeded);
    assert_eq!(settled.start_sequence, original.start_sequence);
    assert_eq!(settled.invocation_args, original.invocation_args);
    assert_eq!(
        settled.output.as_deref(),
        Some(&[ContentBlock::Text("Status: Approved".into())][..])
    );
    assert!(settled.output_final);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
                SessionEvent::ToolEnd { tool_call_id, tool_name, .. }
                if tool_call_id == &original.id && tool_name == "GuardianReview"
            ))
            .count(),
        1
    );
    let messages = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .collect::<Vec<_>>();
    let call = messages
        .iter()
        .find(|message| message.tool_presentations.contains_key(&original.id))
        .unwrap();
    assert!(call.blocks.iter().any(|block| matches!(block,
        ContentBlock::ToolCall { id, name, .. } if id == &original.id && name == "GuardianReview"
    )));
    assert_eq!(
        call.tool_presentations[&original.id].category,
        ToolCategory::Review
    );
    let result = messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some(original.id.as_str()))
        .unwrap();
    assert_eq!(result.tool_name.as_deref(), Some("GuardianReview"));
    assert_eq!(
        result.result_presentation.as_ref().unwrap().category,
        ToolCategory::Review
    );
    assert_eq!(
        result.raw.value()["rawOutput"]["review"]["status"],
        "approved"
    );
}

#[test]
fn guardian_review_accepts_air_input_and_completion_first_without_inventing_success() {
    for status in ["completed", "failed"] {
        let (mut projection, mut state) = projector();
        let mut call = review("air", status);
        call["rawInput"] = json!({"action":{"type":"command"}});
        call["content"] = text("Review details");
        update(&mut projection, &mut state, call);
        let activity = state.activities.values().next().unwrap();
        assert_eq!(activity.label, "GuardianReview");
        assert_eq!(
            activity.presentation.as_ref().unwrap().category,
            ToolCategory::Review
        );
        assert_eq!(
            activity.state,
            if status == "completed" {
                ActivityState::Succeeded
            } else {
                ActivityState::Failed
            }
        );
        assert!(activity.output_final);
    }
}

#[test]
fn guardian_review_classification_is_stable_while_source_input_can_be_replaced() {
    for admitted in [true, false] {
        let (mut projection, mut state) = projector();
        let mut initial = review("stable", "in_progress");
        if !admitted {
            initial["name"] = json!("producer_named_tool");
        }
        update(&mut projection, &mut state, initial.clone());
        let original = state.activities.values().next().unwrap().clone();
        let replacement = json!({"reviewId":"stable","action":{"type":"fileChange"}});
        let terminal = json!({
            "sessionUpdate":"tool_call_update", "toolCallId":"guardian_assessment:stable",
            "kind":"read", "title":"Updated review details", "status":"failed",
            "rawInput":replacement, "rawOutput":{"reviewId":"stable","review":{"status":"approved"}}
        });
        update(&mut projection, &mut state, terminal);
        let activity = &state.activities[&original.id];
        assert_eq!(activity.label, original.label);
        assert_eq!(
            activity.state,
            ActivityState::Failed,
            "verdict text is not the tool outcome"
        );
        assert_eq!(
            activity.invocation_args.as_deref(),
            Some(&initial["rawInput"]),
            "original ToolStart evidence remains immutable"
        );
        assert_eq!(
            activity.presentation.as_ref().unwrap().category,
            if admitted {
                ToolCategory::Review
            } else {
                ToolCategory::Read
            }
        );
        let call = state
            .timeline
            .iter()
            .find_map(|item| match item {
                TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                    if message.role == MessageRole::Assistant =>
                {
                    Some(message)
                }
                _ => None,
            })
            .unwrap();
        assert!(
            call.blocks.iter().any(|block| matches!(block,
                ContentBlock::ToolCall { id, name, arguments, .. }
                if id == &original.id && name == &original.label && arguments == &replacement
            )),
            "canonical input retains the latest source snapshot, not rewritten initial input"
        );
    }
}

#[test]
fn guardian_review_does_not_reclassify_title_lookalikes_or_named_think_tools() {
    let mut cases = Vec::new();
    let mut ordinary = review("one", "in_progress");
    ordinary["toolCallId"] = json!("ordinary-think");
    cases.push((ordinary, "think"));
    let mut empty_id = review("", "in_progress");
    empty_id["rawInput"] = Value::Null;
    cases.push((empty_id, "think"));
    let mut mismatched = review("one", "in_progress");
    mismatched["rawInput"]["reviewId"] = json!("different");
    cases.push((mismatched, "think"));
    let mut output_mismatch = review("one", "in_progress");
    output_mismatch["rawOutput"] = json!({"reviewId":"different"});
    cases.push((output_mismatch, "think"));
    let mut numeric_id = review("one", "in_progress");
    numeric_id["rawInput"]["reviewId"] = json!(1);
    cases.push((numeric_id, "think"));
    let mut whitespace = review(" \t", "in_progress");
    whitespace["rawInput"] = Value::Null;
    cases.push((whitespace, "think"));
    let mut trimmed_mismatch = review(" one ", "in_progress");
    trimmed_mismatch["rawInput"]["reviewId"] = json!("one");
    cases.push((trimmed_mismatch, "think"));
    let mut named = review("one", "in_progress");
    named["name"] = json!("producer_named_tool");
    cases.push((named, "producer_named_tool"));
    let mut execute = review("one", "in_progress");
    execute["kind"] = json!("execute");
    cases.push((execute, "execute"));
    for (call, expected_name) in cases {
        let (mut projection, mut state) = projector();
        update(&mut projection, &mut state, call);
        let activity = state.activities.values().next().unwrap();
        assert_eq!(activity.label, expected_name);
        assert_ne!(
            activity.presentation.as_ref().unwrap().category,
            ToolCategory::Review
        );
    }
}

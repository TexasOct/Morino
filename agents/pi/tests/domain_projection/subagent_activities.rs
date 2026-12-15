use octarium_domain::session::{
    activity::{ActivityKind, ActivityState},
    conversation::{HistoryApplyMode, TimelineItem},
    projection::ConversationState,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{PiEvent, normalize_message},
};
use serde_json::json;

#[test]
fn historical_background_task_reconstructs_one_terminal_activity_and_marker() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"task-done",
                "entries":[
                    {"type":"message","id":"task-launch","message":{"role":"toolResult","toolCallId":"call-launch","content":"started","details":{"task":{"id":"task-1","name":"Build","status":"running","outputPath":"/tmp/task-1.log"}}}},
                    {"type":"custom_message","id":"task-done","customType":"background-task-notification","display":true,"content":"<background-task>done</background-task>","details":{"id":"task-1","name":"Build","status":"completed","outputPath":"/tmp/task-1.log"}}
                ]
            })),
            HistoryApplyMode::Full,
        );

    assert_eq!(state.activities.len(), 1);
    let activity = &state.activities["background-task:task-1"];
    assert_eq!(activity.state, ActivityState::Succeeded);
    assert!(activity.history_derived);
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Marker(_)))
            .count(),
        1
    );
    assert!(!state.timeline.iter().any(|item| matches!(
        item,
        TimelineItem::HistoryMessage(message)
            if message.plain_text().contains("<background-task>")
    )));
}

#[test]
fn historical_grouped_subagent_notifications_restore_each_terminal_activity() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"group-done",
                "entries":[
                    {"type":"message","id":"agent-launch","message":{"role":"toolResult","toolCallId":"call-agent","content":"started","details":{"status":"background","agentId":"agent-1","description":"Review code"}}},
                    {"type":"custom_message","id":"group-done","customType":"subagent-notification","display":true,"content":"<subagents>done</subagents>","details":{"id":"agent-1","description":"Review code","status":"completed","others":[{"id":"agent-2","description":"Run tests","status":"error","error":"failed"}]}}
                ]
            })),
            HistoryApplyMode::Full,
        );

    assert_eq!(state.activities.len(), 2);
    assert_eq!(
        state.activities["subagent:agent-1"].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        state.activities["subagent:agent-2"].state,
        ActivityState::Failed
    );
    assert_eq!(
        state.activities["subagent:agent-1"]
            .source_tool_call_id
            .as_deref(),
        Some("call-agent")
    );
    assert!(
        state
            .activities
            .values()
            .all(|activity| activity.history_derived)
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Marker(_)))
            .count(),
        2
    );
    assert!(!state.timeline.iter().any(|item| matches!(
        item,
        TimelineItem::HistoryMessage(message) if message.plain_text().contains("<subagents>")
    )));
}

#[test]
fn failed_launch_with_structured_details_keeps_generic_tool_failure() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ToolStart {
        tool_call_id: "failed-launch".into(),
        tool_name: "bg_run".into(),
        args: json!({}),
    });
    state.apply(PiEvent::ToolEnd {
        tool_call_id: "failed-launch".into(),
        tool_name: "bg_run".into(),
        execution_duration: None,
        result: json!({"details":{"task":{"id":"task-1","name":"Build","status":"running"}}}),
        is_error: true,
    });
    assert_eq!(
        state.activities["failed-launch"].state,
        ActivityState::Failed
    );
    assert!(!state.activities.contains_key("background-task:task-1"));
}

#[test]
fn older_detached_snapshots_do_not_reopen_terminal_work() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom", "customType":"background-task-notification", "display":true,
            "content":"<background-task>done</background-task>",
            "details":{"id":"task-1","name":"Build","status":"completed","exitCode":0}
        })),
    });
    state.apply(PiEvent::ToolEnd {
        tool_call_id: "launch".into(),
        tool_name: "bg_run".into(),
        execution_duration: None,
        result: json!({"details":{"task":{"id":"task-1","name":"Build","status":"running"}}}),
        is_error: false,
    });
    state.apply(PiEvent::ToolEnd {
        tool_call_id: "status".into(),
        tool_name: "bg_status".into(),
        execution_duration: None,
        result: json!({"details":{"tasks":[{"id":"task-1","name":"Build","status":"running"}]}}),
        is_error: false,
    });
    let task = &state.activities["background-task:task-1"];
    assert_eq!(task.state, ActivityState::Succeeded);
    assert_eq!(task.latest.as_ref().unwrap()["exitCode"], 0);
    assert_eq!(task.source_tool_call_id.as_deref(), Some("launch"));

    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom", "customType":"subagent-notification", "display":true,
            "content":"<subagent>done</subagent>",
            "details":{"id":"agent-1","description":"Review","status":"error","error":"failed"}
        })),
    });
    state.apply(PiEvent::ToolEnd {
            tool_call_id: "agent-launch".into(),
            tool_name: "Agent".into(),
            execution_duration: None,
            result: json!({"details":{"status":"background","agentId":"agent-1","description":"Review"}}),
            is_error: false,
        });
    let agent = &state.activities["subagent:agent-1"];
    assert_eq!(agent.state, ActivityState::Failed);
    assert_eq!(agent.latest.as_ref().unwrap()["error"], "failed");
    assert_eq!(agent.source_tool_call_id.as_deref(), Some("agent-launch"));
}

#[test]
fn background_launch_and_status_updates_keep_one_detached_activity_running() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-launch".into(),
        tool_name: "bg_run".into(),
        args: json!({"command":"cargo test"}),
    });
    state.apply(PiEvent::ToolEnd {
        tool_call_id: "call-launch".into(),
        tool_name: "bg_run".into(),
        execution_duration: None,
        result: json!({"details":{"task":{"id":"task-1","name":"Tests","status":"running"}}}),
        is_error: false,
    });

    assert!(!state.activities.contains_key("call-launch"));
    assert_eq!(
        state.activities["background-task:task-1"].state,
        ActivityState::Running
    );

    for _ in 0..2 {
        state.apply(PiEvent::ToolStart {
            tool_call_id: "call-status".into(),
            tool_name: "bg_status".into(),
            args: json!({}),
        });
        state.apply(PiEvent::ToolEnd {
                tool_call_id: "call-status".into(),
                tool_name: "bg_status".into(),
                execution_duration: None,
                result: json!({"details":{"tasks":[{"id":"task-1","name":"Tests","status":"running"}]}}),
                is_error: false,
            });
    }

    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-inspect".into(),
        tool_name: "bg_logs".into(),
        args: json!({"taskId":"task-1"}),
    });
    state.apply(PiEvent::ToolEnd {
            tool_call_id: "call-inspect".into(),
            tool_name: "bg_logs".into(),
            execution_duration: None,
            result: json!({"details":{"task":{"id":"task-1","name":"Tests","status":"running"},"path":"/tmp/task-1.log"}}),
            is_error: false,
        });
    assert_eq!(
        state.activities["background-task:task-1"]
            .source_tool_call_id
            .as_deref(),
        Some("call-launch")
    );
    assert_eq!(
        state
            .activities
            .values()
            .filter(|activity| activity.kind == ActivityKind::BackgroundTask)
            .count(),
        1
    );
    assert_eq!(
        state.activities["call-status"].state,
        ActivityState::Succeeded
    );
}

#[test]
fn individual_and_grouped_subagent_notifications_update_by_agent_id() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-agent".into(),
        tool_name: "Agent".into(),
        args: json!({"description":"Review code"}),
    });
    state.apply(PiEvent::ToolEnd {
            tool_call_id: "call-agent".into(),
            tool_name: "Agent".into(),
            execution_duration: None,
            result: json!({"details":{"status":"background","agentId":"agent-1","description":"Review code"}}),
            is_error: false,
        });
    assert_eq!(
        state.activities["subagent:agent-1"].state,
        ActivityState::Running
    );

    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom","customType":"subagent-notification","display":true,
            "content":"<subagent>done</subagent>",
            "details":{"id":"agent-1","description":"Review code","status":"completed"}
        })),
    });
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom","customType":"subagent-notification","display":true,
            "content":"<subagents>done</subagents>",
            "details":{
                "id":"agent-1","description":"Review code","status":"completed",
                "others":[
                    {"id":"agent-2","description":"Run tests","status":"error","error":"failed"},
                    {"id":"agent-3","description":"Inspect logs","status":"stopped"}
                ]
            }
        })),
    });

    assert!(!state.activities.contains_key("call-agent"));
    assert_eq!(
        state.activities["subagent:agent-1"].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        state.activities["subagent:agent-2"].state,
        ActivityState::Failed
    );
    assert_eq!(
        state.activities["subagent:agent-3"].state,
        ActivityState::Cancelled
    );
    assert_eq!(
        state
            .activities
            .values()
            .filter(|activity| activity.kind == ActivityKind::Subagent)
            .count(),
        3
    );
    assert!(!state.timeline.iter().any(|item| matches!(
        item,
        TimelineItem::Message(message)
            if message.plain_text().contains("<subagent")
    )));
}

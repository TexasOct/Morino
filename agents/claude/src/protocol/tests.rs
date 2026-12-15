//! Wire normalization tests: real frame vocabulary, no network, no model.
use octarium_agent_protocol::AgentEvent;

use super::*;

fn frame(kind: &str, body: Value) -> Value {
    let mut base = json!({"type": kind});
    if let (Some(base), Value::Object(fields)) = (base.as_object_mut(), body) {
        base.extend(fields);
    }
    base
}

fn init(projection: &mut Projection) {
    let decoded = projection.frame(frame(
        "system",
        json!({
            "subtype": "init",
            "session_id": "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
            "model": "claude-sonnet-4-5",
            "permissionMode": "manual",
        }),
    ));
    assert!(decoded.events.is_empty());
}

fn initialize(projection: &mut Projection) -> Vec<AgentEvent> {
    let decoded = projection.frame(frame(
        "control_response",
        json!({
            "response": {
                "subtype": "success",
                "request_id": INITIALIZE_ID,
                "response": {
                    "commands": [
                        {"name": "review", "description": "Review the diff"},
                        {"name": "review", "description": "Review the diff"}
                    ],
                    "models": [
                        {"value": "default", "displayName": "Default", "supportsEffort": true},
                        {"value": "sonnet", "displayName": "Sonnet"}
                    ]
                }
            }
        }),
    ));
    assert_eq!(
        decoded.control.expect("initialize reply").request_id,
        INITIALIZE_ID
    );
    projection.initialize(
        &json!({
            "commands": [{"name": "review", "description": "Review the diff"}],
            "models": [
                {"value": "default", "displayName": "Default", "supportsEffort": true},
                {"value": "sonnet", "displayName": "Sonnet"}
            ]
        }),
        false,
    )
}

#[test]
fn initialize_publishes_commands_and_models_once() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    assert_eq!(projection.session(), "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b");
    let events = initialize(&mut projection);
    assert!(matches!(
        &events[0],
        AgentEvent::CommandsChanged(inventory)
            if inventory.commands.len() == 1
                && inventory.revision == Some(1)
                && inventory.subagents.inspect
                && inventory.subagents.refresh
                && !inventory.subagents.steer
    ));
    // A registered steering callback is the only source of this capability.
    let mut steering = Projection::new("session".into());
    steering.initialize(&json!({}), true);
    let mut inventory = steering.commands().clone();
    inventory.subagents.steer = true;
    assert!(inventory.subagents.steer);
    assert!(matches!(
        &events[1],
        AgentEvent::SelectionChanged(selection)
            if selection.session_id == "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b"
    ));
    assert_eq!(projection.models().len(), 2);
    let catalog = catalog_from_models(projection.models().to_vec(), &Value::Null);
    assert_eq!(catalog.default.model.expect("default").id, "default");
}

#[test]
fn assistant_frames_announce_a_draft_before_the_committed_message() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    let decoded = projection.frame(frame(
        "assistant",
        json!({
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_1",
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "hello"}],
                "stop_reason": "end_turn",
                "usage": {"input_tokens": 11, "output_tokens": 7, "cache_read_input_tokens": 3}
            }
        }),
    ));
    assert!(matches!(
        &decoded.events[0],
        AgentEvent::Session(SessionEvent::MessageStart { message })
            if message.producer_message_id.as_deref() == Some("msg_1")
            && message.blocks.is_empty()
    ));
    assert!(matches!(
        &decoded.events[1],
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if message.context_tokens == Some(14)
            && message.stop_reason.as_deref() == Some("end_turn")
    ));
    // A different assistant receipt may reuse the API message ID.
    let again = projection.frame(frame(
        "assistant",
        json!({
            "parent_tool_use_id": null,
            "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "again"}]}
        }),
    ));
    assert_eq!(again.events.len(), 2);
}

#[test]
fn a_block_stop_does_not_confirm_a_message_or_execute_a_tool() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    let stream = |event: Value| {
        frame(
            "stream_event",
            json!({"parent_tool_use_id": null, "api_message_id": "msg_2", "event": event}),
        )
    };
    let started = projection.frame(stream(
        json!({"type": "message_start", "message": {"id": "msg_2", "role": "assistant"}}),
    ));
    assert!(started.events.is_empty());
    projection.frame(stream(
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
    ));
    let delta = projection.frame(stream(
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi"}}),
    ));
    assert!(matches!(
        &delta.events[1],
        AgentEvent::Session(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text { delta, .. }
        }) if delta == "hi"
    ));
    let stopped = projection.frame(stream(json!({"type": "content_block_stop", "index": 0})));
    assert!(stopped.events.is_empty());
    projection.frame(frame(
        "assistant",
        json!({"message": {
            "id": "msg_2", "role": "assistant", "content": [{"type": "text", "text": "hi"}]
        }}),
    ));

    let tool = projection.frame(stream(json!({
        "type": "content_block_start",
        "index": 1,
        "content_block": {"type": "tool_use", "id": "call_1", "name": "Bash", "input": {}}
    })));
    assert!(matches!(
        &tool.events[1],
        AgentEvent::Session(SessionEvent::MessageUpdate {
            delta: MessageDelta::ToolStart { index: 0, .. }
        })
    ));
    projection.frame(stream(
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"echo hi\"}"}}),
    ));
    assert!(
        projection
            .frame(stream(json!({"type": "content_block_stop", "index": 1})))
            .events
            .is_empty()
    );
    let end = projection.frame(frame(
        "assistant",
        json!({"message": {
            "id": "msg_2", "role": "assistant", "content": [{"type": "tool_use", "id": "call_1",
                "name": "Bash", "input": {"command": "echo hi"}}]
        }}),
    ));
    assert!(matches!(
        &end.events[0],
        AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, tool_name, args })
            if tool_call_id == "call_1" && tool_name == "Bash" && args["command"] == "echo hi"
    ));
    assert!(matches!(
        &end.events[1],
        AgentEvent::Session(SessionEvent::ToolPresentationUpdated { presentation, .. })
            if presentation.category == octarium_domain::session::tool::ToolCategory::Execute
    ));
    assert!(matches!(
        &end.events[2],
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if matches!(message.content_blocks(), [ContentBlock::ToolCall { id, .. }] if id == "call_1")
    ));

    let result = projection.frame(frame(
        "user",
        json!({
            "parent_tool_use_id": null,
            "message": {
                "role": "user",
                "content": [{"type": "tool_result", "tool_use_id": "call_1", "is_error": false, "content": "hi"}]
            }
        }),
    ));
    assert!(matches!(
        &result.events[0],
        AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, tool_name, state, is_error, .. })
            if tool_call_id == "call_1"
                && tool_name == "Bash"
                && *state == octarium_domain::session::activity::ActivityState::Succeeded
                && !*is_error
    ));
    assert!(matches!(
        &result.events[1],
        AgentEvent::Session(SessionEvent::MessageEnd { message })
            if message.role == MessageRole::ToolResult
                && message.tool_call_id.as_deref() == Some("call_1")
                && message.tool_name.as_deref() == Some("Bash")
                && !message.is_error
                && message.result_presentation.as_ref().is_some_and(|p| {
                    p.category == octarium_domain::session::tool::ToolCategory::Execute
                        && p.state == Some(octarium_domain::session::activity::ActivityState::Succeeded)
                })
    ));
}

#[test]
fn native_per_block_assistant_frames_keep_thinking_text_and_tool_in_order() {
    let mut projection = Projection::new("session".into());
    projection.prompt_accepted(&prompt_frame("hello", &[], "session"));
    let stream = |event: Value| {
        frame(
            "stream_event",
            json!({"api_message_id": "msg", "event": event}),
        )
    };
    let start = |index, content_block: Value| {
        stream(
            json!({"type": "content_block_start", "index": index, "content_block": content_block}),
        )
    };
    let stop = |index| stream(json!({"type": "content_block_stop", "index": index}));
    let assistant = |uuid, content: Value| {
        frame(
            "assistant",
            json!({"uuid": uuid, "message": {
                "id": "msg", "role": "assistant", "content": [content], "stop_reason": null
            }}),
        )
    };
    let events: Vec<_> = [
        stream(json!({"type": "message_start", "message": {"id": "msg", "role": "assistant"}})),
        frame("system", json!({"subtype": "thinking_tokens", "tokens": 9})),
        start(0, json!({"type": "thinking", "thinking": ""})),
        stream(json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "checking"}})),
        assistant(
            "thinking",
            json!({"type": "thinking", "thinking": "checking facts"}),
        ),
        stop(0),
        start(1, json!({"type": "text", "text": ""})),
        stream(json!({"type": "content_block_delta", "index": 1,
            "delta": {"type": "text_delta", "text": "Reading"}})),
        assistant("text", json!({"type": "text", "text": "Reading"})),
        stop(1),
        start(
            2,
            json!({"type": "tool_use", "id": "call", "name": "Read", "input": {}}),
        ),
        stream(json!({"type": "content_block_delta", "index": 2,
            "delta": {"type": "input_json_delta", "partial_json": "{\"file_path\":"}})),
        assistant(
            "tool",
            json!({"type": "tool_use", "id": "call", "name": "Read",
            "input": {"file_path": "README.md"}}),
        ),
        stop(2),
        stream(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})),
        stream(json!({"type": "message_stop"})),
        frame(
            "user",
            json!({"message": {"role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "call", "content": "ok"
            }]}}),
        ),
        frame("result", json!({"subtype": "success", "is_error": false})),
    ]
    .into_iter()
    .flat_map(|raw| projection.frame(raw).events)
    .collect();
    // The neutral draft has one unkeyed update stream. Each native assistant
    // receipt settles its own slot-0 draft before the next block begins.
    let mut conversation = octarium_domain::session::projection::ConversationState::default();
    let mut step = Vec::new();
    for event in &events {
        if let AgentEvent::Session(event) = event {
            conversation.apply(event.clone());
        }
        match event {
            AgentEvent::Session(SessionEvent::MessageStart { .. }) => step.push("draft"),
            AgentEvent::Session(SessionEvent::MessageUpdate {
                delta: MessageDelta::Thinking { index: 0, .. },
            }) => step.push("thinking delta"),
            AgentEvent::Session(SessionEvent::MessageUpdate {
                delta: MessageDelta::Text { index: 0, .. },
            }) => step.push("text delta"),
            AgentEvent::Session(SessionEvent::MessageEnd { message }) => {
                if message.role == MessageRole::ToolResult {
                    assert_eq!(message.tool_call_id.as_deref(), Some("call"));
                    assert_eq!(message.tool_name.as_deref(), Some("Read"));
                    step.push("tool result message");
                } else {
                    assert_eq!(message.producer_message_id.as_deref(), Some("msg"));
                    step.push(match message.content_blocks() {
                        [ContentBlock::Thinking(text)] if text == "checking facts" => {
                            "thinking receipt"
                        }
                        [ContentBlock::Text(text)] if text == "Reading" => "text receipt",
                        [ContentBlock::ToolCall { id, .. }] if id == "call" => "tool receipt",
                        other => panic!("unexpected assistant blocks: {other:?}"),
                    });
                }
            }
            AgentEvent::Session(SessionEvent::ToolStart { args, .. }) => {
                assert_eq!(args["file_path"], "README.md");
                step.push("tool start");
            }
            AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, .. }) => {
                assert_eq!(tool_call_id, "call");
                step.push("tool result");
            }
            AgentEvent::Session(SessionEvent::TurnEnd { .. }) => step.push("turn end"),
            AgentEvent::Unknown { origin, .. } => panic!("unexpected unknown frame: {origin}"),
            _ => {}
        }
    }
    assert!(conversation.streaming.is_none());
    assert!(conversation.suspended_streams.is_empty());
    assert_eq!(
        step,
        [
            "draft",
            "thinking delta",
            "thinking receipt",
            "draft",
            "text delta",
            "text receipt",
            "draft",
            "tool start",
            "tool receipt",
            "tool result",
            "tool result message",
            "turn end"
        ]
    );
}

#[test]
fn a_turn_result_carries_absolute_usage_and_terminal_events() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    let first = projection.frame(frame(
        "result",
        json!({
            "subtype": "success",
            "is_error": false,
            "session_id": "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
            "usage": {"input_tokens": 5, "output_tokens": 2, "cache_read_input_tokens": 0},
            "modelUsage": {"claude-sonnet-4-5": {"input_tokens": 5, "output_tokens": 2}}
        }),
    ));
    assert!(matches!(
        &first.events[0],
        AgentEvent::Session(SessionEvent::UsageUpdated(snapshot))
            if snapshot.last.input == 5 && snapshot.counters_available == Some(true)
    ));
    assert!(matches!(
        &first.events[1],
        AgentEvent::Session(SessionEvent::TurnEnd { .. })
    ));
    assert!(matches!(
        &first.events[2],
        AgentEvent::Session(SessionEvent::AgentEnd { will_retry: false })
    ));
    assert!(matches!(
        &first.events[3],
        AgentEvent::Session(SessionEvent::AgentSettled)
    ));
    assert!(!projection.selection().is_streaming.unwrap_or(true));
}

#[test]
fn an_interrupted_turn_is_not_reported_as_a_failure() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    projection.prompt_accepted(&prompt_frame("hello", &[], "session"));
    projection.set_aborted();
    let decoded = projection.frame(frame(
        "result",
        json!({"subtype": "error_during_execution", "is_error": true, "result": "interrupted"}),
    ));
    assert!(
        !decoded
            .events
            .iter()
            .any(|event| matches!(event, AgentEvent::Diagnostic(_)))
    );
    assert!(
        decoded
            .events
            .iter()
            .any(|event| matches!(event, AgentEvent::Session(SessionEvent::TurnEnd { .. })))
    );
}

#[test]
fn permission_requests_are_delegated_and_unknown_requests_are_refused() {
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    init(&mut projection);
    let decoded = projection.frame(frame(
        "control_request",
        json!({
            "request_id": "req-1",
            "request": {
                "subtype": "can_use_tool",
                "tool_name": "Write",
                "input": {"file_path": "/tmp/x"},
                "description": "/tmp/x",
                "tool_use_id": "call_9"
            }
        }),
    ));
    let permission = decoded.permission.expect("delegated decision");
    assert_eq!(permission.request_id, "req-1");
    assert_eq!(permission.tool_name, "Write");

    let denied = projection.frame(frame(
        "system",
        json!({"subtype": "permission_denied", "tool_use_id": "call_9", "tool_name": "Write"}),
    ));
    assert!(matches!(
        &denied.events[0],
        AgentEvent::PermissionSettled { request, timed_out: false } if request == "req-1"
    ));

    let unsupported = projection.frame(frame(
        "control_request",
        json!({"request_id": "req-2", "request": {"subtype": "mcp_message"}}),
    ));
    assert!(unsupported.permission.is_none());
    assert_eq!(unsupported.replies.len(), 1);
    assert_eq!(
        unsupported.replies[0]["response"]["error_code"],
        "unsupported_request"
    );
}

#[test]
fn tool_boundaries_are_delegated_with_their_child_identity() {
    let mut projection = Projection::new("session".into());
    let decoded = projection.frame(frame(
        "control_request",
        json!({
            "request_id": "hook-1",
            "request": {
                "subtype": "hook_callback",
                "callback_id": STEER_CALLBACK_ID,
                "input": {
                    "agent_id": "child-1",
                    "agent_type": "Explore",
                    "hook_event_name": "PreToolUse",
                    "tool_name": "Bash",
                    "tool_use_id": "call_child"
                },
                "tool_use_id": "call_child"
            }
        }),
    ));
    let hook = decoded.hook.expect("delegated boundary");
    assert_eq!(hook.request_id, "hook-1");
    assert_eq!(hook.agent_id.as_deref(), Some("child-1"));
    assert_eq!(hook.agent_type.as_deref(), Some("Explore"));
    assert_eq!(hook.tool_use_id.as_deref(), Some("call_child"));
    // No immediate reply: the worker decides using its steering queue.
    assert!(decoded.replies.is_empty());

    let answer = hook_response("hook-1", Some("User steer from Octarium: more"));
    assert_eq!(
        answer["response"]["response"]["hookSpecificOutput"]["additionalContext"],
        "User steer from Octarium: more"
    );
    let keep = hook_response("hook-1", None);
    assert!(
        keep["response"]["response"]
            .get("hookSpecificOutput")
            .is_none()
    );
    let register = hooks_frame();
    assert_eq!(
        register["request"]["hooks"]["PreToolUse"][0]["matcher"],
        "*"
    );
    assert_eq!(
        register["request"]["hooks"]["PreToolUse"][0]["hookCallbackIds"][0],
        STEER_CALLBACK_ID
    );
}

#[test]
fn malformed_and_unknown_frames_stay_evidence() {
    assert!(decode_line("not json").is_err());
    assert!(decode_line("[]").is_err());
    assert!(decode_line("{\"type\":\"\"}").is_err());
    let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
    let decoded = projection.frame(default_frame());
    assert!(matches!(
        &decoded.events[0],
        AgentEvent::Unknown { origin, .. } if origin == "claude:mystery"
    ));
    let hook = projection.frame(frame(
        "system",
        json!({"subtype": "hook_started", "hook_name": "SessionStart"}),
    ));
    assert!(matches!(
        &hook.events[0],
        AgentEvent::Unknown { origin, .. } if origin == "claude:system:hook_started"
    ));
}

fn default_frame() -> Value {
    json!({"type": "mystery", "payload": 1})
}

#[test]
fn prompts_follow_the_agent_user_frame_shape() {
    let image = octarium_domain::session::PromptImage {
        mime_type: "image/png".into(),
        data: "AAAA".into(),
        display_name: None,
    };
    let frame = prompt_frame("hello", std::slice::from_ref(&image), "session-1");
    assert_eq!(frame["type"], "user");
    assert_eq!(frame["session_id"], "session-1");
    let content = frame["message"]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(content[0]["text"], "hello");
    assert_eq!(content[1]["source"]["media_type"], "image/png");
    assert_eq!(content[1]["source"]["data"], "AAAA");
}

#[test]
fn tool_result_text_prefers_text_blocks() {
    assert_eq!(crate::tools::result_text(&json!("plain")), "plain");
    assert_eq!(
        crate::tools::result_text(
            &json!([{"type": "text", "text": "a"}, {"type": "text", "text": "b"}])
        ),
        "a\nb"
    );
    assert_eq!(crate::tools::result_text(&json!(null)), "");
}

#[test]
fn catalog_builds_capabilities_for_non_default_models_with_efforts_or_without_reasoning() {
    let models = [
        json!({
            "value": "default",
            "displayName": "Default",
            "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high"],
            "resolvedModel": "claude-sonnet-4-5"
        }),
        json!({
            "value": "opus",
            "displayName": "Opus",
            "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high", "max"]
        }),
        json!({
            "value": "haiku",
            "displayName": "Haiku",
            "supportsEffort": false
        }),
    ]
    .iter()
    .filter_map(model_from_wire)
    .collect();
    let settings = json!({
        "applied": { "model": "claude-sonnet-4-5", "effort": "high" }
    });
    let catalog = catalog_from_models(models, &settings);
    assert_eq!(catalog.capabilities.len(), 3);
    let opus = catalog
        .capabilities_of(&octarium_agent_protocol::ModelIdentity::new(
            "claude", "opus",
        ))
        .expect("opus capability");
    assert_eq!(
        opus.levels,
        [
            ThinkingLevel::Low,
            ThinkingLevel::Medium,
            ThinkingLevel::High,
            ThinkingLevel::Max,
        ]
    );
    assert_eq!(opus.default_thinking, ThinkingLevel::High);
    let haiku = catalog
        .capabilities_of(&octarium_agent_protocol::ModelIdentity::new(
            "claude", "haiku",
        ))
        .expect("haiku capability");
    assert_eq!(haiku.levels, [ThinkingLevel::Off]);
    assert_eq!(haiku.default_thinking, ThinkingLevel::Off);
}

#[test]
fn effort_defaults_when_get_settings_omits_applied_effort_and_matches_family_alias() {
    let models = [
        json!({
            "value": "default",
            "displayName": "Default",
            "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high"]
        }),
        json!({
            "value": "sonnet",
            "displayName": "Sonnet",
            "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high"]
        }),
    ]
    .iter()
    .filter_map(model_from_wire)
    .collect();
    let catalog = catalog_from_models(models, &json!({"applied": {"model": "default"}}));
    assert_eq!(catalog.default.thinking, Some(ThinkingLevel::Medium));

    let mut projection = Projection::new("session".into());
    projection.initialize(
        &json!({
            "models": [
                {
                    "value": "default",
                    "displayName": "Default",
                    "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high"]
                },
                {
                    "value": "sonnet",
                    "displayName": "Sonnet",
                    "supportsEffort": true,
                    "supportedEffortLevels": ["low", "medium", "high"]
                }
            ]
        }),
        false,
    );
    projection.observe_settings(&json!({"applied": {"model": "claude-sonnet-4-5"}}));
    let selected = projection.selection();
    assert_eq!(
        selected.model.as_ref().map(|m| m.id.as_str()),
        Some("sonnet")
    );
    assert_eq!(selected.thinking_level, Some(ThinkingLevel::Medium));
    assert!(selected.settings.unwrap().thinking_available);
}

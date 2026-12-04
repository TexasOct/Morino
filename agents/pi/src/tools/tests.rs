use octarium_domain::session::projection::{ConversationState, StreamingBlock};
use serde_json::json;

use super::*;

fn apply_wire(state: &mut ConversationState, raw: Value) {
    let crate::protocol::DecodedRecord::Event(event) = crate::protocol::decode_record(raw) else {
        panic!("expected public wire event")
    };
    for event in events(SessionEvent::from(*event)) {
        state.apply(event);
    }
}

#[test]
fn source_profile_and_headers_share_vocabulary_and_preserve_unknown_scalars() {
    for (name, expected) in [
        ("functions.read", ToolCategory::Read),
        ("write", ToolCategory::Write),
        ("bash", ToolCategory::Execute),
        ("subagent", ToolCategory::Delegate),
        ("future", ToolCategory::Generic),
    ] {
        assert_eq!(profile().resolve(name), expected);
        assert_eq!(presentation(name, &json!({}), "").category, expected);
    }
    let facts = presentation(
        "functions.read",
        &json!({"path":"src/你好.rs","offset":12}),
        "",
    );
    assert_eq!(facts.target.as_deref(), Some("src/你好.rs"));
    assert_eq!(facts.preview, "12");
    let facts = presentation(
        "future",
        &json!({"query":"α; β","nested":{"secret":"not summarized"}}),
        "",
    );
    assert_eq!(facts.preview, "α; β");
    assert!(facts.command.is_none() && facts.execution_sources.is_empty());
    let facts = presentation(
        "bash",
        &json!({"command":"printf 'α; β'", "cwd":"/irrelevant"}),
        "",
    );
    assert_eq!(facts.command.as_deref(), Some("printf 'α; β'"));
    assert_eq!(facts.execution_sources, ["printf 'α; β'"]);
}

#[test]
fn execute_preview_leads_with_the_runtime_and_shows_the_instruction() {
    let facts = presentation(
        "ctx_execute",
        &json!({"language":"shell","code":"git log --oneline -5","intent":"recent changes"}),
        "",
    );
    assert_eq!(facts.category, ToolCategory::Execute);
    assert_eq!(
        facts.preview,
        "shell · git log --oneline -5 · recent changes"
    );
    assert_eq!(facts.execution_sources, ["git log --oneline -5"]);
    assert!(facts.command.is_none());
    let facts = presentation(
        "ctx_execute",
        &json!({"language":"python","code":"print(1)\nprint(2)"}),
        "",
    );
    assert_eq!(facts.preview, "python · print(1)\nprint(2)");
    let facts = presentation("bash", &json!({"command":"cargo ck -p octarium-pi"}), "");
    assert_eq!(facts.preview, "cargo ck -p octarium-pi");
}

#[test]
fn public_partial_toolcall_preserves_identity_arguments_and_evolving_facts() {
    let mut state = ConversationState::default();
    let call = |args| json!({"type":"toolCall","id":"native-call","name":"read","arguments":args});
    let first = call(json!({}));
    apply_wire(
        &mut state,
        json!({"type":"message_update","assistantMessageEvent":{
        "type":"toolcall_start","contentIndex":0,"partial":{"role":"assistant","content":[first]}}}),
    );
    assert!(
        matches!(&state.streaming.as_ref().unwrap().blocks[&0], StreamingBlock::ToolCall {id,name,..}
        if id=="native-call" && name=="read")
    );
    let complete = call(json!({"path":"src/你好.rs","offset":12}));
    apply_wire(
        &mut state,
        json!({"type":"message_update","assistantMessageEvent":{
        "type":"toolcall_delta","contentIndex":0,"delta":"{\"path\":\"src/你好.rs\",\"offset\":12}",
        "partial":{"role":"assistant","content":[complete]}}}),
    );
    let streaming = state.streaming.as_ref().unwrap();
    assert_eq!(
        streaming.tool_presentations["native-call"]
            .target
            .as_deref(),
        Some("src/你好.rs")
    );
    assert!(
        matches!(&streaming.blocks[&0], StreamingBlock::ToolCall {argument_buffer,..} if argument_buffer.to_string().contains("你好"))
    );
    apply_wire(
        &mut state,
        json!({"type":"message_update","assistantMessageEvent":{
        "type":"toolcall_end","contentIndex":0,"toolCall":complete}}),
    );
    let streaming = state.streaming.as_ref().unwrap();
    assert!(
        matches!(&streaming.blocks[&0], StreamingBlock::ToolCall {arguments,..} if arguments.value()["offset"]==12)
    );
    let canonical =
        crate::protocol::normalize_message(json!({"role":"assistant","content":[complete]}));
    assert_eq!(streaming.tool_presentations, canonical.tool_presentations);
}

#[test]
fn output_annotations_never_settle_a_tool_and_real_end_retains_typed_output() {
    let mut state = ConversationState::default();
    for raw in [
        json!({"type":"tool_execution_start","toolCallId":"call","toolName":"read","args":{"path":"a.rs"}}),
        json!({"type":"tool_execution_update","toolCallId":"call","toolName":"read","partialResult":{"content":[{"type":"text","text":"partial"}]}}),
    ] {
        apply_wire(&mut state, raw);
    }
    assert_eq!(
        state.activities["call"]
            .presentation
            .as_ref()
            .unwrap()
            .target
            .as_deref(),
        Some("a.rs")
    );
    assert_eq!(state.activities["call"].state, ActivityState::Running);
    assert_eq!(
        state.activities["call"].output.as_ref().unwrap(),
        &[ContentBlock::Text("partial".into())]
    );
    apply_wire(
        &mut state,
        json!({"type":"tool_execution_end","toolCallId":"call","toolName":"read","result":{
        "content":[{"type":"text","text":"complete"}]},"isError":false}),
    );
    assert_eq!(state.activities["call"].state, ActivityState::Succeeded);
    assert!(state.activities["call"].output_final);
    assert_eq!(
        state.activities["call"].output.as_ref().unwrap(),
        &[ContentBlock::Text("complete".into())]
    );
}

#[test]
fn live_and_canonical_result_outcomes_share_the_same_pi_rule() {
    for (details, expected) in [
        (json!({"cancelled":true}), ActivityState::Cancelled),
        (json!({"exitCode":1}), ActivityState::Failed),
        (json!({"exitCode":0}), ActivityState::Succeeded),
    ] {
        let mut state = ConversationState::default();
        apply_wire(
            &mut state,
            json!({"type":"tool_execution_start",
            "toolCallId":"call", "toolName":"bash", "args":{"command":"fixture"}}),
        );
        let result = json!({"content":[{"type":"text","text":"kept"}],"details":details});
        apply_wire(
            &mut state,
            json!({"type":"tool_execution_end", "toolCallId":"call",
            "toolName":"bash", "isError":false, "result":result}),
        );
        let canonical = crate::protocol::normalize_message(json!({"role":"toolResult",
            "toolCallId":"call", "toolName":"bash", "content":result["content"], "details":details}));
        assert_eq!(canonical.state, Some(expected));
        assert_eq!(state.activities["call"].state, expected);
    }
}

#[test]
fn workflow_designation_is_source_owned_exact_and_refuses_ambiguity() {
    let call = || ContentBlock::ToolCall {
        id: "flow".into(),
        name: "subagent".into(),
        arguments: json!({"workflow":true}).into(),
        argument_buffer: String::new(),
    };
    let source = "α\r\n```js workflow\r\nawait run('你好');\r\n```\r\n";
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(source.into()), call()],
        json!({}),
    );
    annotate(&mut message);
    let range = &message.execution_ranges[&0][0];
    assert_eq!(
        &source[range.clone()],
        "```js workflow\r\nawait run('你好');\r\n```\r\n"
    );
    message.blocks.insert(
        1,
        ContentBlock::Text("```javascript workflow\nx();\n```".into()),
    );
    annotate(&mut message);
    assert!(message.execution_ranges.is_empty());
    let mut unclosed = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("```js workflow\nx();".into()), call()],
        json!({}),
    );
    annotate(&mut unclosed);
    assert!(unclosed.execution_ranges.is_empty());
}

#[test]
fn namespaced_workflow_code_has_the_same_live_and_canonical_designation() {
    let source = "说明\n\n```js workflow\nawait run('你好');\n```\n";
    for name in ["subagent", "functions.subagent"] {
        for workflow in [json!(true), json!("true")] {
            let blocks = json!([
                {"type":"text", "text":source},
                {"type":"toolCall", "id":"flow", "name":name,
                 "arguments":{"workflow":workflow}}
            ]);
            let message = crate::protocol::normalize_message(json!({
                "role":"assistant", "content":blocks
            }));
            assert_eq!(message.execution_ranges.len(), 1, "{name}");
            assert_eq!(
                message.tool_presentations["flow"].execution_sources,
                ["await run('你好');"],
                "canonical {name}"
            );
            let mut state = ConversationState::default();
            apply_wire(
                &mut state,
                json!({"type":"message_start", "message":{
                "role":"assistant", "content":[{"type":"text", "text":source}]}}),
            );
            apply_wire(
                &mut state,
                json!({"type":"message_update", "assistantMessageEvent":{
                "type":"toolcall_start", "contentIndex":1,
                "partial":{"role":"assistant", "content":blocks}}}),
            );
            assert_eq!(
                state.streaming.as_ref().unwrap().tool_presentations["flow"].execution_sources,
                message.tool_presentations["flow"].execution_sources,
                "live {name}"
            );
        }
    }
    // A malformed/mixed workflow request cannot designate a neighboring example.
    for arguments in [
        json!({"workflow":false}),
        json!({"workflow":true,"action":"status"}),
    ] {
        let message = crate::protocol::normalize_message(json!({"role":"assistant", "content":[
            {"type":"text", "text":source},
            {"type":"toolCall", "id":"flow", "name":"functions.subagent", "arguments":arguments}
        ]}));
        assert!(message.execution_ranges.is_empty());
        assert!(
            message.tool_presentations["flow"]
                .execution_sources
                .is_empty()
        );
    }
}

#[test]
fn child_tool_evidence_uses_the_same_typed_output_and_invocation_facts() {
    use octarium_domain::session::subagents::InspectionMessage;
    let mut start: InspectionMessage = serde_json::from_value(json!({"role":"assistant","kind":"toolCall","text":"",
        "toolEvent":{"type":"tool_execution_start","toolCallId":"child-call","toolName":"read","args":{"path":"child.rs"}}})).unwrap();
    crate::agent::child::normalize_child_message(&mut start);
    assert!(
        start
            .normalized
            .as_ref()
            .unwrap()
            .execution
            .iter()
            .any(|event| matches!(event,
        SessionEvent::ToolPresentationUpdated { tool_call_id, presentation, .. }
            if tool_call_id=="child-call" && presentation.target.as_deref()==Some("child.rs")))
    );
    let mut end: InspectionMessage = serde_json::from_value(json!({"role":"tool","kind":"toolResult","text":"done",
        "toolEvent":{"type":"tool_execution_end","toolCallId":"child-call","toolName":"read","result":{"content":[{"type":"text","text":"done"}]},"isError":false}})).unwrap();
    crate::agent::child::normalize_child_message(&mut end);
    assert!(end.normalized.as_ref().unwrap().execution.iter().any(|event| matches!(event,
        SessionEvent::ToolOutputUpdated { blocks, final_output:true, .. } if blocks==&[ContentBlock::Text("done".into())])));
}

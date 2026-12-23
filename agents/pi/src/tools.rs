//! Pi-owned tool vocabulary and invocation presentation. UI sees facts only.

use std::{collections::BTreeMap, ops::Range};

use octarium_agent_protocol::ToolDisplayProfile;
use octarium_domain::session::{
    activity::ActivityState,
    event::SessionEvent,
    message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
    tool::{ToolCategory, ToolPresentation},
};
use serde_json::Value;

const CATEGORIES: &[(ToolCategory, &[&str])] = &[
    (ToolCategory::Read, &["read", "Read", "ls"]),
    (ToolCategory::Write, &["write", "Write"]),
    (ToolCategory::Edit, &["edit", "Edit", "apply_patch"]),
    (
        ToolCategory::Search,
        &[
            "grep",
            "glob",
            "rg",
            "find",
            "search",
            "symbol_search",
            "ast_grep_search",
            "pi-worker-search",
        ],
    ),
    (
        ToolCategory::Execute,
        &[
            "bash",
            "Bash",
            "exec",
            "execute",
            "ctx_execute",
            "ctx_execute_file",
            "ctx_batch_execute",
            "codemode",
        ],
    ),
    (
        ToolCategory::Delegate,
        &[
            "agent",
            "task",
            "subagent",
            "trellis_subagent",
            "BranchAgent",
            "pi-worker",
            "jev-agents",
        ],
    ),
    (
        ToolCategory::Network,
        &["fetch_content", "pi-worker-fetch", "web_search"],
    ),
];

pub(crate) fn category(name: &str) -> ToolCategory {
    let name = name.rsplit('.').next().unwrap_or(name);
    CATEGORIES
        .iter()
        .find(|(_, names)| names.contains(&name))
        .map_or(ToolCategory::Generic, |(category, _)| *category)
}

/// Tool-name presentation supplied by the Pi protocol adapter.
pub fn profile() -> ToolDisplayProfile {
    let mut profile = ToolDisplayProfile::new();
    for (category, names) in CATEGORIES {
        for name in *names {
            profile = profile
                .exact(*name, *category)
                .exact(format!("functions.{name}"), *category);
        }
    }
    profile
}
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}
pub(crate) fn presentation(name: &str, arguments: &Value, buffer: &str) -> ToolPresentation {
    let buffered = serde_json::from_str::<Value>(buffer).ok();
    let arguments = buffered.as_ref().unwrap_or(arguments);
    let category = category(name);
    let file = matches!(
        category,
        ToolCategory::Read | ToolCategory::Write | ToolCategory::Edit
    );
    let mut facts = ToolPresentation::default();
    facts.category = category;
    if file {
        facts.target = ["path", "filePath"]
            .iter()
            .find_map(|key| arguments[*key].as_str())
            .map(Into::into);
    }
    let preferred: &[&str] = match category {
        // `command` covers shell tools; `code` covers sandboxed runners such as
        // `ctx_execute`, whose only instruction is the script itself. Language
        // names the runtime it runs on, so it leads the collapsed summary.
        ToolCategory::Execute => &["command", "language", "code", "intent"],
        ToolCategory::Delegate => &["description", "task", "prompt"],
        _ => &[],
    };
    let mut parts = preferred
        .iter()
        .filter_map(|key| scalar(&arguments[*key]))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        if let Some(object) = arguments.as_object() {
            parts = object
                .iter()
                .filter(|(key, _)| !(file && matches!(key.as_str(), "path" | "filePath")))
                .filter_map(|(_, value)| scalar(value))
                .collect();
        } else if let Some(value) = scalar(arguments) {
            parts.push(value);
        }
    }
    facts.preview = if parts.is_empty() && !buffer.trim_start().starts_with(['{', '[']) {
        buffer.into()
    } else {
        parts.join(" · ")
    };
    if category == ToolCategory::Execute {
        facts.command = arguments["command"].as_str().map(Into::into);
    }
    if category == ToolCategory::Execute {
        facts.execution_sources = ["code", "command", "script", "input"]
            .iter()
            .filter_map(|key| arguments[*key].as_str())
            .map(Into::into)
            .collect();
    }
    facts
}

/// One Pi-native outcome rule shared by live lifecycle and canonical replay.
pub(crate) fn result_state(
    raw: &Value,
    details: Option<&Value>,
    is_error: bool,
    aborted: bool,
) -> ActivityState {
    if aborted
        || raw["cancelled"] == true
        || details.is_some_and(|value| value["cancelled"] == true)
    {
        ActivityState::Cancelled
    } else if is_error
        || raw["exitCode"].as_i64().is_some_and(|code| code != 0)
        || details.is_some_and(|value| value["exitCode"].as_i64().is_some_and(|code| code != 0))
    {
        ActivityState::Failed
    } else {
        ActivityState::Succeeded
    }
}

pub fn annotate(message: &mut NormalizedMessage) {
    message.state = Some(if message.was_aborted() {
        ActivityState::Cancelled
    } else if message.is_error || message.was_failed() {
        ActivityState::Failed
    } else {
        ActivityState::Succeeded
    });
    let facts = message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            } => Some((
                id.clone(),
                presentation(name, &arguments.value(), argument_buffer),
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    message.tool_presentations.extend(facts);
    if matches!(
        message.role,
        MessageRole::ToolResult | MessageRole::BashExecution
    ) {
        if message.role == MessageRole::BashExecution {
            message.tool_name.get_or_insert_with(|| "bash".into());
        }
        let name = message.tool_name.as_deref().unwrap_or_default();
        let mut facts = presentation(name, &Value::Null, "");
        facts.preview = message.plain_text();
        if message.role == MessageRole::BashExecution {
            facts.category = ToolCategory::Execute;
            facts.command = message.raw.value()["command"].as_str().map(Into::into);
            facts.preview = facts.command.clone().unwrap_or_default();
        }
        facts.state = Some(result_state(
            &message.raw.value(),
            message.details.as_ref().map(|raw| raw.value()).as_deref(),
            message.is_error || message.was_failed(),
            message.was_aborted(),
        ));
        message.state = facts.state;
        message.result_presentation = Some(facts);
    }
    message.execution_ranges.clear();
    if message.role == MessageRole::Assistant {
        let mut facts = std::mem::take(&mut message.tool_presentations);
        if let Some((index, range)) = designate_workflow(&message.blocks, &mut facts) {
            message.execution_ranges.insert(index, vec![range]);
        }
        message.tool_presentations = facts;
    }
}

pub fn events(event: SessionEvent) -> Vec<SessionEvent> {
    match &event {
        SessionEvent::ToolStart {
            tool_call_id,
            tool_name,
            args,
        } => {
            let annotation = SessionEvent::ToolPresentationUpdated {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                presentation: presentation(tool_name, args, ""),
            };
            vec![event, annotation]
        }
        SessionEvent::ToolUpdate {
            tool_call_id,
            tool_name,
            partial_result,
        } => {
            let annotation = SessionEvent::ToolOutputUpdated {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                blocks: output(partial_result),
                final_output: false,
            };
            vec![event, annotation]
        }
        SessionEvent::ToolEnd {
            tool_call_id,
            tool_name,
            result,
            ..
        } => {
            let annotation = SessionEvent::ToolOutputUpdated {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                blocks: output(result),
                final_output: true,
            };
            // The annotation is admitted while the matching invocation is live;
            // the actual end, not the annotation, then settles it.
            vec![annotation, event]
        }
        _ => vec![event],
    }
}
pub(crate) fn output(raw: &Value) -> Vec<ContentBlock> {
    raw["content"]
        .as_array()
        .map(|content| {
            content
                .iter()
                .cloned()
                .map(crate::protocol::normalize_block)
                .collect()
        })
        .unwrap_or_default()
}

/// The public Pi partial contains the current tool block, unlike the older
/// synthetic top-level id/toolName fixture. Retain the original delta too.
pub(crate) fn delta(raw: &Value, mut delta: MessageDelta) -> MessageDelta {
    let partial = raw.get("partial");
    let mut facts = BTreeMap::new();
    if let Some(blocks) = partial.and_then(|partial| partial["content"].as_array()) {
        if let MessageDelta::ToolStart { index, .. } = &delta
            && let Some(block) = blocks.get(*index)
            && let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str())
        {
            delta = MessageDelta::ToolStart {
                index: *index,
                id: id.into(),
                name: name.into(),
            };
        }
        for block in blocks {
            if block["type"] == "toolCall"
                && let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str())
            {
                facts.insert(id.into(), presentation(name, &block["arguments"], ""));
            }
        }
    }
    if let MessageDelta::ToolEnd {
        block:
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            },
        ..
    } = &delta
    {
        facts.insert(
            id.clone(),
            presentation(name, &arguments.value(), argument_buffer),
        );
    }
    if let Some(blocks) = partial.and_then(|partial| partial["content"].as_array()) {
        let blocks = blocks
            .iter()
            .cloned()
            .map(crate::protocol::normalize_block)
            .collect::<Vec<_>>();
        designate_workflow(&blocks, &mut facts);
    }
    if facts.is_empty() {
        delta
    } else {
        MessageDelta::Batch(vec![delta, MessageDelta::ToolPresentations(facts)])
    }
}

/// Share the source-owned workflow correspondence between canonical messages
/// and cumulative public partials. The call identity is validated by the same
/// unique-invocation rule as the range; syntax alone never supplies evidence.
fn designate_workflow(
    blocks: &[ContentBlock],
    facts: &mut BTreeMap<String, ToolPresentation>,
) -> Option<(usize, Range<usize>)> {
    let (index, range) = workflow_range(blocks)?;
    let id = blocks.iter().find_map(|block| match block {
        ContentBlock::ToolCall {
            id,
            name,
            arguments,
            ..
        } if name.rsplit('.').next() == Some("subagent") && is_workflow(&arguments.value()) => {
            Some(id)
        }
        _ => None,
    })?;
    let ContentBlock::Text(source) = &blocks[index] else {
        return None;
    };
    let fence = source[range.clone()].trim_end();
    let start = fence.find('\n')? + 1;
    let end = fence.rfind('\n')?;
    if start >= end {
        return None;
    }
    let body = fence[start..end].trim();
    if body.is_empty() {
        return None;
    }
    facts.get_mut(id)?.execution_sources.push(body.to_owned());
    Some((index, range))
}

fn is_workflow(arguments: &Value) -> bool {
    arguments["workflow"] == true || arguments["workflow"] == "true"
}

/// Pi-subagents reply-level source designation, not execution or success.
fn workflow_range(blocks: &[ContentBlock]) -> Option<(usize, Range<usize>)> {
    let calls = blocks
        .iter()
        .filter_map(|block| {
            let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
            else {
                return None;
            };
            if name.rsplit('.').next() != Some("subagent") {
                return None;
            }
            let arguments = arguments.value();
            is_workflow(&arguments).then_some((id, arguments))
        })
        .collect::<Vec<_>>();
    let [(id, arguments)] = calls.as_slice() else {
        return None;
    };
    if id.trim().is_empty()
        || ["action", "agent", "task", "step"]
            .iter()
            .any(|field| arguments.get(field).is_some())
        || blocks
            .iter()
            .filter(
                |block| matches!(block, ContentBlock::ToolCall { id: other, .. } if other == *id),
            )
            .count()
            != 1
    {
        return None;
    }
    let mut text = String::new();
    let mut spans = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if let ContentBlock::Text(source) = block {
            if !spans.is_empty() {
                text.push('\n');
            }
            let start = text.len();
            text.push_str(source);
            spans.push((index, start..text.len()));
        }
    }
    let mut tagged = Vec::new();
    let mut plain = Vec::new();
    let mut fence: Option<(u8, usize, u8, usize, usize)> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let raw = line.strip_suffix('\n').unwrap_or(line);
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let marker = raw.as_bytes().first().copied().unwrap_or_default();
        let length = raw.bytes().take_while(|byte| *byte == marker).count();
        if let Some((opening_marker, opening_length, kind, start, body_start)) = fence {
            if marker == opening_marker
                && length >= opening_length
                && raw[length..]
                    .bytes()
                    .all(|byte| matches!(byte, b' ' | b'\t'))
            {
                if kind != 0 {
                    let range = start..offset + line.strip_suffix('\n').unwrap_or(line).len();
                    let empty = text[body_start..offset]
                        .chars()
                        .all(|ch| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}');
                    if kind == 2 {
                        tagged.push((range, empty));
                    } else {
                        plain.push((range, empty));
                    }
                }
                fence = None;
            }
        } else if matches!(marker, b'`' | b'~') && length >= 3 {
            let kind = match raw.trim_end_matches([' ', '\t']) {
                "```js workflow" | "```javascript workflow" => 2,
                "```js" | "```javascript" => 1,
                _ => 0,
            };
            fence = Some((marker, length, kind, offset, offset + line.len()));
        }
        offset += line.len();
    }
    if fence.is_some_and(|(_, _, kind, _, _)| kind == 2 || (kind == 1 && tagged.is_empty())) {
        return None;
    }
    let selected = if tagged.is_empty() { &plain } else { &tagged };
    let [(range, false)] = selected.as_slice() else {
        return None;
    };
    let (index, span) = spans
        .iter()
        .find(|(_, span)| range.start >= span.start && range.end <= span.end)?;
    let mut local = range.start - span.start..range.end - span.start;
    if let ContentBlock::Text(source) = &blocks[*index] {
        local.end += source[local.end..].len() - source[local.end..].trim_start().len();
    }
    Some((*index, local))
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::projection::{ConversationState, StreamingBlock};
    use serde_json::json;

    use super::*;
    use crate::protocol::DecodedRecord;

    fn apply_wire(state: &mut ConversationState, raw: Value) {
        let DecodedRecord::Event(event) = crate::protocol::decode_record(raw) else {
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
        let call =
            |args| json!({"type":"toolCall","id":"native-call","name":"read","arguments":args});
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
            let message = crate::protocol::normalize_message(
                json!({"role":"assistant", "content":[
                    {"type":"text", "text":source},
                    {"type":"toolCall", "id":"flow", "name":"functions.subagent", "arguments":arguments}
                ]}),
            );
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
}

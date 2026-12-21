//! Source-owned tool adaptation. No native item keys escape into generic UI logic.
use octarium_domain::session::{
    activity::ActivityState,
    event::SessionEvent,
    message::{ContentBlock, MessageRole, NormalizedMessage, PayloadCoverage},
    tool::{TerminalObservation, TerminalOrigin, ToolCategory, ToolPresentation},
};
use serde_json::{Value, json};

fn qualified_tool(item: &Value) -> Option<String> {
    let tool = item["tool"].as_str()?;
    let owner = if item["type"] == "mcpToolCall" {
        &item["server"]
    } else {
        &item["namespace"]
    };
    Some(
        owner
            .as_str()
            .filter(|owner| !owner.is_empty())
            .map_or_else(|| tool.to_owned(), |owner| format!("{owner}.{tool}")),
    )
}

pub(crate) fn facts(item: &Value) -> Option<(String, Value, Value, bool)> {
    let failed = matches!(
        item["status"].as_str(),
        Some("failed" | "declined" | "interrupted")
    ) || item["success"] == false
        || item["result"]["isError"] == true
        || item["error"].is_object()
        || (item["type"] == "commandExecution"
            && item["exitCode"].as_i64().is_some_and(|code| code != 0));
    let (name,args,result)=match item["type"].as_str()? {
        "commandExecution"=>("shell".into(),json!({"command":item["command"],"cwd":item["cwd"]}),json!({"content":[{"type":"text","text":item["aggregatedOutput"].as_str().unwrap_or("")}],"exitCode":item["exitCode"],"durationMs":item["durationMs"]})),
        "fileChange"=>("apply_patch".into(),json!({"paths":item["changes"].as_array().map(|changes|changes.iter().filter_map(|change|change["path"].as_str()).collect::<Vec<_>>()).unwrap_or_default(),"changes":item["changes"]}),json!({"content":[{"type":"text","text":item["changes"].as_array().map(|changes|changes.iter().filter_map(|change|change["diff"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default()}]})),
        "mcpToolCall"=>(qualified_tool(item)?,json!({"server":item["server"],"arguments":item["arguments"]}),item["result"].as_object().map(|_|item["result"].clone()).unwrap_or_else(||json!({"content":[{"type":"text","text":item["error"]["message"].as_str().unwrap_or("")}]}))),
        "dynamicToolCall"=>(qualified_tool(item)?,item["arguments"].clone(),json!({"content":item["contentItems"].as_array().cloned().unwrap_or_default()})),
        "webSearch"=>("web_search".into(),json!({"query":item["query"],"action":item["action"]}),json!({"content":item["results"].as_array().map(|results| vec![json!({"type":"text","text":serde_json::to_string(results).unwrap_or_default()})]).unwrap_or_default()})),
        "collabAgentToolCall" => (item["tool"].as_str()?.into(),json!({"prompt":item["prompt"],"receiverThreadIds":item["receiverThreadIds"],"model":item["model"],"reasoningEffort":item["reasoningEffort"]}),json!({"content":[{"type":"text","text":serde_json::to_string(&item["agentsStates"]).unwrap_or_default()}]})),
        "imageView" => ("view_image".into(),json!({"path":item["path"]}),json!({"content":[]})),
        "imageGeneration" => ("image_generation".into(), json!({"inputImages":item["inputImages"],"transparentBackground":item["transparentBackground"]}), json!({"content":[],"fileId":item["fileId"],"result":item["result"],"savedPath":item["savedPath"],"revisedPrompt":item["revisedPrompt"],"failure":item["failure"]})),
        _=>return None,
    };
    Some((name, args, result, failed))
}
/// Native status-bearing tool items must agree with their completion receipt.
/// Unknown item kinds remain opaque evidence, not a guessed terminal enum.
pub(crate) fn validate_terminal(item: &Value) -> Result<(), String> {
    let statuses: &[&str] = match item["type"].as_str() {
        Some("commandExecution" | "fileChange") => &["completed", "failed", "declined"],
        Some("mcpToolCall" | "dynamicToolCall") => &["completed", "failed"],
        Some("collabAgentToolCall") => &["completed", "failed", "interrupted"],
        Some("imageGeneration") => &["completed", "failed"],
        _ => return Ok(()),
    };
    if item["status"]
        .as_str()
        .is_some_and(|status| statuses.contains(&status))
    {
        Ok(())
    } else {
        Err("Codex tool completion has no terminal item receipt".into())
    }
}

pub(crate) fn presentation(item: &Value) -> ToolPresentation {
    let mut value = describe(item);
    value.state = facts(item).and_then(|(_, _, _, failed)| activity(item, failed));
    value
}

fn describe(item: &Value) -> ToolPresentation {
    let mut value = ToolPresentation::default();
    match item["type"].as_str() {
        Some("commandExecution") => {
            value.category = ToolCategory::Execute;
            value.terminal = Some(TerminalObservation {
                process_id: item["processId"].as_str().map(Into::into),
                origin: match item["source"].as_str() {
                    Some("agent") => Some(TerminalOrigin::Agent),
                    Some("userShell") => Some(TerminalOrigin::UserShell),
                    Some("unifiedExecStartup") => Some(TerminalOrigin::Startup),
                    Some("unifiedExecInteraction") => Some(TerminalOrigin::Interaction),
                    _ => None,
                },
                last_input: None,
            });
            value.command = item["command"].as_str().map(Into::into);
            value.preview = value.command.clone().unwrap_or_default();
            value.execution_sources = value.command.clone().into_iter().collect();
            if let Some(actions) = item["commandActions"]
                .as_array()
                .filter(|actions| !actions.is_empty())
            {
                let categories: Vec<_> = actions
                    .iter()
                    .map(|action| match action["type"].as_str() {
                        Some("read" | "listFiles") => ToolCategory::Read,
                        Some("search") => ToolCategory::Search,
                        _ => ToolCategory::Execute,
                    })
                    .collect();
                if categories.iter().all(|category| *category == categories[0]) {
                    value.category = categories[0];
                }
                let targets: Vec<_> = actions
                    .iter()
                    .filter_map(|action| action["path"].as_str())
                    .collect();
                if !targets.is_empty() {
                    value.target = Some(targets.join(", "));
                }
                value.preview = actions
                    .iter()
                    .map(|action| {
                        let details: Vec<_> = ["name", "path", "query"]
                            .iter()
                            .filter_map(|key| action[*key].as_str())
                            .collect();
                        let command = action["command"].as_str().unwrap_or("");
                        if details.is_empty() {
                            command.to_owned()
                        } else {
                            format!("{} · {command}", details.join(" · "))
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
            }
        }
        Some("fileChange") => {
            value.category = ToolCategory::Edit;
            value.target = item["changes"]
                .as_array()
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|change| change["path"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|paths| !paths.is_empty());
        }
        Some("webSearch") => {
            value.category = ToolCategory::Search;
            value.preview = item["query"].as_str().unwrap_or_default().into();
        }
        Some("collabAgentToolCall") => {
            value.category = ToolCategory::Delegate;
            value.preview = item["prompt"].as_str().unwrap_or_default().into();
        }
        Some("imageGeneration") => {
            // Returned attachment IDs/paths remain evidence, not host read authority.
            value.preview = item["revisedPrompt"].as_str().unwrap_or_default().into();
        }
        Some("imageView") => {
            value.category = ToolCategory::Read;
            value.target = item["path"].as_str().map(Into::into);
        }
        Some("mcpToolCall" | "dynamicToolCall") => {
            value.target = if item["type"] == "mcpToolCall" {
                item["server"].as_str()
            } else {
                item["namespace"].as_str()
            }
            .map(Into::into);
            value.preview = item
                .get("arguments")
                .map(|arguments| match arguments {
                    Value::String(text) => text.clone(),
                    _ => arguments.to_string(),
                })
                .unwrap_or_default();
        }
        _ => {}
    }
    value
}

fn activity(item: &Value, failed: bool) -> Option<ActivityState> {
    match item["status"].as_str() {
        Some("inProgress" | "in_progress") => Some(ActivityState::Running),
        Some("interrupted") => Some(ActivityState::Interrupted),
        Some("declined") => Some(ActivityState::Cancelled),
        Some("failed") => Some(ActivityState::Failed),
        Some("completed") => Some(if failed {
            ActivityState::Failed
        } else {
            ActivityState::Succeeded
        }),
        // These native item variants have no status. A recorded completion is
        // A recorded completion supplies the state for status-less items.
        _ => None,
    }
}

/// Preserve observed file execution output separately from the authoritative
/// terminal diff. Callers validate its exact item identity and byte bound.
fn with_observed_output(mut result: Value, observed: Option<&str>) -> Value {
    if let Some(output) = observed {
        result["content"]
            .as_array_mut()
            .expect("normalized tool content")
            .insert(0, json!({"type":"text","text":output}));
    }
    result
}

pub(crate) struct CompletedTool {
    name: String,
    args: Value,
    result: Value,
    failed: bool,
    presentation: ToolPresentation,
    state: ActivityState,
}

impl CompletedTool {
    pub(crate) fn parse(item: &Value) -> Result<Option<Self>, String> {
        validate_terminal(item)?;
        let Some((name, args, result, failed)) = facts(item) else {
            return Ok(None);
        };
        let state = match activity(item, failed) {
            Some(state) => state,
            None if item.get("status").is_none()
                && matches!(item["type"].as_str(), Some("webSearch" | "imageView")) =>
            {
                ActivityState::Succeeded
            }
            None => return Ok(None),
        };
        let mut presentation = describe(item);
        presentation.state = Some(state);
        Ok(Some(Self {
            name,
            args,
            result,
            failed,
            presentation,
            state,
        }))
    }

    pub(crate) fn with_output(mut self, observed: Option<&str>) -> Self {
        self.result = with_observed_output(self.result, observed);
        self
    }

    pub(crate) fn events(self, item: &Value, id: &str) -> [SessionEvent; 3] {
        let [presentation, output] =
            annotations(id, &self.name, &self.result, self.presentation, true);
        let end = SessionEvent::ToolEnd {
            state: self.state,
            tool_call_id: id.into(),
            tool_name: self.name,
            result: self.result,
            is_error: self.failed,
            execution_duration: item["durationMs"]
                .as_u64()
                .map(std::time::Duration::from_millis),
            projection: None,
        };
        [presentation, output, end]
    }
}

fn annotations(
    id: &str,
    tool_name: &str,
    result: &Value,
    presentation: ToolPresentation,
    completed: bool,
) -> [SessionEvent; 2] {
    [
        SessionEvent::ToolPresentationUpdated {
            tool_call_id: id.into(),
            tool_name: tool_name.into(),
            presentation,
        },
        SessionEvent::ToolOutputUpdated {
            tool_call_id: id.into(),
            tool_name: tool_name.into(),
            blocks: output(result),
            final_output: completed,
        },
    ]
}

pub(crate) fn output(result: &Value) -> Vec<ContentBlock> {
    result["content"]
        .as_array()
        .map(|content| content.iter().map(crate::content::block).collect())
        .unwrap_or_default()
}

pub(crate) fn key(thread: &str, turn: &str, id: &str) -> String {
    serde_json::to_string(&json!([thread, turn, id])).expect("string tuple serializes")
}
pub(crate) fn started(item: &Value, id: &str) -> Option<[SessionEvent; 3]> {
    let (tool_name, args, result, _) = facts(item)?;
    let mut value = describe(item);
    value.state = Some(ActivityState::Running);
    let [presentation, output] = annotations(id, &tool_name, &result, value, false);
    let start = SessionEvent::ToolStart {
        tool_call_id: id.into(),
        tool_name,
        args,
    };
    Some([start, presentation, output])
}

#[cfg(test)]
pub(crate) fn messages(
    item: &Value,
    id: &str,
    observed: Option<&str>,
) -> Option<Vec<NormalizedMessage>> {
    let tool = CompletedTool::parse(item)
        .ok()?
        .map(|tool| tool.with_output(observed));
    project_messages(item, id, tool.as_ref())
}

pub(crate) fn project_messages(
    item: &Value,
    id: &str,
    tool: Option<&CompletedTool>,
) -> Option<Vec<NormalizedMessage>> {
    if item["type"] == "functionCallOutput" {
        let name = item["name"].as_str()?;
        let name = item["namespace"]
            .as_str()
            .filter(|namespace| !namespace.is_empty())
            .map_or_else(
                || name.to_owned(),
                |namespace| format!("{namespace}.{name}"),
            );
        let blocks = match &item["output"] {
            Value::String(text) => vec![ContentBlock::Text(text.clone())],
            Value::Array(content) => content.iter().map(crate::content::block).collect(),
            _ => return None,
        };
        let mut message = NormalizedMessage::new(MessageRole::ToolResult, blocks, item.clone());
        message.tool_name = Some(name);
        // The native output-only schema has no call ID. Do not fabricate a
        // call/start/end or join it to another item by name or text.
        message.coverage = coverage(item);
        message.state = Some(ActivityState::Succeeded);
        let mut presentation = describe(item);
        presentation.state = message.state;
        message.result_presentation = Some(presentation);
        return Some(vec![message]);
    }
    let CompletedTool {
        name,
        args,
        result,
        failed,
        presentation: facts_presentation,
        ..
    } = tool?;
    let mut call = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: id.into(),
            name: name.clone(),
            arguments: args.clone().into(),
            argument_buffer: String::new(),
        }],
        item.clone(),
    );
    call.coverage = PayloadCoverage::normalized(vec![]);
    call.state = facts_presentation.state;
    call.tool_presentations
        .insert(id.into(), facts_presentation.clone());
    let blocks = output(result);
    let mut response = NormalizedMessage::new(MessageRole::ToolResult, blocks, item.clone());
    response.tool_call_id = Some(id.into());
    response.tool_name = Some(name.clone());
    response.is_error = *failed;
    response.state = facts_presentation.state;
    response.reported_duration = item["durationMs"].as_u64().map(|duration| {
        octarium_domain::session::message::MessageDuration::ToolExecution(
            std::time::Duration::from_millis(duration),
        )
    });
    response.coverage = coverage(item);
    response.result_presentation = Some(facts_presentation.clone());
    Some(vec![call, response])
}

fn coverage(item: &Value) -> PayloadCoverage {
    let fields: &[&str] = match item["type"].as_str() {
        Some("commandExecution") => &[
            "command",
            "cwd",
            "aggregatedOutput",
            "exitCode",
            "durationMs",
            "status",
        ],
        Some("fileChange") => &["changes", "status"],
        Some("mcpToolCall") => &["server", "tool", "arguments", "status"],
        Some("dynamicToolCall") => &["tool", "arguments", "success", "status"],
        Some("webSearch") => &["query", "action", "results"],
        Some("collabAgentToolCall") => &[
            "tool",
            "prompt",
            "receiverThreadIds",
            "model",
            "reasoningEffort",
            "agentsStates",
            "status",
        ],
        Some("imageView") => &["path"],
        Some("functionCallOutput") => &["name", "namespace"],
        _ => &[],
    };
    let mut residual = item.clone();
    match item["type"].as_str() {
        Some("mcpToolCall") => {
            if let Some(result) = residual.get_mut("result").and_then(Value::as_object_mut) {
                prune_content(result, "content");
                if result.is_empty() {
                    residual.as_object_mut().unwrap().remove("result");
                }
            }
            // Failure classification is not a representation of an error's
            // structured code/data. Keep the complete native error inspectable.
            if residual["error"].is_null() {
                residual.as_object_mut().unwrap().remove("error");
            }
        }
        Some("dynamicToolCall") => prune_content(residual.as_object_mut().unwrap(), "contentItems"),
        Some("functionCallOutput") => {
            if item["output"].is_string() {
                residual.as_object_mut().unwrap().remove("output");
            } else {
                prune_content(residual.as_object_mut().unwrap(), "output");
            }
        }
        _ => {}
    }
    if let Some(object) = residual.as_object_mut() {
        object.remove("id");
        object.remove("type");
        for field in fields {
            object.remove(*field);
        }
    }
    PayloadCoverage::normalized(
        if residual.as_object().is_some_and(|object| object.is_empty()) {
            vec![]
        } else {
            vec![residual]
        },
    )
}

fn prune_content(object: &mut serde_json::Map<String, Value>, key: &str) {
    let Some(values) = object.get(key).and_then(Value::as_array) else {
        return;
    };
    let residual = values
        .iter()
        .map(crate::content::residual)
        .collect::<Vec<_>>();
    if residual.iter().all(Option::is_none) {
        object.remove(key);
    } else {
        object.insert(
            key.into(),
            Value::Array(
                residual
                    .into_iter()
                    .map(|value| value.unwrap_or(Value::Null))
                    .collect(),
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod structures {
        use super::*;

        #[test]
        fn represented_tool_output_has_only_residual_source_and_file_targets_are_explicit() {
            let item = json!({"id":"cmd","type":"commandExecution","command":"printf fixture","cwd":"/fixture","status":"completed","aggregatedOutput":"fixture","exitCode":0,"durationMs":12,"future":{"keep":true}});
            let messages = messages(&item, "scoped", None).unwrap();
            assert_eq!(messages[1].plain_text(), "fixture");
            assert_eq!(
                messages[1].coverage.additional(),
                &[json!({"future":{"keep":true}})]
            );
            assert_eq!(messages[1].raw, item);
            let (_, args, _, _) = facts(&json!({"type":"fileChange","status":"completed","changes":[{"path":"a.rs","diff":"+a","kind":{"type":"add"}},{"path":"b.rs","diff":"+b","kind":{"type":"update","movePath":null}}]})).unwrap();
            assert_eq!(args["paths"], json!(["a.rs", "b.rs"]));
        }

        #[test]
        fn nested_tool_metadata_remains_inspectable_without_repeating_text() {
            let item = json!({"id":"mcp","type":"mcpToolCall","server":"fixture","tool":"read","arguments":{},"status":"completed",
                "result":{"content":[{"type":"text","text":"represented","customContent":{"keep":1}}],"structuredContent":{"keep":2},"_meta":{"keep":3}},
                "error":{"message":"observed error","code":7,"data":{"keep":4}}});
            let output = messages(&item, "scoped", None).unwrap();
            let residual = output[1].coverage.additional()[0].value();
            assert_eq!(residual["result"]["structuredContent"], json!({"keep":2}));
            assert_eq!(residual["result"]["_meta"], json!({"keep":3}));
            assert_eq!(
                residual["result"]["content"][0],
                json!({"customContent":{"keep":1}})
            );
            assert_eq!(residual["error"]["code"], 7);
            assert_eq!(residual["error"]["data"], json!({"keep":4}));
            assert!(
                !serde_json::to_string(residual.as_ref())
                    .unwrap()
                    .contains("represented")
            );
            let dynamic = json!({"id":"dynamic","type":"dynamicToolCall","tool":"read","arguments":{},"status":"completed","success":true,
                "contentItems":[{"type":"inputText","text":"body","customContent":{"keep":5}}]});
            let output = messages(&dynamic, "scoped", None).unwrap();
            assert_eq!(
                output[1].coverage.additional()[0].value()["contentItems"][0],
                json!({"customContent":{"keep":5}})
            );
        }

        #[test]
        fn output_only_native_items_never_invent_a_tool_call_or_fetch_external_content() {
            let item = json!({"id":"result","type":"functionCallOutput","name":"exec_command","namespace":"functions","output":[{"type":"input_text","text":"observed"},{"type":"input_image","image_url":"data:image/png;base64,aW1n"},{"type":"input_image","file_id":"file-opaque"}],"future":true});
            let messages = messages(&item, "not-a-native-call-id", None).unwrap();
            assert_eq!(messages.len(), 1);
            let result = &messages[0];
            assert_eq!(result.role, MessageRole::ToolResult);
            assert_eq!(result.tool_name.as_deref(), Some("functions.exec_command"));
            assert_eq!(result.state, Some(ActivityState::Succeeded));
            assert_eq!(
                result.result_presentation.as_ref().unwrap().state,
                Some(ActivityState::Succeeded)
            );
            assert!(
                result.tool_call_id.is_none(),
                "item id does not prove a native tool-call join"
            );
            assert_eq!(result.blocks[0], ContentBlock::Text("observed".into()));
            assert!(
                matches!(&result.blocks[1], ContentBlock::Image { data: Some(data), .. } if data == "aW1n")
            );
            assert_eq!(
                result.blocks[2],
                ContentBlock::Unknown(item["output"][2].clone().into())
            );
            assert!(started(&item, "scoped").is_none());
            assert!(CompletedTool::parse(&item).unwrap().is_none());
            assert_eq!(result.coverage.additional(), &[json!({"future":true})]);
        }
    }

    #[test]
    fn image_generation_uses_explicit_status_without_fetching_paths_or_guessing_future_statuses() {
        let mut item = json!({"id":"image","type":"imageGeneration","status":"in_progress","inputImages":[],"transparentBackground":true});
        assert_eq!(presentation(&item).state, Some(ActivityState::Running));
        assert!(messages(&item, "image", None).is_none());
        item["status"] = json!("completed");
        item["fileId"] = json!("attachment-id");
        item["savedPath"] = json!("/remote/not-host-readable.png");
        let result = messages(&item, "image", None).unwrap();
        assert_eq!(result[1].state, Some(ActivityState::Succeeded));
        assert!(result[1].blocks.is_empty());
        assert!(
            result[1]
                .coverage
                .additional()
                .iter()
                .any(|raw| raw.value()["fileId"] == "attachment-id")
        );
        item["status"] = json!("failed");
        assert_eq!(
            messages(&item, "image", None).unwrap()[1].state,
            Some(ActivityState::Failed)
        );
        item["status"] = json!("future-terminal");
        assert!(validate_terminal(&item).is_err());
        assert!(messages(&item, "image", None).is_none());
        // Native sleep completion does not prove elapsed time or success.
        assert!(facts(&json!({"type":"sleep","durationMs":2000})).is_none());
    }

    #[test]
    fn command_exit_code_dynamic_images_and_web_actions_are_not_lost() {
        let command = json!({"type":"commandExecution","command":"false","cwd":"/fixture","status":"completed","exitCode":1,"aggregatedOutput":"denied"});
        assert!(facts(&command).unwrap().3);
        let messages = messages(&json!({"type":"dynamicToolCall","tool":"image","arguments":{},"status":"completed","success":true,"contentItems":[{"type":"inputText","text":"image"},{"type":"inputImage","imageUrl":"data:image/png;base64,aW1hZ2U="}]}), "tool", None).unwrap();
        assert_eq!(messages[1].blocks[0], ContentBlock::Text("image".into()));
        assert!(
            matches!(&messages[1].blocks[1], ContentBlock::Image { mime_type: Some(mime), data: Some(data) } if mime=="image/png" && data=="aW1hZ2U=")
        );
        let (_, args, result, _) = facts(&json!({"type":"webSearch","query":"","action":{"type":"findInPage","url":"https://example.test","pattern":"needle"}})).unwrap();
        assert_eq!(args["action"]["pattern"], "needle");
        assert_eq!(
            result["content"],
            json!([]),
            "absent results are not the string null"
        );
    }

    #[test]
    fn remote_images_and_unknown_tool_content_remain_evidence_without_fetching() {
        for value in [
            json!({"type":"inputImage","imageUrl":"https://example.test/private"}),
            json!({"type":"future","data":"opaque"}),
        ] {
            assert_eq!(
                crate::content::block(&value),
                ContentBlock::Unknown(value.into())
            );
        }
    }

    #[test]
    fn native_command_actions_preserve_categories_targets_and_mixed_commands() {
        let actions = [
            (
                json!({"type":"read","name":"guide","path":"/repo/guide.md","command":"cat /repo/guide.md"}),
                ToolCategory::Read,
            ),
            (
                json!({"type":"listFiles","path":"/repo","command":"ls /repo"}),
                ToolCategory::Read,
            ),
            (
                json!({"type":"search","query":"needle","path":"/repo","command":"rg needle /repo"}),
                ToolCategory::Search,
            ),
        ];
        for (action, category) in &actions {
            let item = json!({"type":"commandExecution","command":"actual shell input","commandActions":[action]});
            let facts = presentation(&item);
            assert_eq!(facts.category, *category);
            assert_eq!(facts.target.as_deref(), action["path"].as_str());
            assert!(facts.preview.contains(action["command"].as_str().unwrap()));
            assert_eq!(facts.command.as_deref(), Some("actual shell input"));
            assert_eq!(facts.state, None);
        }
        let mixed = json!({"type":"commandExecution","command":"actual mixed input","commandActions":[actions[0].0, actions[2].0, {"type":"unknown","command":"custom-op"}]});
        let facts = presentation(&mixed);
        assert_eq!(facts.category, ToolCategory::Execute);
        for detail in ["guide", "needle", "custom-op"] {
            assert!(facts.preview.contains(detail));
        }
        assert_eq!(facts.command.as_deref(), Some("actual mixed input"));
        assert_eq!(facts.state, None);
        for action in [
            json!({"type":"listFiles","command":"ls"}),
            json!({"type":"search","command":"rg"}),
        ] {
            assert!(
                presentation(
                    &json!({"type":"commandExecution","command":"real","commandActions":[action]})
                )
                .target
                .is_none()
            );
        }
    }

    #[test]
    fn generic_tools_retain_owner_and_nested_argument_preview() {
        for (kind, owner_key) in [("mcpToolCall", "server"), ("dynamicToolCall", "namespace")] {
            let mut item = json!({"type":kind,"tool":"lookup","arguments":{"request":{"query":"needle"}},"status":"inProgress"});
            item[owner_key] = json!("docs");
            assert_eq!(facts(&item).unwrap().0, "docs.lookup");
            let presentation = presentation(&item);
            assert_eq!(presentation.target.as_deref(), Some("docs"));
            assert!(presentation.preview.contains("needle"));
            assert!(presentation.preview.contains("request"));
            assert_eq!(presentation.category, ToolCategory::Generic);
            assert!(presentation.command.is_none());
        }
    }
}

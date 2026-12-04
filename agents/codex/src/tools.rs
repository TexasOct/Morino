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
    value.state = facts(item).and_then(|(_, _, _, failed)| match item["status"].as_str() {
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
        // supplied by messages()/ended(), not guessed from their payload.
        _ => None,
    });
    value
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

pub(crate) fn completed_presentation(item: &Value) -> Option<ToolPresentation> {
    validate_terminal(item).ok()?;
    facts(item)?;
    let mut value = presentation(item);
    if value.state.is_none() {
        // Only these status-less native variants have a completion receipt
        // instead of a status field. Never certify a future/malformed status.
        if item.get("status").is_some()
            || !matches!(item["type"].as_str(), Some("webSearch" | "imageView"))
        {
            return None;
        }
        value.state = Some(ActivityState::Succeeded);
    }
    Some(value)
}

pub(crate) fn annotations(
    item: &Value,
    id: &str,
    observed: Option<&str>,
    completed: bool,
) -> Vec<SessionEvent> {
    let Some((tool_name, _, result, _)) = facts(item) else {
        return vec![];
    };
    let presentation = if completed {
        let Some(value) = completed_presentation(item) else {
            return vec![];
        };
        value
    } else {
        let mut value = presentation(item);
        value.state = Some(ActivityState::Running);
        value
    };
    vec![
        SessionEvent::ToolPresentationUpdated {
            tool_call_id: id.into(),
            tool_name: tool_name.clone(),
            presentation,
        },
        SessionEvent::ToolOutputUpdated {
            tool_call_id: id.into(),
            tool_name,
            blocks: output(&with_observed_output(result, observed)),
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
pub(crate) fn started(item: &Value, id: &str) -> Option<SessionEvent> {
    facts(item).map(|(tool_name, args, _, _)| SessionEvent::ToolStart {
        tool_call_id: id.into(),
        tool_name,
        args,
    })
}
pub(crate) fn ended(item: &Value, id: &str, observed: Option<&str>) -> Option<SessionEvent> {
    let state = completed_presentation(item)?.state?;
    facts(item).map(|(tool_name, _, result, is_error)| SessionEvent::ToolEnd {
        state,
        tool_call_id: id.into(),
        tool_name,
        result: with_observed_output(result, observed),
        is_error,
        execution_duration: item["durationMs"]
            .as_u64()
            .map(std::time::Duration::from_millis),
        projection: None,
    })
}
pub(crate) fn messages(
    item: &Value,
    id: &str,
    observed: Option<&str>,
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
        let mut presentation = presentation(item);
        presentation.state = message.state;
        message.result_presentation = Some(presentation);
        return Some(vec![message]);
    }
    let facts_presentation = completed_presentation(item)?;
    let (name, args, result, failed) = facts(item)?;
    let mut call = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: id.into(),
            name: name.clone(),
            arguments: args.into(),
            argument_buffer: String::new(),
        }],
        item.clone(),
    );
    call.coverage = PayloadCoverage::normalized(vec![]);
    call.state = facts_presentation.state;
    call.tool_presentations
        .insert(id.into(), facts_presentation.clone());
    let result = with_observed_output(result, observed);
    let blocks = result["content"]
        .as_array()
        .map(|content| content.iter().map(crate::content::block).collect())
        .unwrap_or_default();
    let mut response = NormalizedMessage::new(MessageRole::ToolResult, blocks, item.clone());
    response.tool_call_id = Some(id.into());
    response.tool_name = Some(name);
    response.is_error = failed;
    response.state = facts_presentation.state;
    response.reported_duration = item["durationMs"].as_u64().map(|duration| {
        octarium_domain::session::message::MessageDuration::ToolExecution(
            std::time::Duration::from_millis(duration),
        )
    });
    response.coverage = coverage(item);
    response.result_presentation = Some(facts_presentation);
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
mod tests;

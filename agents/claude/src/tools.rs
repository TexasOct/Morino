//! Source-owned tool adaptation. Native tool names never leak into generic logic.
use std::collections::BTreeMap;

use octarium_agent_protocol::ToolDisplayProfile;
use octarium_domain::session::{
    message::ContentBlock,
    tool::{ToolCategory, ToolPresentation},
};
use serde_json::Value;

/// Claude Code built-in tool names mapped onto presentation categories.
/// `mcp__<server>__<tool>` names stay [`ToolCategory::Generic`]; the server is
/// not a category and the tool's own input decides only the preview.
const RULES: &[(&str, ToolCategory)] = &[
    ("Read", ToolCategory::Read),
    ("LSP", ToolCategory::Read),
    ("Write", ToolCategory::Write),
    ("Edit", ToolCategory::Edit),
    ("MultiEdit", ToolCategory::Edit),
    ("NotebookEdit", ToolCategory::Edit),
    ("Glob", ToolCategory::Search),
    ("Grep", ToolCategory::Search),
    ("ToolSearch", ToolCategory::Search),
    ("Bash", ToolCategory::Execute),
    ("BashOutput", ToolCategory::Execute),
    ("KillShell", ToolCategory::Execute),
    ("WebFetch", ToolCategory::Network),
    ("WebSearch", ToolCategory::Network),
    ("Task", ToolCategory::Delegate),
    ("Agent", ToolCategory::Delegate),
    ("SendMessage", ToolCategory::Delegate),
    ("ListAgents", ToolCategory::Delegate),
    ("ExitPlanMode", ToolCategory::Plan),
    ("TodoWrite", ToolCategory::Plan),
    ("Review", ToolCategory::Review),
    ("ReportFindings", ToolCategory::Review),
];

pub(crate) fn profile() -> ToolDisplayProfile {
    RULES
        .iter()
        .fold(ToolDisplayProfile::new(), |profile, (name, category)| {
            profile.exact(*name, *category)
        })
        .prefix("mcp__", ToolCategory::Generic)
}

fn string(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn joined(input: &Value, key: &str) -> Option<String> {
    let items = input.get(key)?.as_array()?;
    let texts: Vec<_> = items.iter().filter_map(Value::as_str).collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// Presentation facts for one `tool_use` block. Categories never authorize
/// execution, and an unknown tool still renders through its native name.
pub(crate) fn presentation(name: &str, input: &Value) -> ToolPresentation {
    let mut presentation = ToolPresentation::default();
    presentation.category = profile().resolve(name);
    let (target, preview) = match name {
        "Bash" | "BashOutput" | "KillShell" => {
            let command = string(input, "command")
                .or_else(|| string(input, "shell_id"))
                .unwrap_or_default();
            presentation.command = Some(command.clone());
            presentation.execution_sources = (!command.is_empty())
                .then(|| command.clone())
                .into_iter()
                .collect();
            let description = string(input, "description");
            (
                description.clone(),
                if command.is_empty() {
                    description.unwrap_or_default()
                } else {
                    command
                },
            )
        }
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => (
            string(input, "file_path").or_else(|| string(input, "notebook_path")),
            string(input, "file_path")
                .or_else(|| string(input, "notebook_path"))
                .unwrap_or_default(),
        ),
        "Glob" => (
            string(input, "pattern"),
            string(input, "pattern")
                .or_else(|| joined(input, "pattern"))
                .map(|pattern| {
                    string(input, "path")
                        .map_or(pattern.clone(), |path| format!("{pattern} · {path}"))
                })
                .unwrap_or_default(),
        ),
        "Grep" => (
            string(input, "pattern"),
            string(input, "pattern")
                .map(|pattern| {
                    string(input, "path")
                        .map_or(pattern.clone(), |path| format!("{pattern} · {path}"))
                })
                .unwrap_or_default(),
        ),
        "WebFetch" => (
            string(input, "url"),
            string(input, "url").unwrap_or_default(),
        ),
        "WebSearch" => (
            string(input, "query"),
            string(input, "query").unwrap_or_default(),
        ),
        "Task" | "Agent" => (
            string(input, "subagent_type"),
            string(input, "description")
                .or_else(|| string(input, "prompt"))
                .unwrap_or_default(),
        ),
        "SendMessage" => (
            string(input, "recipient"),
            string(input, "content").unwrap_or_default(),
        ),
        _ => {
            let target = string(input, "path")
                .or_else(|| string(input, "file_path"))
                .or_else(|| string(input, "url"))
                .or_else(|| string(input, "query"));
            let preview = target.clone().unwrap_or_else(|| {
                serde_json::to_string(input)
                    .map(|text| text.chars().take(160).collect())
                    .unwrap_or_default()
            });
            (target, preview)
        }
    };
    presentation.target = target;
    presentation.preview = preview;
    presentation
}

/// Text carried by one `tool_result` block's `content`, without reinterpreting
/// structured payloads the agent did not describe as text.
pub(crate) fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Builds presentation entries for every `ToolCall` block in `blocks`.
pub(crate) fn presentations_for_blocks(
    blocks: &[ContentBlock],
) -> BTreeMap<String, ToolPresentation> {
    let mut presentations = BTreeMap::new();
    for block in blocks {
        if let ContentBlock::ToolCall {
            id,
            name,
            arguments,
            ..
        } = block
        {
            presentations.insert(id.clone(), presentation(name, &arguments.value()));
        }
    }
    presentations
}

/// Content blocks carried by one `tool_result` block's `content`.
pub(crate) fn result_blocks(content: &Value) -> Vec<ContentBlock> {
    match content {
        Value::String(text) => vec![ContentBlock::Text(text.clone())],
        Value::Array(items) => items
            .iter()
            .map(|item| match item["type"].as_str() {
                Some("text") => {
                    ContentBlock::Text(item["text"].as_str().unwrap_or_default().to_owned())
                }
                Some("image") => ContentBlock::Image {
                    mime_type: item["source"]["media_type"].as_str().map(str::to_owned),
                    data: item["source"]["data"].as_str().map(str::to_owned),
                },
                _ => ContentBlock::Unknown(item.clone().into()),
            })
            .collect(),
        Value::Null => Vec::new(),
        other => vec![ContentBlock::Text(other.to_string())],
    }
}

/// Bounded image guard shared with prompt admission.
pub(crate) fn valid_image(mime_type: &str, encoded_len: usize) -> bool {
    matches!(
        mime_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) && encoded_len <= 2 * 1024 * 1024
}

#[cfg(test)]
mod tests {
    use octarium_domain::session::tool::ToolCategory;

    use super::*;

    #[test]
    fn built_in_tools_resolve_to_presentation_categories() {
        let profile = profile();
        assert_eq!(profile.resolve("Read"), ToolCategory::Read);
        assert_eq!(profile.resolve("MultiEdit"), ToolCategory::Edit);
        assert_eq!(profile.resolve("Grep"), ToolCategory::Search);
        assert_eq!(profile.resolve("Bash"), ToolCategory::Execute);
        assert_eq!(profile.resolve("WebFetch"), ToolCategory::Network);
        assert_eq!(profile.resolve("Task"), ToolCategory::Delegate);
        assert_eq!(profile.resolve("Agent"), ToolCategory::Delegate);
        assert_eq!(profile.resolve("ExitPlanMode"), ToolCategory::Plan);
        assert_eq!(profile.resolve("mcp__server__tool"), ToolCategory::Generic);
        assert_eq!(profile.resolve("Unknown"), ToolCategory::Generic);
    }

    #[test]
    fn presentations_carry_validated_targets_and_commands() {
        let bash = presentation(
            "Bash",
            &serde_json::json!({"command": "ls -la", "description": "List"}),
        );
        assert_eq!(bash.command.as_deref(), Some("ls -la"));
        assert_eq!(bash.preview, "ls -la");
        assert_eq!(bash.execution_sources, vec!["ls -la"]);
        assert_eq!(bash.target.as_deref(), Some("List"));

        let edit = presentation("Edit", &serde_json::json!({"file_path": "/tmp/a.rs"}));
        assert_eq!(edit.target.as_deref(), Some("/tmp/a.rs"));
        assert_eq!(edit.category, ToolCategory::Edit);

        let mcp = presentation("mcp__server__search", &serde_json::json!({"query": "x"}));
        assert_eq!(mcp.category, ToolCategory::Generic);
        assert_eq!(mcp.preview, "x");

        let glob = presentation(
            "Glob",
            &serde_json::json!({"pattern": "**/*.rs", "path": "crates"}),
        );
        assert_eq!(glob.category, ToolCategory::Search);
        assert_eq!(glob.target.as_deref(), Some("**/*.rs"));
        assert_eq!(glob.preview, "**/*.rs · crates");

        let agent = presentation(
            "Agent",
            &serde_json::json!({"subagent_type": "Explore", "description": "Inspect adapters"}),
        );
        assert_eq!(agent.category, ToolCategory::Delegate);
        assert_eq!(agent.target.as_deref(), Some("Explore"));
        assert_eq!(agent.preview, "Inspect adapters");
    }

    #[test]
    fn image_admission_bounds_are_shared_with_prompt_sending() {
        assert!(valid_image("image/png", 1024));
        assert!(!valid_image("image/svg+xml", 16));
        assert!(!valid_image("image/png", 3 * 1024 * 1024));
    }
}

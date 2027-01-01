//! Native transcript decoding. One JSONL line is one source record; this module
//! never writes, migrates or re-encodes the agent's own store.
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{ErrorKind, Read as _},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use morino_agent_protocol::{AgentCatalogError, ModelIdentity, RecordedSelection};
use morino_domain::session::{
    activity::ActivityState,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{
        ContentBlock, HistoryReconciliation, MessageRole, MessageVisibility, NormalizedMessage,
    },
    tool::ToolPresentation,
    usage::{TokenUsage, UsageSnapshot},
};
use serde_json::Value;

use crate::protocol::MODEL_PROVIDER;

/// Largest transcript this adapter materializes as a complete batch.
pub(crate) const MAX_TRANSCRIPT: usize = 32 * 1024 * 1024;

pub(crate) fn io(error: impl ToString) -> AgentCatalogError {
    AgentCatalogError::Io {
        detail: error.to_string(),
    }
}

pub(crate) fn corrupt(error: impl ToString) -> AgentCatalogError {
    AgentCatalogError::Corrupt {
        detail: error.to_string(),
    }
}

fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.is_empty() && text.len() <= 4096 && !text.chars().any(char::is_control)
    })
}

fn blocks(content: &Value) -> Vec<ContentBlock> {
    match content {
        Value::Array(items) => items
            .iter()
            .map(|item| match item["type"].as_str() {
                Some("text") => {
                    ContentBlock::Text(item["text"].as_str().unwrap_or_default().to_owned())
                }
                Some("thinking") => {
                    ContentBlock::Thinking(item["thinking"].as_str().unwrap_or_default().to_owned())
                }
                Some("tool_use") => ContentBlock::ToolCall {
                    id: item["id"].as_str().unwrap_or_default().to_owned(),
                    name: item["name"].as_str().unwrap_or_default().to_owned(),
                    arguments: item["input"].clone().into(),
                    argument_buffer: String::new(),
                },
                Some("tool_result") => {
                    ContentBlock::Text(crate::tools::result_text(&item["content"]))
                }
                Some("image") => ContentBlock::Image {
                    mime_type: item["source"]["media_type"].as_str().map(str::to_owned),
                    data: item["source"]["data"].as_str().map(str::to_owned),
                },
                _ => ContentBlock::Unknown(item.clone().into()),
            })
            .collect(),
        Value::String(text) => vec![ContentBlock::Text(text.clone())],
        Value::Null => Vec::new(),
        other => vec![ContentBlock::Unknown(other.clone().into())],
    }
}

fn context_tokens(usage: &Value) -> Option<u64> {
    let sum = [
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .iter()
    .filter_map(|key| usage[key].as_u64())
    .fold(0u64, u64::saturating_add);
    (sum > 0).then_some(sum)
}

fn tool_results(content: &Value) -> Option<&[Value]> {
    let items = content.as_array()?;
    (!items.is_empty()
        && items
            .iter()
            .all(|item| item["type"].as_str() == Some("tool_result")))
    .then_some(items.as_slice())
}

pub(crate) fn collect_tool_uses(
    raw: &Value,
    tools: &mut HashMap<String, (String, ToolPresentation)>,
) {
    if raw["type"].as_str() != Some("assistant") {
        return;
    }
    let Some(items) = raw["message"]["content"].as_array() else {
        return;
    };
    for item in items {
        if item["type"].as_str() == Some("tool_use")
            && let (Some(id), Some(name)) = (token(&item["id"]), token(&item["name"]))
        {
            tools.insert(
                id.to_owned(),
                (
                    name.to_owned(),
                    crate::tools::presentation(name, &item["input"]),
                ),
            );
        }
    }
}

pub(crate) fn resolve_tool_result(
    message: &mut NormalizedMessage,
    tools: &HashMap<String, (String, ToolPresentation)>,
) {
    if message.role != MessageRole::ToolResult {
        return;
    }
    let Some(id) = message.tool_call_id.as_deref() else {
        return;
    };
    let Some((name, base_presentation)) = tools.get(id) else {
        return;
    };
    message.tool_name = Some(name.clone());
    let mut presentation = base_presentation.clone();
    presentation.state = message.state;
    message.result_presentation = Some(presentation);
}

/// Whether a Claude Code `user` record is harness-injected or metadata-only
/// and should stay hidden from the rendered chat timeline while keeping its
/// `EntryMeta` (`uuid` / `parentUuid`) intact for canonical chain continuity.
pub(crate) fn is_synthetic_user_record(raw: &Value, blocks: &[ContentBlock]) -> bool {
    if raw["interruptedByCancel"].as_bool() == Some(true)
        || raw["isMeta"].as_bool() == Some(true)
        || raw["isVisibleInTranscriptOnly"].as_bool() == Some(true)
        || raw["isCompactSummary"].as_bool() == Some(true)
        || raw["rowSource"].as_str() == Some("harness")
    {
        return true;
    }
    if blocks.is_empty()
        || !blocks
            .iter()
            .all(|block| matches!(block, ContentBlock::Text(_)))
    {
        return false;
    }
    let text = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = text.trim();
    matches!(
        trimmed,
        "[Request interrupted by user]" | "[Request interrupted by user for tool use]"
    ) || trimmed.starts_with("<local-command-caveat>")
        || trimmed.starts_with("<local-command-stdout>")
        || trimmed.starts_with("<command-name>")
        || trimmed.starts_with("<system-reminder>")
        || trimmed.starts_with("<task-notification>")
        || (trimmed.starts_with("[Image: ") && trimmed.ends_with(']') && !trimmed.contains('\n'))
}

/// Normalize one transcript record into one or more ordered entries, carrying
/// tool-call identities from earlier assistant records onto `tool_result`s.
pub(crate) fn record_entries(
    raw: &Value,
    tools: &mut HashMap<String, (String, ToolPresentation)>,
) -> Vec<SessionEntry> {
    let Some(kind_name) = raw["type"].as_str() else {
        return Vec::new();
    };
    collect_tool_uses(raw, tools);
    let id = token(&raw["uuid"]).map(str::to_owned);
    let parent = token(&raw["parentUuid"]).map(str::to_owned);
    let timestamp = token(&raw["timestamp"]).map(str::to_owned);
    let sidechain = raw["isSidechain"].as_bool().unwrap_or(false);
    if kind_name == "user"
        && let Some(items) = tool_results(&raw["message"]["content"])
    {
        let Some(uuid) = id else {
            return Vec::new();
        };
        let mut entries = Vec::with_capacity(items.len());
        let mut prev_id = parent;
        for (idx, item) in items.iter().enumerate() {
            let entry_id = if idx == 0 {
                uuid.clone()
            } else {
                format!("{uuid}#tool_result:{idx}")
            };
            let is_error = item["is_error"].as_bool().unwrap_or(false);
            let state = if is_error {
                ActivityState::Failed
            } else {
                ActivityState::Succeeded
            };
            let mut message = NormalizedMessage::new(
                MessageRole::ToolResult,
                crate::tools::result_blocks(&item["content"]),
                raw.clone(),
            );
            message.source_entry_id = Some(entry_id.clone());
            message.producer_message_id = token(&raw["message"]["id"]).map(str::to_owned);
            message.annotation = sidechain;
            message.is_error = is_error;
            message.state = Some(state);
            if !sidechain {
                message.history_reconciliation = HistoryReconciliation::NormalizedContent;
            }
            message.tool_call_id = token(&item["tool_use_id"]).map(str::to_owned);
            resolve_tool_result(&mut message, tools);
            entries.push(SessionEntry {
                meta: EntryMeta::new(
                    Some(entry_id.clone()),
                    prev_id.replace(entry_id),
                    timestamp.clone(),
                    raw.clone(),
                ),
                kind: SessionEntryKind::Message(message),
            });
        }
        return entries;
    }
    let (role, content) = match kind_name {
        "user" => (MessageRole::User, &raw["message"]["content"]),
        "assistant" => (MessageRole::Assistant, &raw["message"]["content"]),
        "system" => (MessageRole::System, &raw["message"]["content"]),
        _ => (MessageRole::System, &Value::Null),
    };
    let entry_kind = match kind_name {
        "system" if raw["subtype"].as_str() == Some("compact_boundary") => {
            let content_blocks = blocks(content);
            if content_blocks.is_empty() {
                SessionEntryKind::CompactionMarker
            } else {
                let mut message = NormalizedMessage::new(
                    MessageRole::CompactionSummary,
                    content_blocks,
                    raw.clone(),
                );
                message.source_entry_id = id.clone();
                message.annotation = true;
                message.title_eligible = false;
                SessionEntryKind::Compaction(message)
            }
        }
        "user" | "assistant" | "system" => {
            let content_blocks = blocks(content);
            if kind_name == "system" && content_blocks.is_empty() {
                SessionEntryKind::ContextMetadata
            } else {
                let mut presentations = crate::tools::presentations_for_blocks(&content_blocks);
                for (id, presentation) in &mut presentations {
                    if let Some((_, cached)) = tools.get(id) {
                        *presentation = cached.clone();
                    }
                }
                let mut message = NormalizedMessage::new(role, content_blocks, raw.clone());
                message.source_entry_id = id.clone();
                message.producer_message_id = token(&raw["message"]["id"]).map(str::to_owned);
                message.model_identity = token(&raw["message"]["model"])
                    .map(|model| (MODEL_PROVIDER.to_owned(), Some(model.to_owned())));
                message.context_tokens = context_tokens(&raw["message"]["usage"]);
                message.stop_reason = token(&raw["message"]["stop_reason"]).map(str::to_owned);
                message.state = Some(ActivityState::Succeeded);
                // The CLI wraps disk transcript records with extra metadata that
                // live frames omit, so reconcile ordinary entries semantically.
                if matches!(message.role, MessageRole::User | MessageRole::Assistant) && !sidechain
                {
                    message.history_reconciliation = HistoryReconciliation::NormalizedContent;
                }
                if message.role == MessageRole::User
                    && is_synthetic_user_record(raw, &message.blocks)
                {
                    message.visibility = MessageVisibility::Hidden;
                    message.title_eligible = false;
                }
                message.annotation = sidechain;
                message.tool_presentations = presentations;
                SessionEntryKind::Message(message)
            }
        }
        "summary" => {
            let text = raw["summary"].as_str().unwrap_or_default();
            let mut message = NormalizedMessage::new(
                MessageRole::CompactionSummary,
                vec![ContentBlock::Text(text.to_owned())],
                raw.clone(),
            );
            message.annotation = true;
            message.title_eligible = false;
            SessionEntryKind::Compaction(message)
        }
        other => SessionEntryKind::Unknown {
            entry_type: Some(other.to_owned()),
        },
    };
    let leaf_only = id.is_none() && !matches!(entry_kind, SessionEntryKind::Compaction(_));
    if leaf_only {
        return Vec::new();
    }
    let Some(id) = id.or_else(|| {
        raw["leafUuid"]
            .as_str()
            .map(|leaf| format!("summary:{leaf}"))
    }) else {
        return Vec::new();
    };
    vec![SessionEntry {
        meta: EntryMeta::new(Some(id), parent, timestamp, raw.clone()),
        kind: entry_kind,
    }]
}

/// One transcript record, normalized. `None` means the record owns no
/// transcript entry at all (queue bookkeeping, attachments, cost state).
#[cfg(test)]
pub(crate) fn entry(raw: &Value) -> Option<SessionEntry> {
    record_entries(raw, &mut HashMap::new()).into_iter().next()
}

/// Complete materialized history from exactly these source bytes.
pub(crate) fn decode(bytes: &[u8], leaf: Option<&str>) -> Result<HistoryBatch, AgentCatalogError> {
    let text = std::str::from_utf8(bytes).map_err(corrupt)?;
    let mut entries = Vec::new();
    let mut tools = HashMap::new();
    let mut usage: Option<TokenUsage> = None;
    let mut context = None;
    let mut model = None;
    let mut leaf_id = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let raw: Value = serde_json::from_str(line).map_err(corrupt)?;
        let sidechain = raw["isSidechain"].as_bool().unwrap_or(false);
        if raw["type"].as_str() == Some("assistant")
            && !sidechain
            && let Some(usage_value) = raw["message"]["usage"].as_object()
        {
            let counter = |key: &str| usage_value.get(key).and_then(Value::as_u64).unwrap_or(0);
            let mut last = TokenUsage::default();
            last.input = counter("input_tokens");
            last.cached_input = counter("cache_read_input_tokens");
            last.cache_write_input = counter("cache_creation_input_tokens");
            last.output = counter("output_tokens");
            usage = Some(last);
            context = context_tokens(&raw["message"]["usage"]);
            model = token(&raw["message"]["model"]).map(str::to_owned);
        }
        let produced = record_entries(&raw, &mut tools);
        if produced.is_empty() {
            continue;
        }
        for entry in produced {
            // Only a non-sidechain transcript message can be the selected leaf; a
            // compaction summary references its own boundary and is not a message.
            if !sidechain
                && matches!(entry.kind, SessionEntryKind::Message(_))
                && entry.meta.id.is_some()
            {
                leaf_id = entry.meta.id.clone();
            }
            entries.push(entry);
        }
    }
    if let Some(leaf) = leaf {
        if !entries
            .iter()
            .any(|entry| entry.meta.id.as_deref() == Some(leaf))
        {
            return Err(AgentCatalogError::Corrupt {
                detail: "requested Claude Code leaf is absent from the transcript".into(),
            });
        }
        leaf_id = Some(leaf.to_owned());
    }
    Ok(HistoryBatch {
        entries,
        leaf_id,
        usage: usage.map(|last| {
            let mut snapshot = UsageSnapshot::default();
            snapshot.counters_available = Some(true);
            snapshot.context_tokens = context;
            snapshot.provider = Some(MODEL_PROVIDER.into());
            snapshot.model = model.clone();
            snapshot.last = last.clone();
            snapshot.total = last;
            snapshot
        }),
        hooks: Vec::new(),
        hook_retention: None,
    })
}

/// Complete materialized history for a Claude Code subagent transcript.
/// Subagent files mark every record `isSidechain: true` and fan out `parentUuid`
/// across parallel tool calls/results; decoding treats ordinary child messages
/// as primary entries and threads them linearly in file order so `child_ancestry`
/// and tool call/result pairing retain every message.
pub(crate) fn decode_child(
    bytes: &[u8],
    leaf: Option<&str>,
) -> Result<HistoryBatch, AgentCatalogError> {
    let text = std::str::from_utf8(bytes).map_err(corrupt)?;
    let mut entries = Vec::new();
    let mut tools = HashMap::new();
    let mut seen_ids = HashSet::new();
    let mut prev_id: Option<String> = None;
    let mut usage: Option<TokenUsage> = None;
    let mut context = None;
    let mut model = None;
    let mut leaf_id = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let raw: Value = serde_json::from_str(line).map_err(corrupt)?;
        if raw["type"].as_str() == Some("assistant")
            && let Some(usage_value) = raw["message"]["usage"].as_object()
        {
            let counter = |key: &str| usage_value.get(key).and_then(Value::as_u64).unwrap_or(0);
            let mut last = TokenUsage::default();
            last.input = counter("input_tokens");
            last.cached_input = counter("cache_read_input_tokens");
            last.cache_write_input = counter("cache_creation_input_tokens");
            last.output = counter("output_tokens");
            usage = Some(last);
            context = context_tokens(&raw["message"]["usage"]);
            model = token(&raw["message"]["model"]).map(str::to_owned);
        }
        let produced = record_entries(&raw, &mut tools);
        for mut entry in produced {
            if let SessionEntryKind::Message(ref mut msg) = entry.kind {
                msg.annotation = false;
            }
            let Some(id) = entry.meta.id.clone().filter(|id| !id.is_empty()) else {
                return Err(corrupt("missing Claude Code child entry id"));
            };
            if !seen_ids.insert(id.clone()) {
                return Err(corrupt("duplicate Claude Code child entry id"));
            }
            entry.meta.parent_id = prev_id.replace(id.clone());
            if matches!(entry.kind, SessionEntryKind::Message(_)) {
                leaf_id = Some(id);
            }
            entries.push(entry);
        }
    }
    if let Some(leaf) = leaf {
        if !entries
            .iter()
            .any(|entry| entry.meta.id.as_deref() == Some(leaf))
        {
            return Err(corrupt(
                "requested Claude Code child leaf is absent from the transcript",
            ));
        }
        leaf_id = Some(leaf.to_owned());
    }
    Ok(HistoryBatch {
        entries,
        leaf_id,
        usage: usage.map(|last| {
            let mut snapshot = UsageSnapshot::default();
            snapshot.counters_available = Some(true);
            snapshot.context_tokens = context;
            snapshot.provider = Some(MODEL_PROVIDER.into());
            snapshot.model = model.clone();
            snapshot.last = last.clone();
            snapshot.total = last;
            snapshot
        }),
        hooks: Vec::new(),
        hook_retention: None,
    })
}

pub(crate) fn read_file(path: &Path) -> Result<Vec<u8>, AgentCatalogError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            AgentCatalogError::SourceMissing {
                detail: path.display().to_string(),
            }
        } else {
            io(error)
        }
    })?;
    if metadata.len() > MAX_TRANSCRIPT as u64 {
        return Err(AgentCatalogError::Corrupt {
            detail: "Claude Code transcript exceeds the adapter read bound".into(),
        });
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(io)?;
    Ok(bytes)
}

pub(crate) fn read_batch(
    path: &Path,
    leaf: Option<&str>,
) -> Result<HistoryBatch, AgentCatalogError> {
    let bytes = read_file(path)?;
    decode(&bytes, leaf)
}

/// Selection recovered from a transcript rather than chosen now.
pub(crate) fn recorded_selection(batch: &HistoryBatch) -> RecordedSelection {
    let mut selection = RecordedSelection {
        has_messages: !batch.entries.is_empty(),
        ..RecordedSelection::default()
    };
    for entry in &batch.entries {
        if let SessionEntryKind::Message(message) = &entry.kind
            && message.role == MessageRole::Assistant
            && let Some((provider, Some(model))) = &message.model_identity
        {
            selection.model = Some(ModelIdentity::new(provider.clone(), model.clone()));
        }
    }
    selection
}

/// Bounded discovery facts used by a saved-session listing. Reads at most
/// `cap` bytes and never activates the agent.
pub(crate) struct Facts {
    pub(crate) first_message: Option<String>,
    pub(crate) last_activity: u64,
    pub(crate) recorded_workspace: Option<PathBuf>,
}

pub(crate) fn facts(path: &Path, cap: usize) -> Result<Facts, AgentCatalogError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            AgentCatalogError::SourceMissing {
                detail: path.display().to_string(),
            }
        } else {
            io(error)
        }
    })?;
    let last_activity = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(cap as u64).read_to_end(&mut bytes))
        .map_err(io)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut first_message = None;
    let mut recorded_workspace = None;
    for line in text.lines().take(512) {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if recorded_workspace.is_none()
            && let Some(cwd) = raw["cwd"].as_str().filter(|cwd| cwd.starts_with('/'))
        {
            recorded_workspace = Some(PathBuf::from(cwd));
        }
        if first_message.is_some() {
            continue;
        }
        if raw["type"] != "user" || raw["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let content = &raw["message"]["content"];
        if tool_results(content).is_some() {
            continue;
        }
        let content_blocks = blocks(content);
        if is_synthetic_user_record(&raw, &content_blocks) {
            continue;
        }
        let text = content_blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        let text = text.trim();
        if !text.is_empty() {
            first_message = Some(text.chars().take(200).collect());
        }
    }
    Ok(Facts {
        first_message,
        last_activity,
        recorded_workspace,
    })
}

/// Recorded working directory of a captured transcript's own rows. An adapter
/// compares this with the opening request; it is never a routing authority.
pub(crate) fn recorded_workspace(bytes: &[u8]) -> Option<PathBuf> {
    let text = std::str::from_utf8(bytes).ok()?;
    for line in text.lines().take(64) {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(cwd) = raw["cwd"].as_str().filter(|cwd| cwd.starts_with('/')) {
            return Some(PathBuf::from(cwd));
        }
    }
    None
}

/// Source identity proven by the transcript's own first records.
pub(crate) struct SourceIdentity {
    pub(crate) session: String,
    pub(crate) workspace: PathBuf,
}

pub(crate) fn source_identity(bytes: &[u8]) -> Option<SourceIdentity> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut session = None;
    let mut workspace = None;
    for line in text.lines().take(64) {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if session.is_none() {
            session = raw["sessionId"]
                .as_str()
                .filter(|value| crate::storage::valid_session_id(value))
                .map(str::to_owned);
        }
        if workspace.is_none() {
            workspace = raw["cwd"]
                .as_str()
                .filter(|value| value.starts_with('/'))
                .map(PathBuf::from);
        }
        if session.is_some() && workspace.is_some() {
            break;
        }
    }
    Some(SourceIdentity {
        session: session?,
        workspace: workspace?,
    })
}

#[cfg(test)]
mod tests {
    use morino_domain::session::message::{ContentBlock, MessageRole};
    use serde_json::Value;

    use super::*;

    const USER: &str = r#"{"type":"user","uuid":"u1","parentUuid":null,"cwd":"/tmp/ws","sessionId":"s-1","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":[{"type":"text","text":"hello there"}]}}"#;
    const ASSISTANT: &str = r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","cwd":"/tmp/ws","sessionId":"s-1","timestamp":"2026-01-01T00:00:01Z","message":{"id":"m1","role":"assistant","model":"claude-sonnet-4-5","content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"call_1","name":"Bash","input":{"command":"ls"}}],"stop_reason":"tool_use","usage":{"input_tokens":10,"cache_read_input_tokens":4,"output_tokens":2}}}"#;
    const RESULT: &str = r#"{"type":"user","uuid":"u2","parentUuid":"a1","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","is_error":true,"content":"failed"}]}}"#;
    const SUMMARY: &str = r#"{"type":"summary","summary":"earlier work","leafUuid":"a1"}"#;
    const COMPACT_BOUNDARY: &str = r#"{"type":"system","subtype":"compact_boundary","uuid":"cb1","parentUuid":"u2","cwd":"/tmp/ws","sessionId":"s-1","timestamp":"2026-01-01T00:00:02Z"}"#;
    const SIDECHAIN: &str = r#"{"type":"assistant","uuid":"side1","parentUuid":"a1","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"assistant","content":[{"type":"text","text":"subagent"}]}}"#;
    const NOISE: &str = r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s-1","timestamp":"2026-01-01T00:00:02Z"}"#;

    fn transcript() -> String {
        [USER, ASSISTANT, RESULT, SUMMARY, SIDECHAIN, NOISE].join("\n") + "\n"
    }

    #[test]
    fn compact_boundary_record_decodes_as_compaction_marker() {
        let content = [USER, ASSISTANT, RESULT, COMPACT_BOUNDARY].join("\n") + "\n";
        let batch = decode(content.as_bytes(), None).expect("decoded history");
        assert!(matches!(
            batch.entries.last().map(|entry| &entry.kind),
            Some(SessionEntryKind::CompactionMarker)
        ));
    }

    #[test]
    fn one_source_record_becomes_one_normalized_entry() {
        let batch = decode(transcript().as_bytes(), None).expect("decoded history");
        let kinds: Vec<_> = batch
            .entries
            .iter()
            .map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) => message.role.clone(),
                SessionEntryKind::Compaction(_) => MessageRole::CompactionSummary,
                other => MessageRole::Unknown(format!("{other:?}")),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::ToolResult,
                MessageRole::CompactionSummary,
                MessageRole::Assistant,
            ]
        );
        // The sidechain record is retained for evidence but never becomes the leaf.
        assert_eq!(batch.leaf_id.as_deref(), Some("u2"));
        let assistant = &batch.entries[1];
        assert_eq!(assistant.meta.parent_id.as_deref(), Some("u1"));
        assert!(matches!(
            assistant.kind,
            SessionEntryKind::Message(ref message)
                if message.blocks.iter().any(|block| matches!(block, ContentBlock::ToolCall { id, .. } if id == "call_1"))
                    && message.tool_presentations.get("call_1").is_some_and(|p| p.command.as_deref() == Some("ls"))
        ));
        let result = &batch.entries[2];
        assert!(matches!(
            result.kind,
            SessionEntryKind::Message(ref message)
                if message.tool_call_id.as_deref() == Some("call_1")
                    && message.tool_name.as_deref() == Some("Bash")
                    && message.is_error
                    && message.result_presentation.as_ref().is_some_and(|p| p.state == Some(ActivityState::Failed))
        ));
        assert_eq!(batch.usage.as_ref().map(|usage| usage.last.input), Some(10));
        assert_eq!(
            recorded_selection(&batch).model.map(|model| model.id),
            Some("claude-sonnet-4-5".to_owned())
        );
    }

    #[test]
    fn records_without_identity_are_not_entries() {
        let noise: Value = serde_json::from_str(NOISE).expect("noise");
        assert!(entry(&noise).is_none());
        let summary: Value = serde_json::from_str(SUMMARY).expect("summary");
        let entry = entry(&summary).expect("summary entry");
        assert_eq!(entry.meta.id.as_deref(), Some("summary:a1"));
        assert!(matches!(entry.kind, SessionEntryKind::Compaction(_)));
    }

    #[test]
    fn source_identity_and_workspace_come_from_the_transcript_itself() {
        let bytes = transcript();
        let identity = source_identity(bytes.as_bytes()).expect("identity");
        assert_eq!(identity.session, "s-1");
        assert_eq!(identity.workspace, std::path::PathBuf::from("/tmp/ws"));
        assert_eq!(
            recorded_workspace(bytes.as_bytes()),
            Some(std::path::PathBuf::from("/tmp/ws"))
        );
        assert!(source_identity(b"not a transcript").is_none());
    }

    #[test]
    fn discovery_facts_stop_at_the_first_real_user_message() {
        let directory = tempfile::tempdir().expect("temp");
        let path = directory.path().join("s-1.jsonl");
        std::fs::write(&path, transcript()).expect("write");
        let discovered = facts(&path, 64 * 1024).expect("facts");
        assert_eq!(discovered.first_message.as_deref(), Some("hello there"));
        assert!(discovered.last_activity > 0);
        let missing = directory.path().join("absent.jsonl");
        assert!(matches!(
            facts(&missing, 1024),
            Err(AgentCatalogError::SourceMissing { .. })
        ));
    }

    #[test]
    fn a_leaf_outside_the_source_is_refused() {
        assert!(matches!(
            decode(transcript().as_bytes(), Some("absent")),
            Err(AgentCatalogError::Corrupt { .. })
        ));
    }

    #[test]
    fn parallel_tool_results_in_one_user_record_keep_distinct_identities_and_tool_names() {
        let calls = r#"{"type":"assistant","uuid":"a1","parentUuid":null,"cwd":"/tmp/ws","sessionId":"s-1","message":{"id":"m1","role":"assistant","content":[{"type":"tool_use","id":"c1","name":"Read","input":{"file_path":"a.txt"}},{"type":"tool_use","id":"c2","name":"Bash","input":{"command":"pwd"}}]}}"#;
        let results = r#"{"type":"user","uuid":"u2","parentUuid":"a1","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"alpha"},{"type":"tool_result","tool_use_id":"c2","is_error":true,"content":"boom"}]}}"#;
        let batch = decode(format!("{calls}\n{results}\n").as_bytes(), None).expect("decoded");
        assert_eq!(batch.entries.len(), 3);
        assert_eq!(batch.entries[1].meta.id.as_deref(), Some("u2"));
        assert_eq!(
            batch.entries[2].meta.id.as_deref(),
            Some("u2#tool_result:1")
        );
        assert_eq!(batch.entries[2].meta.parent_id.as_deref(), Some("u2"));
        let SessionEntryKind::Message(first) = &batch.entries[1].kind else {
            panic!("expected message");
        };
        let SessionEntryKind::Message(second) = &batch.entries[2].kind else {
            panic!("expected message");
        };
        assert_eq!(first.tool_call_id.as_deref(), Some("c1"));
        assert_eq!(first.tool_name.as_deref(), Some("Read"));
        assert!(!first.is_error);
        assert_eq!(second.tool_call_id.as_deref(), Some("c2"));
        assert_eq!(second.tool_name.as_deref(), Some("Bash"));
        assert!(second.is_error);
    }

    #[test]
    fn synthetic_user_records_are_hidden_preserving_parent_chain_and_skipped_in_facts() {
        let lines = [
            r#"{"type":"user","uuid":"meta0","parentUuid":null,"isMeta":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"[Image: source: /tmp/img.png]"}]}}"#,
            r#"{"type":"user","uuid":"int0","parentUuid":"meta0","interruptedByCancel":true,"rowSource":"harness","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
            r#"{"type":"user","uuid":"int_legacy","parentUuid":"int0","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user for tool use]"}]}}"#,
            r#"{"type":"user","uuid":"caveat","parentUuid":"int_legacy","isMeta":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"<local-command-caveat>internal</local-command-caveat>"}]}}"#,
            r#"{"type":"user","uuid":"cmd","parentUuid":"caveat","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"<command-name>/model</command-name>"}]}}"#,
            r#"{"type":"user","uuid":"out","parentUuid":"cmd","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"<local-command-stdout>Set model</local-command-stdout>"}]}}"#,
            r#"{"type":"user","uuid":"vis","parentUuid":"out","isVisibleInTranscriptOnly":true,"isCompactSummary":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"compacted summary"}]}}"#,
            r#"{"type":"user","uuid":"real","parentUuid":"vis","cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"text","text":"actual prompt"}]}}"#,
        ];
        let body = format!("{}\n", lines.join("\n"));
        let batch = decode(body.as_bytes(), None).expect("decoded");
        assert_eq!(batch.entries.len(), lines.len());
        for entry in &batch.entries[..lines.len() - 1] {
            let SessionEntryKind::Message(msg) = &entry.kind else {
                panic!("expected message entry for {:?}", entry.meta.id);
            };
            assert_eq!(
                msg.visibility,
                MessageVisibility::Hidden,
                "synthetic entry {:?} must be hidden",
                entry.meta.id
            );
            assert!(!msg.title_eligible);
        }
        let real = &batch.entries[lines.len() - 1];
        assert_eq!(real.meta.id.as_deref(), Some("real"));
        assert_eq!(real.meta.parent_id.as_deref(), Some("vis"));
        let SessionEntryKind::Message(real_msg) = &real.kind else {
            panic!("expected real message");
        };
        assert_eq!(real_msg.visibility, MessageVisibility::Visible);

        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s-1.jsonl");
        std::fs::write(&path, body).expect("write");
        let discovered = facts(&path, 64 * 1024).expect("facts");
        assert_eq!(discovered.first_message.as_deref(), Some("actual prompt"));
    }

    #[test]
    fn decode_child_clears_sidechain_annotation_and_preserves_parallel_tool_calls() {
        let lines = [
            r#"{"type":"user","uuid":"u1","parentUuid":null,"isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":"Audit repo"}}"#,
            r#"{"type":"assistant","uuid":"t1","parentUuid":"u1","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"id":"m1","role":"assistant","model":"claude-sonnet-4-5","content":[{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":8,"output_tokens":3}}}"#,
            r#"{"type":"assistant","uuid":"t2","parentUuid":"t1","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"id":"m1","role":"assistant","model":"claude-sonnet-4-5","content":[{"type":"tool_use","id":"c2","name":"Read","input":{"file_path":"a.rs"}}],"usage":{"input_tokens":8,"output_tokens":3}}}"#,
            r#"{"type":"user","uuid":"r1","parentUuid":"t1","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"a.rs"}]}}"#,
            r#"{"type":"user","uuid":"r2","parentUuid":"t2","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c2","content":"fn main() {}"}]}}"#,
            r#"{"type":"assistant","uuid":"a2","parentUuid":"r2","isSidechain":true,"cwd":"/tmp/ws","sessionId":"s-1","message":{"id":"m2","role":"assistant","model":"claude-sonnet-4-5","content":[{"type":"text","text":"done"}]}}"#,
        ];
        let body = format!("{}\n", lines.join("\n"));
        let batch = decode_child(body.as_bytes(), None).expect("decoded child");
        assert_eq!(batch.leaf_id.as_deref(), Some("a2"));
        assert_eq!(batch.usage.as_ref().map(|u| u.last.input), Some(8));
        let ancestry = batch.child_ancestry().expect("linear child ancestry");
        let ids: Vec<_> = ancestry
            .entries
            .iter()
            .filter_map(|e| e.meta.id.as_deref())
            .collect();
        assert_eq!(ids, vec!["u1", "t1", "t2", "r1", "r2", "a2"]);
        for entry in &ancestry.entries {
            let SessionEntryKind::Message(msg) = &entry.kind else {
                panic!("expected message");
            };
            assert!(
                !msg.annotation,
                "child message {:?} must not stay marked as annotation",
                entry.meta.id
            );
        }
        let SessionEntryKind::Message(r1) = &ancestry.entries[3].kind else {
            panic!("expected tool result");
        };
        assert_eq!(r1.tool_name.as_deref(), Some("Bash"));
        assert!(r1.result_presentation.is_some());

        // Execution leaf truncates cleanly and missing leaf / duplicate UUID are rejected.
        let pinned = decode_child(body.as_bytes(), Some("r1")).expect("pinned child");
        assert_eq!(pinned.leaf_id.as_deref(), Some("r1"));
        assert_eq!(pinned.child_ancestry().unwrap().entries.len(), 4);
        assert!(matches!(
            decode_child(body.as_bytes(), Some("missing")),
            Err(AgentCatalogError::Corrupt { .. })
        ));
        let dup = format!("{}\n{}\n", lines[0], lines[0]);
        assert!(matches!(
            decode_child(dup.as_bytes(), None),
            Err(AgentCatalogError::Corrupt { .. })
        ));
    }
}

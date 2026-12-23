//! Decode dedicated widgets before they reach the generic extension shelf.
use std::collections::{HashMap, HashSet};

use octarium_domain::session::{
    history::HistoryBatch,
    subagents::{
        ChildSessionHistory, MAX_INSPECTION_BYTES, MAX_INSPECTION_MESSAGES, ObservationCompanion,
        STATUS_KIND, SubagentCaps, SubagentEvent, SubagentNode, SubagentNodeKind, SubagentSnapshot,
    },
};
use serde::de::DeserializeOwned;
use serde_json::Value;
pub mod observation;

pub const STATUS_WIDGET_KEY: &str = "subagent-async";
pub const STATUS_WIDGET_PREFIX: &str = "PI_SUBAGENT_ASYNC_JSON:";
const MAX_NODES: usize = 1024;
const MAX_DEPTH: usize = 16;

pub(super) fn decode_widget(raw: &Value) -> Option<SubagentEvent> {
    if let Some(event) = observation::decode_widget(raw) {
        return Some(event);
    }
    let key = raw.get("widgetKey")?.as_str()?;
    if key != STATUS_WIDGET_KEY {
        return None;
    }
    let prefix = STATUS_WIDGET_PREFIX;
    let retract = || SubagentEvent::Snapshot(None);
    let Some(lines) = raw.get("widgetLines").filter(|lines| !lines.is_null()) else {
        return Some(retract());
    };
    let decode = || -> Result<SubagentEvent, String> {
        let lines = lines.as_array().ok_or("widgetLines must be an array")?;
        if lines.len() != 1 {
            return Err("expected one prefixed JSON line".into());
        }
        let source = lines[0]
            .as_str()
            .and_then(|line| line.strip_prefix(prefix))
            .ok_or("missing protocol prefix")?;
        if source.len() > 4 * 1024 * 1024 {
            return Err("payload exceeds 64KB".into());
        }
        {
            let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
            if value.get("projectionError").is_some() {
                return Err("producer rejected full projection".into());
            }
            let full = match value.get("projection").and_then(Value::as_str) {
                None if value.get("projection").is_none() => false,
                Some("bounded") => false,
                Some("full") => true,
                _ => return Err("invalid projection mode".into()),
            };
            if !full && source.len() > MAX_INSPECTION_BYTES {
                return Err("bounded payload exceeds 64KB".into());
            }
            prevalidate_tree(&value, full)?;
            if value.get("kind").and_then(Value::as_str) != Some(STATUS_KIND)
                || value.get("version").and_then(Value::as_u64) != Some(1)
            {
                return Err("unsupported kind or version".into());
            }
            let snapshot: SubagentSnapshot =
                serde_json::from_value(value).map_err(|error| error.to_string())?;
            validate_snapshot(&snapshot, full)?;
            Ok(SubagentEvent::Snapshot(Some(Box::new(snapshot))))
        }
    };
    Some(decode().unwrap_or_else(|message| SubagentEvent::Malformed {
        widget_key: key.to_owned(),
        message,
    }))
}

fn parse<T: DeserializeOwned>(source: &str, kind: &str) -> Result<T, String> {
    let value: Value = serde_json::from_str(source).map_err(|error| error.to_string())?;
    if value.get("kind").and_then(Value::as_str) != Some(kind)
        || value.get("version").and_then(Value::as_u64) != Some(1)
    {
        return Err("unsupported kind or version".into());
    }
    serde_json::from_value(value).map_err(|error| error.to_string())
}

fn bounded(text: &str, max: usize) -> Result<(), String> {
    if text.encode_utf16().count() > max {
        Err("string exceeds protocol bound".into())
    } else {
        Ok(())
    }
}
fn optional(text: &Option<String>, max: usize) -> Result<(), String> {
    text.as_deref().map_or(Ok(()), |text| bounded(text, max))
}
fn prevalidate_tree(value: &Value, full: bool) -> Result<(), String> {
    let roots = value
        .get("runs")
        .and_then(Value::as_array)
        .ok_or("missing runs")?;
    let mut stack: Vec<_> = roots.iter().map(|node| (node, 0)).collect();
    let mut count = 0;
    while let Some((node, depth)) = stack.pop() {
        count += 1;
        if depth > if full { 48 } else { MAX_DEPTH }
            || count > if full { 100000 } else { MAX_NODES }
        {
            return Err("tree exceeds depth or node bound".into());
        }
        if let Some(children) = node.get("children") {
            let children = children.as_array().ok_or("invalid children")?;
            stack.extend(children.iter().map(|child| (child, depth + 1)));
        }
    }
    Ok(())
}
fn validate_snapshot(snapshot: &SubagentSnapshot, full: bool) -> Result<(), String> {
    if let Some(companion) = &snapshot.observation_companion {
        if companion.version != 1 {
            return Err("unsupported observation companion".into());
        }
        observation::token(&companion.owner_session_uuid)?;
        observation::token(&companion.epoch)?;
    }
    if full
        && (snapshot.omitted.runs != 0
            || snapshot.omitted.children != 0
            || snapshot.omitted.byte_limit_exceeded)
    {
        return Err("full snapshot omitted nodes".into());
    }
    if !full && snapshot.runs.len() > snapshot.caps.max_runs {
        return Err("run count exceeds advertised cap".into());
    }
    let mut count = 0;
    for node in &snapshot.runs {
        validate_node(node, &snapshot.caps, 0, &mut count, full)?;
    }
    fn links(
        nodes: &[SubagentNode],
        companion: Option<&ObservationCompanion>,
    ) -> Result<(), String> {
        for node in nodes {
            if let Some(target) = &node.observation_target {
                let companion = companion.ok_or("observation link without companion")?;
                observation::identity(&target.identity, &companion.owner_session_uuid)?;
                observation::token(&target.epoch)?;
                if target.epoch != companion.epoch || node.kind == SubagentNodeKind::HostStep {
                    return Err("invalid observation link epoch or node kind".into());
                }
            }
            links(&node.children, companion)?;
        }
        Ok(())
    }
    links(&snapshot.runs, snapshot.observation_companion.as_ref())?;
    Ok(())
}
fn validate_node(
    node: &SubagentNode,
    caps: &SubagentCaps,
    depth: usize,
    count: &mut usize,
    full: bool,
) -> Result<(), String> {
    *count += 1;
    if depth
        > if full {
            48
        } else {
            caps.max_depth.min(MAX_DEPTH)
        }
        || *count > if full { 100000 } else { MAX_NODES }
        || (!full && node.children.len() > caps.max_children_per_node)
    {
        return Err("tree exceeds depth or node bound".into());
    }
    let max = caps.max_string_length.min(8192);
    bounded(&node.id, max)?;
    bounded(&node.label, max)?;
    if let Some(activity) = &node.activity {
        optional(&activity.state, max)?;
        optional(&activity.current_tool, max)?;
    }
    if (node.kind == SubagentNodeKind::HostStep) != node.host_step.is_some() {
        return Err("host-step metadata must belong to a host-step node".into());
    }
    if let Some(host) = &node.host_step {
        for text in [
            &host.provider,
            &host.role,
            &host.reason_code,
            &host.detail,
            &host.target,
            &host.report,
        ] {
            optional(text, max)?;
        }
    }
    for child in &node.children {
        validate_node(child, caps, depth + 1, count, full)?;
    }
    Ok(())
}
fn request_id_valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
/// Allocate a process-independent 128-bit request identity through the OS RNG.
pub fn new_request_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    #[cfg(unix)]
    {
        getrandom::fill(&mut bytes)
            .map_err(|_| String::from("could not allocate inspection identity"))?;
    }
    #[cfg(not(unix))]
    return Err("inspection identity allocation is unsupported on this platform".into());
    Ok(format!(
        "inspect_{}",
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

/// Templates and skills with a matching name do not register an extension command.
pub(super) fn has_extension_command(data: &Value, expected: &str) -> Result<bool, String> {
    let commands = data
        .get("commands")
        .and_then(Value::as_array)
        .ok_or("malformed command inventory")?;
    if commands.len() > 4096 {
        return Err("command inventory exceeds bound".into());
    }
    let mut found = false;
    for command in commands {
        let name = command
            .get("name")
            .and_then(Value::as_str)
            .ok_or("command name is missing")?;
        let source = command
            .get("source")
            .and_then(Value::as_str)
            .ok_or("command source is missing")?;
        found |= name == expected && source == "extension";
    }
    Ok(found)
}

#[cfg(test)]
mod tests;

fn select_child_history(
    history: Option<&mut ChildSessionHistory>,
    wire_bounds: bool,
) -> Result<Option<HistoryBatch>, String> {
    let Some(history) = history else {
        return Ok(None);
    };
    if history.version != 1 {
        return Err("unsupported child history version".into());
    }
    if wire_bounds
        && serde_json::to_vec(history)
            .map_err(|error| error.to_string())?
            .len()
            > MAX_INSPECTION_BYTES
    {
        return Err("child history exceeds byte bound".into());
    }
    if wire_bounds && history.entries.len() > MAX_INSPECTION_MESSAGES {
        return Err("child history exceeds entry bound".into());
    }
    optional(&history.session_id, 256)?;
    optional(&history.leaf_id, 256)?;
    optional(&history.execution_leaf_id, 256)?;
    if history
        .execution_leaf_id
        .as_ref()
        .is_some_and(|id| id.is_empty())
    {
        return Err("empty execution history boundary".into());
    }
    optional(&history.task_entry_id, 256)?;
    optional(&history.error, 1024)?;
    if [
        history.truncated.oversized_records,
        history.truncated.malformed_records,
        history.truncated.partial_records,
    ]
    .into_iter()
    .any(|count| count > 9_007_199_254_740_991)
    {
        return Err("child history omission count exceeds producer range".into());
    }
    crate::history::entry::validate_child_history_records(
        &history.entries,
        history.leaf_id.as_deref(),
    )?;
    let by_id: HashMap<_, _> = history
        .entries
        .iter()
        .filter(|entry| entry["type"] != "session")
        .map(|entry| {
            (
                entry["id"]
                    .as_str()
                    .expect("validated child entry ID")
                    .to_owned(),
                entry.clone(),
            )
        })
        .collect();
    let mut selected = Vec::new();
    let mut visited = HashSet::new();
    let mut current = history.leaf_id.clone();
    if current.is_none() && !by_id.is_empty() && history.error.is_none() {
        history.error = Some("Active child history leaf is unknown".into());
    }
    while let Some(id) = current {
        if !visited.insert(id.clone()) {
            return Err("child ancestry cycle".into());
        }
        let Some(entry) = by_id.get(&id) else {
            if selected.is_empty() {
                history.error = Some("Active child history leaf is unknown or omitted".into());
            } else {
                history.truncated.earlier = true;
            }
            break;
        };
        current = entry
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        selected.push(entry.clone());
    }
    selected.reverse();
    history.entries = selected;
    Ok(Some(crate::history::entry::decode_history_batch(
        serde_json::json!({"entries":history.entries,"leafId":history.leaf_id}),
    )))
}

//! Codex App Server subagent observation tracker and bounded inspector.
//!
//! Child threads are identified uniquely by their Codex `threadId`, preventing
//! duplicate `ObservationIdentity` entries across parent collab tool calls,
//! child thread notifications, and `thread/list` refreshes.
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use morino_domain::session::subagents::{
    InspectionError, InspectionErrorCode, InspectionMessage, InspectionMessageKind,
    SubagentActivity, SubagentState,
    observation::{
        InspectProducer, OBSERVATION_INSPECTION_KIND, OBSERVATION_KIND, ObservationControls,
        ObservationCoverage, ObservationField, ObservationFields, ObservationFreshness,
        ObservationIdentity, ObservationInspectReply, ObservationInspectRequest,
        ObservationInspection, ObservationNode, ObservationNodeKind, ObservationOmitted,
        ObservationRunner, ObservationSnapshot, ObservationTarget, ObservationTruncated,
    },
};
use serde_json::Value;

pub(crate) const MAX_RUNS: usize = 64;
pub(crate) const MAX_DEPTH: u64 = 8;
pub(crate) const MAX_MESSAGES: usize = 200;
const MAX_TEXT: usize = 8 * 1024;
const MAX_LABEL: usize = 512;

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

fn bounded(text: &str, limit: usize) -> (String, bool) {
    if text.len() <= limit {
        return (text.to_owned(), false);
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

fn valid_token(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_LABEL && !text.chars().any(char::is_control)
}

pub(crate) fn epoch(owner: &str, generation: u64) -> String {
    format!("codex:{owner}:{generation}")
}

pub(crate) fn new_inspection_request(
    target: ObservationTarget,
    limit: usize,
) -> Result<ObservationInspectRequest, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if limit == 0 || limit > MAX_MESSAGES {
        return Err(format!(
            "inspection limit must be between 1 and {MAX_MESSAGES}"
        ));
    }
    if !valid_token(&target.identity.owner_session_uuid)
        || !valid_token(&target.identity.provider_id)
        || !valid_token(&target.identity.run_id)
        || !valid_token(&target.identity.node_id)
        || !valid_token(&target.epoch)
    {
        return Err("invalid subagent inspection target".into());
    }
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(ObservationInspectRequest {
        request_id: format!("codex-inspect-{seq}"),
        target,
        limit,
    })
}

fn map_collab_status(status: &str) -> Option<SubagentState> {
    match status {
        "pendingInit" => Some(SubagentState::Queued),
        "running" => Some(SubagentState::Running),
        "interrupted" | "shutdown" => Some(SubagentState::Stopped),
        "completed" => Some(SubagentState::Complete),
        "errored" | "notFound" => Some(SubagentState::Failed),
        _ => None,
    }
}

fn map_activity_kind(kind: &str) -> Option<SubagentState> {
    match kind {
        "started" | "interacted" => Some(SubagentState::Running),
        "interrupted" => Some(SubagentState::Stopped),
        "completed" => Some(SubagentState::Complete),
        _ => None,
    }
}

fn map_thread_status(status: &Value) -> Option<SubagentState> {
    match status.get("type").and_then(Value::as_str) {
        Some("active") => Some(SubagentState::Running),
        Some("idle") => Some(SubagentState::Complete),
        Some("systemError") => Some(SubagentState::Failed),
        _ => None,
    }
}

fn is_terminal(state: SubagentState) -> bool {
    matches!(
        state,
        SubagentState::Complete
            | SubagentState::Failed
            | SubagentState::Stopped
            | SubagentState::Rejected
    )
}

pub(crate) fn extract_parent_thread_id(thread: &Value) -> Option<&str> {
    thread
        .get("parentThreadId")
        .and_then(Value::as_str)
        .filter(|id| valid_token(id))
        .or_else(|| {
            thread
                .get("source")
                .and_then(|s| s.get("subAgent"))
                .and_then(|s| s.get("thread_spawn"))
                .and_then(|s| s.get("parent_thread_id"))
                .and_then(Value::as_str)
                .filter(|id| valid_token(id))
        })
}

fn thread_label(thread: &Value) -> Option<String> {
    for key in ["name", "agentNickname", "preview"] {
        if let Some(value) = thread
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(bounded(value, MAX_LABEL).0);
        }
    }
    None
}

fn extract_content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str());
                if let Some(text) = text
                    && !text.is_empty()
                {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(text);
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn project_item_message(item: &Value) -> Option<(String, &'static str, InspectionMessageKind, Option<String>, String, Option<bool>)> {
    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("item");
    let kind = item.get("type").and_then(Value::as_str)?;
    match kind {
        "userMessage" => {
            let text = item
                .get("content")
                .map(extract_content_text)
                .or_else(|| item.get("text").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            if text.is_empty() {
                return None;
            }
            Some((
                format!("user:{item_id}"),
                "user",
                InspectionMessageKind::Text,
                None,
                text,
                Some(false),
            ))
        }
        "agentMessage" => {
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| item.get("content").map(extract_content_text))
                .unwrap_or_default();
            if text.is_empty() {
                return None;
            }
            Some((
                format!("agent:{item_id}"),
                "assistant",
                InspectionMessageKind::Text,
                None,
                text,
                Some(false),
            ))
        }
        "commandExecution" => {
            let cmd = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("command");
            let status = item.get("status").and_then(Value::as_str);
            let output = item.get("aggregatedOutput").and_then(Value::as_str);
            if let Some(output) = output
                && !output.is_empty()
            {
                let is_err = matches!(status, Some("failed" | "declined"))
                    || item
                        .get("exitCode")
                        .and_then(Value::as_i64)
                        .is_some_and(|code| code != 0);
                Some((
                    format!("cmd-out:{item_id}"),
                    "tool",
                    InspectionMessageKind::ToolResult,
                    Some(bounded(cmd, MAX_LABEL).0),
                    output.to_owned(),
                    Some(is_err),
                ))
            } else {
                Some((
                    format!("cmd:{item_id}"),
                    "assistant",
                    InspectionMessageKind::ToolCall,
                    Some(bounded(cmd, MAX_LABEL).0),
                    cmd.to_owned(),
                    Some(false),
                ))
            }
        }
        "mcpToolCall" => {
            let name = item.get("tool").and_then(Value::as_str).unwrap_or("mcp");
            let is_err = matches!(
                item.get("status").and_then(Value::as_str),
                Some("failed" | "declined")
            );
            Some((
                format!("mcp:{item_id}"),
                "assistant",
                InspectionMessageKind::ToolCall,
                Some(bounded(name, MAX_LABEL).0),
                format!("mcp:{name}"),
                Some(is_err),
            ))
        }
        "fileChange" => {
            let summary = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|c| c.get("path").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "fileChange".into());
            Some((
                format!("patch:{item_id}"),
                "assistant",
                InspectionMessageKind::ToolCall,
                Some("fileChange".into()),
                summary,
                Some(false),
            ))
        }
        _ => None,
    }
}

#[derive(Clone)]
struct ChildMessage {
    role: &'static str,
    kind: InspectionMessageKind,
    text: String,
    name: Option<String>,
    is_error: bool,
    truncated: bool,
}

struct ChildRun {
    thread_id: String,
    parent_thread_id: Option<String>,
    label: String,
    description: Option<String>,
    mode: Option<String>,
    state: SubagentState,
    depth: u64,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    ended_at: Option<f64>,
    current_tool: Option<String>,
    current_tool_started_at: Option<f64>,
    tool_count: u64,
    turn_count: u64,
    messages: Vec<ChildMessage>,
    message_index: HashMap<String, usize>,
    omitted_messages: u64,
}

impl ChildRun {
    fn new(thread_id: String, parent_thread_id: Option<String>, depth: u64) -> Self {
        let now = now_ms();
        Self {
            label: thread_id.clone(),
            thread_id,
            parent_thread_id,
            description: None,
            mode: Some("subagent".into()),
            state: SubagentState::Queued,
            depth,
            started_at: Some(now),
            updated_at: Some(now),
            ended_at: None,
            current_tool: None,
            current_tool_started_at: None,
            tool_count: 0,
            turn_count: 0,
            messages: Vec::new(),
            message_index: HashMap::new(),
            omitted_messages: 0,
        }
    }

    fn set_state(&mut self, next: SubagentState) {
        let now = now_ms();
        self.state = next;
        self.updated_at = Some(now);
        if is_terminal(next) {
            if self.ended_at.is_none() {
                self.ended_at = Some(now);
            }
        } else {
            self.ended_at = None;
        }
    }

    fn append_message(
        &mut self,
        key: String,
        role: &'static str,
        kind: InspectionMessageKind,
        name: Option<String>,
        delta: &str,
        is_error: bool,
        replace: bool,
    ) {
        if delta.is_empty() && !replace {
            return;
        }
        if let Some(&idx) = self.message_index.get(&key) {
            let entry = &mut self.messages[idx];
            entry.is_error |= is_error;
            if replace {
                let (text, truncated) = bounded(delta, MAX_TEXT);
                entry.text = text;
                entry.truncated = truncated;
            } else if entry.text.len() < MAX_TEXT {
                let combined = format!("{}{delta}", entry.text);
                let (text, truncated) = bounded(&combined, MAX_TEXT);
                entry.text = text;
                entry.truncated |= truncated;
            } else {
                entry.truncated = true;
            }
            return;
        }
        if self.messages.len() >= MAX_MESSAGES {
            self.omitted_messages = self.omitted_messages.saturating_add(1);
            return;
        }
        let (text, truncated) = bounded(delta, MAX_TEXT);
        let idx = self.messages.len();
        self.message_index.insert(key, idx);
        self.messages.push(ChildMessage {
            role,
            kind,
            text,
            name,
            is_error,
            truncated,
        });
    }
}

#[derive(Default)]
pub(crate) struct Tracker {
    runs: Vec<ChildRun>,
    index_by_id: HashMap<String, usize>,
    observed: bool,
    omitted: u64,
}

impl Tracker {
    pub(crate) fn is_tracked(&self, thread_id: &str) -> bool {
        self.index_by_id.contains_key(thread_id)
    }

    pub(crate) fn observed(&self) -> bool {
        self.observed
    }

    fn ensure_run(
        &mut self,
        owner_thread_id: &str,
        child_id: &str,
        parent_thread_id: Option<&str>,
    ) -> Option<usize> {
        if child_id == owner_thread_id || !valid_token(child_id) {
            return None;
        }
        if let Some(&idx) = self.index_by_id.get(child_id) {
            if let Some(pid) = parent_thread_id
                && pid != owner_thread_id
                && pid != child_id
                && self.runs[idx].parent_thread_id.is_none()
                && self.index_by_id.contains_key(pid)
            {
                let parent_depth = self.runs[self.index_by_id[pid]].depth;
                self.runs[idx].parent_thread_id = Some(pid.to_owned());
                self.runs[idx].depth = parent_depth.saturating_add(1);
            }
            return Some(idx);
        }
        let (stored_parent, depth) = match parent_thread_id {
            Some(pid) if pid != owner_thread_id && pid != child_id => {
                if let Some(&pidx) = self.index_by_id.get(pid) {
                    (Some(pid.to_owned()), self.runs[pidx].depth.saturating_add(1))
                } else {
                    (None, 1)
                }
            }
            _ => (None, 1),
        };
        if self.runs.len() >= MAX_RUNS || depth > MAX_DEPTH {
            self.omitted = self.omitted.saturating_add(1);
            self.observed = true;
            return None;
        }
        let idx = self.runs.len();
        self.index_by_id.insert(child_id.to_owned(), idx);
        self.runs
            .push(ChildRun::new(child_id.to_owned(), stored_parent, depth));
        self.observed = true;
        Some(idx)
    }

    pub(crate) fn owns_child_thread_start(&self, owner_thread_id: &str, params: &Value) -> bool {
        let Some(thread) = params.get("thread") else {
            return false;
        };
        let Some(child_id) = thread.get("id").and_then(Value::as_str) else {
            return false;
        };
        if child_id == owner_thread_id {
            return false;
        }
        if self.is_tracked(child_id) {
            return true;
        }
        matches!(
            extract_parent_thread_id(thread),
            Some(pid) if pid == owner_thread_id || self.is_tracked(pid)
        )
    }

    pub(crate) fn on_parent_item(&mut self, owner_thread_id: &str, item: &Value) -> bool {
        let Some(kind) = item.get("type").and_then(Value::as_str) else {
            return false;
        };
        match kind {
            "collabAgentToolCall" => {
                let mut changed = false;
                let prompt = item
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tool = item
                    .get("tool")
                    .and_then(Value::as_str)
                    .filter(|s| valid_token(s));
                let sender = item.get("senderThreadId").and_then(Value::as_str);
                let mut ids: Vec<String> = Vec::new();
                if let Some(receivers) = item.get("receiverThreadIds").and_then(Value::as_array) {
                    for id in receivers.iter().filter_map(Value::as_str) {
                        if !ids.iter().any(|existing| existing == id) {
                            ids.push(id.to_owned());
                        }
                    }
                }
                if let Some(states) = item.get("agentsStates").and_then(Value::as_object) {
                    for id in states.keys() {
                        if !ids.iter().any(|existing| existing == id) {
                            ids.push(id.clone());
                        }
                    }
                }
                for child_id in ids {
                    let Some(idx) = self.ensure_run(owner_thread_id, &child_id, sender) else {
                        if self.observed {
                            changed = true;
                        }
                        continue;
                    };
                    changed = true;
                    let run = &mut self.runs[idx];
                    run.updated_at = Some(now_ms());
                    if let Some(prompt) = prompt {
                        if run.description.is_none() {
                            run.description = Some(bounded(prompt, MAX_TEXT).0);
                        }
                        if run.label == run.thread_id {
                            run.label = bounded(prompt, MAX_LABEL).0;
                        }
                    }
                    if let Some(tool) = tool {
                        run.mode = Some(tool.to_owned());
                    }
                    if let Some(agent_state) = item
                        .get("agentsStates")
                        .and_then(Value::as_object)
                        .and_then(|map| map.get(&child_id))
                    {
                        if let Some(status) = agent_state
                            .get("status")
                            .and_then(Value::as_str)
                            .and_then(map_collab_status)
                        {
                            run.set_state(status);
                        }
                        if let Some(message) = agent_state
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            run.append_message(
                                format!("collab:{child_id}:{}", item["id"].as_str().unwrap_or("")),
                                "assistant",
                                InspectionMessageKind::Text,
                                None,
                                message,
                                false,
                                true,
                            );
                        }
                    }
                }
                changed
            }
            "subAgentActivity" => {
                let Some(child_id) = item.get("agentThreadId").and_then(Value::as_str) else {
                    return false;
                };
                let Some(idx) = self.ensure_run(owner_thread_id, child_id, Some(owner_thread_id))
                else {
                    return self.observed;
                };
                let run = &mut self.runs[idx];
                if let Some(path) = item
                    .get("agentPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && run.label == run.thread_id
                {
                    run.label = bounded(path, MAX_LABEL).0;
                }
                if let Some(state) = item
                    .get("kind")
                    .and_then(Value::as_str)
                    .and_then(map_activity_kind)
                {
                    run.set_state(state);
                } else {
                    run.updated_at = Some(now_ms());
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn on_child_notification(
        &mut self,
        owner_thread_id: &str,
        method: &str,
        params: &Value,
    ) -> bool {
        if method == "thread/started" {
            let Some(thread) = params.get("thread") else {
                return false;
            };
            let Some(child_id) = thread.get("id").and_then(Value::as_str) else {
                return false;
            };
            let parent = extract_parent_thread_id(thread);
            if !self.is_tracked(child_id)
                && !matches!(parent, Some(pid) if pid == owner_thread_id || self.is_tracked(pid))
            {
                return false;
            }
            let Some(idx) = self.ensure_run(owner_thread_id, child_id, parent) else {
                return self.observed;
            };
            let run = &mut self.runs[idx];
            if let Some(label) = thread_label(thread) {
                run.label = label;
            }
            if let Some(status) = thread.get("status").and_then(map_thread_status) {
                run.set_state(status);
            } else {
                run.updated_at = Some(now_ms());
            }
            return true;
        }
        let Some(child_id) = params.get("threadId").and_then(Value::as_str) else {
            return false;
        };
        let Some(&idx) = self.index_by_id.get(child_id) else {
            return false;
        };
        let run = &mut self.runs[idx];
        let now = now_ms();
        run.updated_at = Some(now);
        match method {
            "thread/status/changed" => {
                if let Some(status) = params.get("status").and_then(map_thread_status) {
                    run.set_state(status);
                    true
                } else {
                    false
                }
            }
            "turn/started" => {
                run.turn_count = run.turn_count.saturating_add(1);
                run.set_state(SubagentState::Running);
                true
            }
            "turn/completed" => {
                let status = params
                    .get("turn")
                    .and_then(|t| t.get("status"))
                    .and_then(Value::as_str);
                match status {
                    Some("failed") => run.set_state(SubagentState::Failed),
                    Some("interrupted") => run.set_state(SubagentState::Stopped),
                    _ => run.set_state(SubagentState::Complete),
                }
                true
            }
            "item/agentMessage/delta" => {
                let item_id = params.get("itemId").and_then(Value::as_str).unwrap_or("msg");
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if matches!(run.state, SubagentState::Queued) {
                    run.set_state(SubagentState::Running);
                }
                run.append_message(
                    format!("agent:{item_id}"),
                    "assistant",
                    InspectionMessageKind::Text,
                    None,
                    delta,
                    false,
                    false,
                );
                true
            }
            "item/started" | "item/completed" => {
                let Some(item) = params.get("item") else {
                    return false;
                };
                if let Some(item_type) = item.get("type").and_then(Value::as_str)
                    && matches!(item_type, "commandExecution" | "mcpToolCall" | "fileChange")
                {
                    let label = item
                        .get("command")
                        .and_then(Value::as_str)
                        .or_else(|| item.get("tool").and_then(Value::as_str))
                        .unwrap_or(item_type);
                    if method == "item/started" || run.current_tool.as_deref() != Some(label) {
                        run.current_tool = Some(bounded(label, MAX_LABEL).0);
                        run.current_tool_started_at = Some(now);
                        if method == "item/started" {
                            run.tool_count = run.tool_count.saturating_add(1);
                        }
                    }
                    if matches!(run.state, SubagentState::Queued) {
                        run.set_state(SubagentState::Running);
                    }
                }
                if let Some((key, role, kind, name, text, is_error)) = project_item_message(item) {
                    run.append_message(
                        key,
                        role,
                        kind,
                        name,
                        &text,
                        is_error.unwrap_or(false),
                        true,
                    );
                }
                true
            }
            _ => false,
        }
    }

    pub(crate) fn merge_thread_list(&mut self, owner_thread_id: &str, data: &[Value]) -> bool {
        let mut changed = false;
        for thread in data {
            let Some(child_id) = thread.get("id").and_then(Value::as_str) else {
                continue;
            };
            let parent = extract_parent_thread_id(thread);
            let Some(idx) = self.ensure_run(owner_thread_id, child_id, parent) else {
                if self.observed {
                    changed = true;
                }
                continue;
            };
            changed = true;
            let run = &mut self.runs[idx];
            if let Some(label) = thread_label(thread) {
                run.label = label;
            }
            if let Some(status) = thread.get("status").and_then(map_thread_status) {
                run.set_state(status);
            } else {
                run.updated_at = Some(now_ms());
            }
        }
        changed
    }

    pub(crate) fn snapshot(
        &self,
        owner: &str,
        epoch: &str,
        revision: u64,
        freshness: ObservationFreshness,
    ) -> Option<Box<ObservationSnapshot>> {
        if !self.observed && self.runs.is_empty() {
            return None;
        }
        let mut children_by_parent: HashMap<Option<&str>, Vec<&ChildRun>> = HashMap::new();
        for run in &self.runs {
            let parent = run
                .parent_thread_id
                .as_deref()
                .filter(|id| self.index_by_id.contains_key(*id));
            children_by_parent.entry(parent).or_default().push(run);
        }
        let active = self
            .runs
            .iter()
            .filter(|run| matches!(run.state, SubagentState::Queued | SubagentState::Running))
            .count() as u64;
        let roots = children_by_parent
            .get(&None)
            .map(|items| {
                items
                    .iter()
                    .map(|run| build_node(run, &children_by_parent, owner, freshness))
                    .collect()
            })
            .unwrap_or_default();
        Some(Box::new(ObservationSnapshot {
            kind: OBSERVATION_KIND.into(),
            inventory_mode: Some("codex-collab-threads".into()),
            version: 1,
            owner_session_uuid: owner.to_owned(),
            epoch: epoch.to_owned(),
            revision,
            coverage: ObservationCoverage {
                complete: self.omitted == 0,
                modes: vec!["codex-app-server".into()],
                limitations: vec![
                    "Codex subagent steering is not exposed until live-verified".into(),
                ],
            },
            roots,
            active_executions: active,
            omitted: ObservationOmitted {
                roots: self.omitted,
                nodes: 0,
                history: 0,
            },
            history_error: None,
        }))
    }

    pub(crate) fn inspect_from_thread_read(
        &self,
        request: &ObservationInspectRequest,
        owner: &str,
        epoch: &str,
        revision: u64,
        thread: &Value,
    ) -> ObservationInspection {
        let limit = request.limit.min(MAX_MESSAGES);
        let run_id = &request.target.identity.run_id;
        let tracked = self.index_by_id.get(run_id).map(|&idx| &self.runs[idx]);

        let mut messages: Vec<InspectionMessage> = Vec::new();
        let mut omitted_messages = 0u64;
        let mut truncated_any = false;
        if let Some(turns) = thread.get("turns").and_then(Value::as_array) {
            let mut collected: Vec<(String, &'static str, InspectionMessageKind, Option<String>, String, bool, bool)> =
                Vec::new();
            for turn in turns {
                let Some(items) = turn.get("items").and_then(Value::as_array) else {
                    continue;
                };
                for item in items {
                    if let Some((key, role, kind, name, text, is_error)) = project_item_message(item)
                    {
                        let (bounded_text, was_truncated) = bounded(&text, MAX_TEXT);
                        collected.push((
                            key,
                            role,
                            kind,
                            name,
                            bounded_text,
                            is_error.unwrap_or(false),
                            was_truncated,
                        ));
                    }
                }
            }
            let total = collected.len();
            let start = total.saturating_sub(limit);
            omitted_messages = start as u64;
            for (_, role, kind, name, text, is_error, was_truncated) in
                collected.into_iter().skip(start)
            {
                truncated_any |= was_truncated;
                messages.push(InspectionMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    tool_call_id: None,
                    content: None,
                    phase: None,
                    role: role.to_owned(),
                    kind,
                    text,
                    name,
                    is_error: Some(is_error),
                });
            }
        }
        if messages.is_empty()
            && let Some(run) = tracked
        {
            let total = run.messages.len();
            let start = total.saturating_sub(limit);
            omitted_messages = run.omitted_messages.saturating_add(start as u64);
            for msg in run.messages.iter().skip(start) {
                truncated_any |= msg.truncated;
                messages.push(InspectionMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    tool_call_id: None,
                    content: None,
                    phase: None,
                    role: msg.role.to_owned(),
                    kind: msg.kind,
                    text: msg.text.clone(),
                    name: msg.name.clone(),
                    is_error: Some(msg.is_error),
                });
            }
        }
        let final_output = messages
            .iter()
            .rev()
            .find(|msg| msg.role == "assistant" && msg.kind == InspectionMessageKind::Text)
            .map(|msg| msg.text.clone());
        let label = thread_label(thread).or_else(|| tracked.map(|run| run.label.clone()));
        let status = thread
            .get("status")
            .and_then(map_thread_status)
            .or_else(|| tracked.map(|run| run.state));
        let task = tracked.and_then(|run| run.description.clone());
        let has_messages = !messages.is_empty();
        let has_output = final_output.is_some();
        let reply = ObservationInspectReply {
            stream: None,
            history: None,
            producer: Some(InspectProducer::Capture),
            kind: OBSERVATION_INSPECTION_KIND.into(),
            version: 1,
            request_id: request.request_id.clone(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.to_owned(),
                    provider_id: crate::KEY.to_owned(),
                    run_id: run_id.clone(),
                    node_id: request.target.identity.node_id.clone(),
                },
                epoch: epoch.to_owned(),
            },
            revision,
            node_kind: Some(ObservationNodeKind::Agent),
            label,
            status,
            execution_error: None,
            host_step: None,
            task: task.clone(),
            messages,
            transcript: None,
            final_output,
            fields: ObservationFields {
                task: if task.is_some() {
                    ObservationField::Available
                } else {
                    ObservationField::Absent
                },
                transcript: if has_messages {
                    ObservationField::Available
                } else {
                    ObservationField::Absent
                },
                output: if has_output {
                    ObservationField::Available
                } else {
                    ObservationField::Absent
                },
            },
            field_errors: None,
            truncated: ObservationTruncated {
                task: false,
                messages: omitted_messages,
                final_output: false,
                transcript: omitted_messages > 0 || truncated_any,
            },
            error: None,
        };
        let source = serde_json::to_string(&reply).unwrap_or_default();
        ObservationInspection {
            history: None,
            reply,
            source,
        }
    }

    pub(crate) fn inspect_not_found(
        &self,
        request: &ObservationInspectRequest,
        owner: &str,
        epoch: &str,
        revision: u64,
        message: &str,
    ) -> ObservationInspection {
        let reply = ObservationInspectReply {
            stream: None,
            history: None,
            producer: Some(InspectProducer::Capture),
            kind: OBSERVATION_INSPECTION_KIND.into(),
            version: 1,
            request_id: request.request_id.clone(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.to_owned(),
                    provider_id: crate::KEY.to_owned(),
                    run_id: request.target.identity.run_id.clone(),
                    node_id: request.target.identity.node_id.clone(),
                },
                epoch: epoch.to_owned(),
            },
            revision,
            node_kind: None,
            label: None,
            status: None,
            execution_error: None,
            host_step: None,
            task: None,
            messages: Vec::new(),
            transcript: None,
            final_output: None,
            fields: ObservationFields {
                task: ObservationField::Absent,
                transcript: ObservationField::Unavailable,
                output: ObservationField::Absent,
            },
            field_errors: None,
            truncated: ObservationTruncated {
                task: false,
                messages: 0,
                final_output: false,
                transcript: false,
            },
            error: Some(InspectionError {
                code: InspectionErrorCode::NotFound,
                message: bounded(message, MAX_LABEL).0,
            }),
        };
        let source = serde_json::to_string(&reply).unwrap_or_default();
        ObservationInspection {
            history: None,
            reply,
            source,
        }
    }
}

fn build_node(
    run: &ChildRun,
    children_by_parent: &HashMap<Option<&str>, Vec<&ChildRun>>,
    owner: &str,
    freshness: ObservationFreshness,
) -> ObservationNode {
    let parent = run.parent_thread_id.as_deref().map(|pid| ObservationIdentity {
        owner_session_uuid: owner.to_owned(),
        provider_id: crate::KEY.to_owned(),
        run_id: pid.to_owned(),
        node_id: pid.to_owned(),
    });
    let controls = (freshness != ObservationFreshness::Disconnected)
        .then_some(ObservationControls { steer: false });
    let children = children_by_parent
        .get(&Some(run.thread_id.as_str()))
        .map(|items| {
            items
                .iter()
                .map(|child| build_node(child, children_by_parent, owner, freshness))
                .collect()
        })
        .unwrap_or_default();
    ObservationNode {
        identity: ObservationIdentity {
            owner_session_uuid: owner.to_owned(),
            provider_id: crate::KEY.to_owned(),
            run_id: run.thread_id.clone(),
            node_id: run.thread_id.clone(),
        },
        parent,
        kind: ObservationNodeKind::Agent,
        label: run.label.clone(),
        state: run.state,
        mode: run.mode.clone(),
        execution: None,
        detached: false,
        workflow_key: None,
        predecessor: None,
        context: run.description.clone(),
        runner: Some(ObservationRunner {
            kind: "agent".into(),
            provider: Some(crate::KEY.to_owned()),
            machine: None,
        }),
        freshness: Some(freshness),
        controls,
        started_at: run.started_at,
        updated_at: run.updated_at,
        ended_at: run.ended_at,
        activity: Some(SubagentActivity {
            state: Some(format!("{:?}", run.state).to_lowercase()),
            current_tool: run.current_tool.clone(),
            last_activity_at: run.updated_at,
            current_tool_started_at: run.current_tool_started_at,
            turn_count: (run.turn_count > 0).then_some(run.turn_count),
            tool_count: (run.tool_count > 0).then_some(run.tool_count),
        }),
        host_step: None,
        children,
    }
}

#[cfg(test)]
mod tests {
    use morino_agent_protocol::{
        SubagentCapabilities,
        verify::{DeterministicRng, SubagentTraceOracle},
    };
    use morino_domain::session::subagents::observation::ObservationEvent;
    use serde_json::json;

    use super::*;

    #[test]
    fn collab_items_child_notifications_and_thread_read_satisfy_formal_oracle() {
        let owner = "parent-thread";
        let ep = epoch(owner, 1);
        let mut tracker = Tracker::default();
        let mut oracle = SubagentTraceOracle::new(crate::capabilities());
        oracle
            .record_discovered(SubagentCapabilities {
                refresh: true,
                inspect: true,
                steer: false,
            })
            .unwrap();

        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "call-1",
                "type": "collabAgentToolCall",
                "tool": "spawn_agent",
                "status": "inProgress",
                "senderThreadId": owner,
                "receiverThreadIds": ["sub-1"],
                "prompt": "Audit architecture",
                "agentsStates": {
                    "sub-1": { "status": "running", "message": "starting" }
                }
            }),
        ));
        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "act-1",
                "type": "subAgentActivity",
                "agentThreadId": "sub-1",
                "agentPath": "/reviewer",
                "kind": "interacted"
            }),
        ));
        assert!(tracker.on_child_notification(
            owner,
            "thread/started",
            &json!({
                "thread": {
                    "id": "sub-2",
                    "name": "Nested helper",
                    "parentThreadId": "sub-1",
                    "status": { "type": "active", "activeFlags": [] }
                }
            }),
        ));
        let snap = tracker
            .snapshot(owner, &ep, 1, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(snap.roots.len(), 1);
        assert_eq!(snap.roots[0].children.len(), 1);
        oracle
            .record_observation(&ObservationEvent::Snapshot(Some(snap)))
            .unwrap();

        let target = ObservationTarget {
            identity: ObservationIdentity {
                owner_session_uuid: owner.into(),
                provider_id: crate::KEY.into(),
                run_id: "sub-1".into(),
                node_id: "sub-1".into(),
            },
            epoch: ep.clone(),
        };
        let req = new_inspection_request(target, 10).unwrap();
        let inspection = tracker.inspect_from_thread_read(
            &req,
            owner,
            &ep,
            1,
            &json!({
                "id": "sub-1",
                "name": "Reviewer",
                "status": { "type": "idle" },
                "turns": [{
                    "items": [
                        { "id": "u1", "type": "userMessage", "content": [{ "type": "text", "text": "Audit" }] },
                        { "id": "a1", "type": "agentMessage", "text": "All invariants hold." }
                    ]
                }]
            }),
        );
        assert_eq!(
            inspection.reply.final_output.as_deref(),
            Some("All invariants hold.")
        );
        oracle
            .record_observation(&ObservationEvent::Inspection(Some(Box::new(inspection))))
            .unwrap();

        let disconnected = tracker
            .snapshot(owner, &ep, 2, ObservationFreshness::Disconnected)
            .unwrap();
        assert!(disconnected.roots[0].controls.is_none());
        oracle
            .record_observation(&ObservationEvent::Snapshot(Some(disconnected)))
            .unwrap();
        oracle.record_process_exit().unwrap();
    }

    #[test]
    fn formal_oracle_verifies_randomized_codex_subagent_traces() {
        let statuses = [
            "pendingInit",
            "running",
            "interrupted",
            "completed",
            "errored",
            "shutdown",
            "notFound",
        ];
        for seed in 0..32_u64 {
            let mut rng = DeterministicRng::new(seed);
            let mut tracker = Tracker::default();
            let owner = "owner";
            let ep = epoch(owner, 1);
            let mut oracle = SubagentTraceOracle::new(crate::capabilities());
            let mut rev = 0_u64;
            for step in 0..40 {
                let id_num = rng.next_u64() % 6;
                let child = format!("sub-{id_num}");
                let status = statuses[(rng.next_u64() as usize) % statuses.len()];
                let changed = if step % 3 == 0 {
                    tracker.on_parent_item(
                        owner,
                        &json!({
                            "id": format!("call-{step}"),
                            "type": "collabAgentToolCall",
                            "tool": "spawn_agent",
                            "status": "inProgress",
                            "senderThreadId": owner,
                            "receiverThreadIds": [child],
                            "agentsStates": { child: { "status": status } }
                        }),
                    )
                } else {
                    let kind = ["started", "interacted", "interrupted", "completed"]
                        [(rng.next_u64() as usize) % 4];
                    tracker.on_parent_item(
                        owner,
                        &json!({
                            "id": format!("act-{step}"),
                            "type": "subAgentActivity",
                            "agentThreadId": child,
                            "agentPath": format!("/worker-{id_num}"),
                            "kind": kind
                        }),
                    )
                };
                if changed {
                    rev += 1;
                    let snap = tracker
                        .snapshot(owner, &ep, rev, ObservationFreshness::Live)
                        .unwrap();
                    oracle
                        .record_observation(&ObservationEvent::Snapshot(Some(snap)))
                        .unwrap();
                }
            }
            if tracker.observed() {
                rev += 1;
                let snap = tracker
                    .snapshot(owner, &ep, rev, ObservationFreshness::Disconnected)
                    .unwrap();
                oracle
                    .record_observation(&ObservationEvent::Snapshot(Some(snap)))
                    .unwrap();
            }
            oracle.record_process_exit().unwrap();
        }
    }
}

//! Codex App Server subagent observation tracker and bounded inspector.
//!
//! Child threads are identified uniquely by their Codex `threadId`, preventing
//! duplicate `ObservationIdentity` entries across parent collab tool calls,
//! child thread notifications, and `thread/list` refreshes.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_domain::session::subagents::{
    InspectionError, InspectionErrorCode, InspectionMessage, InspectionMessageKind,
    SubagentActivity, SubagentState,
    observation::{
        InspectProducer, OBSERVATION_INSPECTION_KIND, OBSERVATION_KIND, ObservationControls,
        ObservationCoverage, ObservationField, ObservationFields, ObservationFreshness,
        ObservationIdentity, ObservationInspectReply, ObservationInspectRequest,
        ObservationInspection, ObservationNode, ObservationNodeKind, ObservationOmitted,
        ObservationRunner, ObservationSnapshot, ObservationStream, ObservationStreamMessage,
        ObservationStreamPhase, ObservationTarget, ObservationTruncated,
    },
};
use serde_json::Value;

pub(crate) const MAX_RUNS: usize = 64;
pub(crate) const MAX_DEPTH: u64 = 8;
pub(crate) const MAX_MESSAGES: usize = 200;
pub(crate) const MAX_SUBSCRIPTIONS: usize = 16;
const MAX_TEXT: usize = 8 * 1024;
const MAX_LABEL: usize = 512;

fn is_terminal_state(state: SubagentState) -> bool {
    matches!(
        state,
        SubagentState::Complete
            | SubagentState::Failed
            | SubagentState::Stopped
            | SubagentState::Rejected
            | SubagentState::Partial
    )
}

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

fn first_line_label(text: &str) -> Option<String> {
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            return Some(bounded(&collapsed, MAX_LABEL).0);
        }
    }
    None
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
        "paused" | "waiting" => Some(SubagentState::Paused),
        "interrupted" | "shutdown" => Some(SubagentState::Stopped),
        "completed" => Some(SubagentState::Complete),
        "rejected" | "declined" => Some(SubagentState::Rejected),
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
            .and_then(first_line_label)
        {
            return Some(value);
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

struct ProjectedItem {
    key: String,
    role: &'static str,
    kind: InspectionMessageKind,
    name: Option<String>,
    text: String,
    is_error: bool,
}

fn thinking_content(text: &str) -> Vec<Value> {
    vec![serde_json::json!({ "type": "thinking", "thinking": text })]
}

fn extract_reasoning_text(item: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(summary) = item.get("summary") {
        let text = extract_content_text(summary);
        if !text.is_empty() {
            parts.push(text);
        }
    }
    if parts.is_empty() {
        if let Some(content) = item.get("content") {
            let text = extract_content_text(content);
            if !text.is_empty() {
                parts.push(text);
            }
        } else if let Some(text) = item.get("text").and_then(Value::as_str)
            && !text.is_empty()
        {
            parts.push(text.to_owned());
        }
    }
    parts.join("\n")
}

fn qualified_tool_name(item: &Value) -> Option<String> {
    let tool = item.get("tool").and_then(Value::as_str)?;
    let server = item
        .get("server")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    Some(server.map_or_else(|| tool.to_owned(), |s| format!("{s}.{tool}")))
}

fn project_item_messages(item: &Value) -> Vec<ProjectedItem> {
    let item_id = item.get("id").and_then(Value::as_str).unwrap_or("item");
    let Some(kind) = item.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };
    match kind {
        "userMessage" => {
            let text = item
                .get("content")
                .map(extract_content_text)
                .or_else(|| item.get("text").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            if text.is_empty() {
                return Vec::new();
            }
            vec![ProjectedItem {
                key: format!("user:{item_id}"),
                role: "user",
                kind: InspectionMessageKind::Text,
                name: None,
                text,
                is_error: false,
            }]
        }
        "agentMessage" => {
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| item.get("content").map(extract_content_text))
                .unwrap_or_default();
            if text.is_empty() {
                return Vec::new();
            }
            vec![ProjectedItem {
                key: format!("agent:{item_id}"),
                role: "assistant",
                kind: InspectionMessageKind::Text,
                name: None,
                text,
                is_error: false,
            }]
        }
        "reasoning" => {
            let text = extract_reasoning_text(item);
            if text.is_empty() {
                return Vec::new();
            }
            vec![ProjectedItem {
                key: format!("reason:{item_id}"),
                role: "assistant",
                kind: InspectionMessageKind::Text,
                name: None,
                text,
                is_error: false,
            }]
        }
        "commandExecution" => {
            let cmd = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("command");
            let args = serde_json::to_string(&serde_json::json!({ "command": cmd }))
                .unwrap_or_else(|_| cmd.to_owned());
            let mut out = vec![ProjectedItem {
                key: format!("cmd:{item_id}"),
                role: "assistant",
                kind: InspectionMessageKind::ToolCall,
                name: Some("shell".into()),
                text: args,
                is_error: false,
            }];
            let status = item.get("status").and_then(Value::as_str);
            let output = item.get("aggregatedOutput").and_then(Value::as_str);
            let exit_code = item.get("exitCode").and_then(Value::as_i64);
            let is_err = matches!(status, Some("failed" | "declined" | "interrupted"))
                || exit_code.is_some_and(|code| code != 0);
            let has_terminal = matches!(
                status,
                Some("completed" | "failed" | "declined" | "interrupted")
            ) || output.is_some_and(|s| !s.is_empty())
                || exit_code.is_some();
            if has_terminal {
                let text = match output {
                    Some(s) if !s.is_empty() => s.to_owned(),
                    _ if is_err => exit_code
                        .map(|c| format!("exit code {c}"))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                out.push(ProjectedItem {
                    key: format!("cmd-out:{item_id}"),
                    role: "tool",
                    kind: InspectionMessageKind::ToolResult,
                    name: Some("shell".into()),
                    text,
                    is_error: is_err,
                });
            }
            out
        }
        "mcpToolCall" => {
            let name = qualified_tool_name(item).unwrap_or_else(|| "mcp".into());
            let bounded_name = bounded(&name, MAX_LABEL).0;
            let args = item
                .get("arguments")
                .map(|a| serde_json::to_string(a).unwrap_or_else(|_| a.to_string()))
                .unwrap_or_else(|| "{}".into());
            let status = item.get("status").and_then(Value::as_str);
            let is_err = matches!(status, Some("failed" | "declined"))
                || item.get("error").is_some_and(Value::is_object)
                || item
                    .get("result")
                    .and_then(|r| r.get("isError"))
                    .and_then(Value::as_bool)
                    == Some(true);
            let mut out = vec![ProjectedItem {
                key: format!("mcp:{item_id}"),
                role: "assistant",
                kind: InspectionMessageKind::ToolCall,
                name: Some(bounded_name.clone()),
                text: args,
                is_error: false,
            }];
            if matches!(status, Some("completed" | "failed" | "declined")) {
                let result_text = item
                    .get("result")
                    .and_then(|r| r.get("content"))
                    .map(extract_content_text)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        item.get("result")
                            .map(|r| serde_json::to_string(r).unwrap_or_else(|_| r.to_string()))
                    })
                    .or_else(|| {
                        item.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                out.push(ProjectedItem {
                    key: format!("mcp-out:{item_id}"),
                    role: "tool",
                    kind: InspectionMessageKind::ToolResult,
                    name: Some(bounded_name),
                    text: result_text,
                    is_error: is_err,
                });
            }
            out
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
            let status = item.get("status").and_then(Value::as_str);
            let is_err = matches!(status, Some("failed" | "declined"));
            let mut out = vec![ProjectedItem {
                key: format!("patch:{item_id}"),
                role: "assistant",
                kind: InspectionMessageKind::ToolCall,
                name: Some("apply_patch".into()),
                text: summary,
                is_error: false,
            }];
            if matches!(status, Some("completed" | "failed" | "declined")) {
                let diff = item
                    .get("changes")
                    .and_then(Value::as_array)
                    .map(|changes| {
                        changes
                            .iter()
                            .filter_map(|c| c.get("diff").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                out.push(ProjectedItem {
                    key: format!("patch-out:{item_id}"),
                    role: "tool",
                    kind: InspectionMessageKind::ToolResult,
                    name: Some("apply_patch".into()),
                    text: diff,
                    is_error: is_err,
                });
            }
            out
        }
        _ => Vec::new(),
    }
}

fn tool_call_id_for_key(key: &str) -> Option<String> {
    for prefix in [
        "cmd-out:",
        "cmd:",
        "mcp-out:",
        "mcp:",
        "patch-out:",
        "patch:",
    ] {
        if let Some(id) = key.strip_prefix(prefix)
            && !id.is_empty()
        {
            return Some(id.to_owned());
        }
    }
    None
}

fn build_stream_from_messages(
    run_id: &str,
    sequence: u64,
    messages: &[ChildMessage],
) -> ObservationStream {
    let stream_messages = messages
        .iter()
        .map(|msg| {
            let role = if msg.role == "tool" {
                "toolResult"
            } else {
                msg.role
            };
            ObservationStreamMessage {
                normalized: None,
                raw_message: None,
                tool_event: None,
                message_key: Some(msg.key.clone()),
                block_offset: Some(0),
                tool_call_id: msg.tool_call_id.clone(),
                content: msg.content.clone(),
                key: msg.key.clone(),
                role: role.to_owned(),
                kind: msg.kind,
                text: msg.text.clone(),
                name: msg.name.clone(),
                is_error: msg.is_error,
                phase: msg.phase,
                canonical_id: None,
            }
        })
        .collect();
    ObservationStream {
        attempt: run_id.to_owned(),
        sequence: sequence.max(1),
        session_id: run_id.to_owned(),
        committed_through: None,
        task_entry_id: None,
        task_message_key: None,
        metadata: None,
        content_loss: None,
        messages: stream_messages,
    }
}

#[derive(Clone)]
struct ChildMessage {
    key: String,
    tool_call_id: Option<String>,
    role: &'static str,
    kind: InspectionMessageKind,
    text: String,
    name: Option<String>,
    is_error: bool,
    truncated: bool,
    phase: ObservationStreamPhase,
    content: Option<Vec<Value>>,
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
    stream_sequence: u64,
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
            stream_sequence: 0,
            messages: Vec::new(),
            message_index: HashMap::new(),
            omitted_messages: 0,
        }
    }

    fn bump_sequence(&mut self) {
        self.stream_sequence = self.stream_sequence.saturating_add(1);
    }

    fn set_state(&mut self, next: SubagentState) {
        let now = now_ms();
        self.state = next;
        self.updated_at = Some(now);
        self.bump_sequence();
        if is_terminal(next) {
            if self.ended_at.is_none() {
                self.ended_at = Some(now);
            }
            self.current_tool = None;
            self.current_tool_started_at = None;
            for msg in &mut self.messages {
                msg.phase = ObservationStreamPhase::Complete;
            }
        } else {
            self.ended_at = None;
        }
    }

    fn apply_thread_status(&mut self, next: SubagentState) {
        if next == SubagentState::Complete
            && matches!(
                self.state,
                SubagentState::Failed | SubagentState::Stopped | SubagentState::Rejected
            )
        {
            self.updated_at = Some(now_ms());
            return;
        }
        self.set_state(next);
    }

    #[allow(clippy::too_many_arguments)]
    fn append_message(
        &mut self,
        key: String,
        role: &'static str,
        kind: InspectionMessageKind,
        name: Option<String>,
        delta: &str,
        is_error: bool,
        replace: bool,
        phase: ObservationStreamPhase,
    ) {
        if delta.is_empty() && !replace {
            return;
        }
        let tool_call_id = tool_call_id_for_key(&key);
        if let Some(&idx) = self.message_index.get(&key) {
            let entry = &mut self.messages[idx];
            entry.is_error |= is_error;
            entry.phase = phase;
            if entry.tool_call_id.is_none() {
                entry.tool_call_id = tool_call_id;
            }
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
            if entry.key.starts_with("reason:") {
                entry.content = Some(thinking_content(&entry.text));
            }
            self.bump_sequence();
            return;
        }
        if self.messages.len() >= MAX_MESSAGES {
            self.omitted_messages = self.omitted_messages.saturating_add(1);
            return;
        }
        let (text, truncated) = bounded(delta, MAX_TEXT);
        let content = key.starts_with("reason:").then(|| thinking_content(&text));
        let idx = self.messages.len();
        self.message_index.insert(key.clone(), idx);
        self.messages.push(ChildMessage {
            key,
            tool_call_id,
            role,
            kind,
            text,
            name,
            is_error,
            truncated,
            phase,
            content,
        });
        self.bump_sequence();
    }
}

#[derive(Default)]
pub(crate) struct Tracker {
    runs: Vec<ChildRun>,
    index_by_id: HashMap<String, usize>,
    observed: bool,
    omitted: u64,
    subscriptions: HashMap<String, ObservationInspectRequest>,
    subscription_order: VecDeque<String>,
    dirty_runs: HashSet<String>,
    last_push_at: HashMap<String, Instant>,
}

impl Tracker {
    pub(crate) fn is_tracked(&self, thread_id: &str) -> bool {
        self.index_by_id.contains_key(thread_id)
    }

    pub(crate) fn is_terminal(&self, thread_id: &str) -> bool {
        self.index_by_id
            .get(thread_id)
            .is_some_and(|&idx| is_terminal_state(self.runs[idx].state))
    }

    pub(crate) fn subscribe(&mut self, request: ObservationInspectRequest, now: Instant) {
        let request_id = request.request_id.clone();
        let run_id = request.target.identity.run_id.clone();
        let stale: Vec<String> = self
            .subscriptions
            .iter()
            .filter(|(id, existing)| {
                *id == &request_id || existing.target.identity.run_id == run_id
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.unsubscribe(&id);
        }
        while self.subscriptions.len() >= MAX_SUBSCRIPTIONS {
            let Some(oldest) = self.subscription_order.pop_front() else {
                break;
            };
            self.subscriptions.remove(&oldest);
            self.last_push_at.remove(&oldest);
        }
        self.dirty_runs.remove(&run_id);
        self.last_push_at.insert(request_id.clone(), now);
        self.subscription_order.push_back(request_id.clone());
        self.subscriptions.insert(request_id, request);
    }

    pub(crate) fn unsubscribe(&mut self, request_id: &str) {
        if let Some(removed) = self.subscriptions.remove(request_id) {
            self.subscription_order.retain(|id| id != request_id);
            self.last_push_at.remove(request_id);
            let run_id = removed.target.identity.run_id;
            if !self
                .subscriptions
                .values()
                .any(|existing| existing.target.identity.run_id == run_id)
            {
                self.dirty_runs.remove(&run_id);
            }
        }
    }

    pub(crate) fn clear_subscriptions(&mut self) {
        self.subscriptions.clear();
        self.subscription_order.clear();
        self.dirty_runs.clear();
        self.last_push_at.clear();
    }

    fn mark_run_dirty(&mut self, run_id: &str) {
        if self
            .subscriptions
            .values()
            .any(|request| request.target.identity.run_id == run_id)
        {
            self.dirty_runs.insert(run_id.to_owned());
        }
    }

    pub(crate) fn next_due_deadline(&self, min_interval: Duration) -> Option<Instant> {
        self.subscriptions
            .iter()
            .filter(|(_, request)| self.dirty_runs.contains(&request.target.identity.run_id))
            .filter_map(|(id, request)| {
                let run_id = &request.target.identity.run_id;
                let immediate = self
                    .index_by_id
                    .get(run_id)
                    .is_none_or(|&idx| is_terminal_state(self.runs[idx].state));
                if immediate {
                    Some(Instant::now())
                } else {
                    self.last_push_at.get(id).map(|t| *t + min_interval)
                }
            })
            .min()
    }

    pub(crate) fn take_due_inspections(
        &mut self,
        now: Instant,
        min_interval: Duration,
        owner: &str,
        epoch: &str,
        revision: u64,
    ) -> Vec<ObservationInspection> {
        if self.dirty_runs.is_empty() || self.subscriptions.is_empty() {
            return Vec::new();
        }
        let mut due: Vec<(String, ObservationInspectRequest, bool)> = Vec::new();
        for (id, request) in &self.subscriptions {
            let run_id = &request.target.identity.run_id;
            if !self.dirty_runs.contains(run_id) {
                continue;
            }
            let terminal_or_absent = self
                .index_by_id
                .get(run_id)
                .is_none_or(|&idx| is_terminal_state(self.runs[idx].state));
            let elapsed_ok = self
                .last_push_at
                .get(id)
                .is_none_or(|last| now.saturating_duration_since(*last) >= min_interval);
            if terminal_or_absent || elapsed_ok {
                due.push((id.clone(), request.clone(), terminal_or_absent));
            }
        }
        let mut emitted = Vec::with_capacity(due.len());
        for (id, request, drop_after) in due {
            let run_id = request.target.identity.run_id.clone();
            emitted.push(self.inspect_from_cache(&request, owner, epoch, revision));
            self.dirty_runs.remove(&run_id);
            if drop_after {
                self.unsubscribe(&id);
            } else {
                self.last_push_at.insert(id, now);
            }
        }
        emitted
    }

    pub(crate) fn seed_messages_from_thread(&mut self, run_id: &str, thread: &Value) {
        let Some(&idx) = self.index_by_id.get(run_id) else {
            return;
        };
        let run = &mut self.runs[idx];
        if let Some(label) = thread_label(thread) {
            run.label = label;
        }
        if let Some(status) = thread.get("status").and_then(map_thread_status) {
            run.apply_thread_status(status);
        }
        let Some(turns) = thread.get("turns").and_then(Value::as_array) else {
            return;
        };
        let mut collected = Vec::new();
        for turn in turns {
            let Some(items) = turn.get("items").and_then(Value::as_array) else {
                continue;
            };
            for item in items {
                collected.extend(project_item_messages(item));
            }
        }
        if collected.is_empty() {
            return;
        }
        let mut needs_merge = false;
        let mut collected_keys: HashSet<String> = HashSet::with_capacity(collected.len());
        for proj in &collected {
            collected_keys.insert(proj.key.clone());
            let (bounded_text, _) = bounded(&proj.text, MAX_TEXT);
            match run.message_index.get(&proj.key).map(|&i| &run.messages[i]) {
                None => {
                    needs_merge = true;
                }
                Some(existing)
                    if existing.text != bounded_text
                        || existing.is_error != proj.is_error
                        || existing.phase != ObservationStreamPhase::Complete =>
                {
                    needs_merge = true;
                }
                _ => {}
            }
        }
        if !needs_merge {
            return;
        }
        let existing_live: Vec<ChildMessage> = run
            .messages
            .iter()
            .filter(|msg| !collected_keys.contains(&msg.key) && !msg.key.starts_with("collab:"))
            .cloned()
            .collect();
        let combined_len = collected.len().saturating_add(existing_live.len());
        let start = combined_len.saturating_sub(MAX_MESSAGES);
        let omitted_prefix = start as u64;
        let prev_seq = run.stream_sequence;
        run.messages.clear();
        run.message_index.clear();
        run.omitted_messages = run.omitted_messages.max(omitted_prefix);
        for (skipped, proj) in collected.into_iter().enumerate() {
            if skipped < start {
                continue;
            }
            run.append_message(
                proj.key,
                proj.role,
                proj.kind,
                proj.name,
                &proj.text,
                proj.is_error,
                true,
                ObservationStreamPhase::Complete,
            );
        }
        let live_skip = start.saturating_sub(collected_keys.len());
        for msg in existing_live.into_iter().skip(live_skip) {
            run.append_message(
                msg.key,
                msg.role,
                msg.kind,
                msg.name,
                &msg.text,
                msg.is_error,
                true,
                msg.phase,
            );
        }
        run.stream_sequence = prev_seq.saturating_add(1);
    }

    pub(crate) fn inspect_from_cache(
        &self,
        request: &ObservationInspectRequest,
        owner: &str,
        epoch: &str,
        revision: u64,
    ) -> ObservationInspection {
        let limit = request.limit.min(MAX_MESSAGES);
        let run_id = &request.target.identity.run_id;
        let Some(&idx) = self.index_by_id.get(run_id) else {
            return self.inspect_not_found(
                request,
                owner,
                epoch,
                revision,
                "Codex subagent thread is not tracked",
            );
        };
        let run = &self.runs[idx];
        let total = run.messages.len();
        let start = total.saturating_sub(limit);
        let slice = &run.messages[start..];
        let mut truncated_any = false;
        let messages: Vec<InspectionMessage> = slice
            .iter()
            .map(|msg| {
                truncated_any |= msg.truncated;
                InspectionMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    tool_call_id: msg.tool_call_id.clone(),
                    content: msg.content.clone(),
                    phase: Some(msg.phase),
                    role: msg.role.to_owned(),
                    kind: msg.kind,
                    text: msg.text.clone(),
                    name: msg.name.clone(),
                    is_error: Some(msg.is_error),
                }
            })
            .collect();
        let stream = (!slice.is_empty())
            .then(|| build_stream_from_messages(run_id, run.stream_sequence, slice));
        let omitted_messages = run.omitted_messages.saturating_add(start as u64);
        let final_output = messages
            .iter()
            .rev()
            .find(|msg| msg.role == "assistant" && msg.kind == InspectionMessageKind::Text)
            .map(|msg| msg.text.clone());
        let task = run.description.clone();
        let has_messages = !messages.is_empty();
        let has_output = final_output.is_some();
        let reply = ObservationInspectReply {
            stream,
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
            label: Some(run.label.clone()),
            status: Some(run.state),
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
                    (
                        Some(pid.to_owned()),
                        self.runs[pidx].depth.saturating_add(1),
                    )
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
                        if run.label == run.thread_id
                            && let Some(title) = first_line_label(prompt)
                        {
                            run.label = title;
                        }
                    }
                    if let Some(tool) = tool {
                        run.mode = Some(tool.to_owned());
                    }
                    let mut dirty_ids = Vec::new();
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
                            dirty_ids.push(child_id.clone());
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
                                ObservationStreamPhase::Complete,
                            );
                            dirty_ids.push(child_id.clone());
                        }
                    }
                    for dirty_id in dirty_ids {
                        self.mark_run_dirty(&dirty_id);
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
                    let segment = path
                        .rsplit('/')
                        .find(|part| !part.trim().is_empty())
                        .unwrap_or(path);
                    if let Some(title) = first_line_label(segment) {
                        run.label = title;
                    }
                }
                if let Some(state) = item
                    .get("kind")
                    .and_then(Value::as_str)
                    .and_then(map_activity_kind)
                {
                    run.set_state(state);
                    let id = child_id.to_owned();
                    self.mark_run_dirty(&id);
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
                run.apply_thread_status(status);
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
        let changed = match method {
            "thread/status/changed" => {
                if let Some(status) = params.get("status").and_then(map_thread_status) {
                    run.apply_thread_status(status);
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
                let item_id = params
                    .get("itemId")
                    .and_then(Value::as_str)
                    .unwrap_or("msg");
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
                    ObservationStreamPhase::Streaming,
                );
                true
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let item_id = params
                    .get("itemId")
                    .and_then(Value::as_str)
                    .unwrap_or("reason");
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if matches!(run.state, SubagentState::Queued) {
                    run.set_state(SubagentState::Running);
                }
                run.append_message(
                    format!("reason:{item_id}"),
                    "assistant",
                    InspectionMessageKind::Text,
                    None,
                    delta,
                    false,
                    false,
                    ObservationStreamPhase::Streaming,
                );
                true
            }
            "item/commandExecution/outputDelta" => {
                let item_id = params
                    .get("itemId")
                    .and_then(Value::as_str)
                    .unwrap_or("cmd");
                let delta = params.get("delta").and_then(Value::as_str).unwrap_or("");
                if matches!(run.state, SubagentState::Queued) {
                    run.set_state(SubagentState::Running);
                }
                run.append_message(
                    format!("cmd-out:{item_id}"),
                    "tool",
                    InspectionMessageKind::ToolResult,
                    Some("shell".into()),
                    delta,
                    false,
                    false,
                    ObservationStreamPhase::Streaming,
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
                let phase = if method == "item/completed" {
                    ObservationStreamPhase::Complete
                } else {
                    ObservationStreamPhase::Streaming
                };
                for proj in project_item_messages(item) {
                    if proj.role == "user"
                        && run.label == run.thread_id
                        && let Some(title) = first_line_label(&proj.text)
                    {
                        run.label = title;
                    }
                    if proj.kind == InspectionMessageKind::ToolResult
                        && proj.text.is_empty()
                        && let Some(&existing_idx) = run.message_index.get(&proj.key)
                        && !run.messages[existing_idx].text.is_empty()
                    {
                        let entry = &mut run.messages[existing_idx];
                        entry.is_error |= proj.is_error;
                        entry.phase = phase;
                        run.bump_sequence();
                        continue;
                    }
                    run.append_message(
                        proj.key,
                        proj.role,
                        proj.kind,
                        proj.name,
                        &proj.text,
                        proj.is_error,
                        true,
                        phase,
                    );
                }
                true
            }
            _ => false,
        };
        if changed {
            self.mark_run_dirty(child_id);
        }
        changed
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
                run.apply_thread_status(status);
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
        let mut child_messages: Vec<ChildMessage> = Vec::new();
        let mut omitted_messages = 0u64;
        let mut truncated_any = false;
        let mut collected: Vec<ChildMessage> = Vec::new();
        if let Some(turns) = thread.get("turns").and_then(Value::as_array) {
            for turn in turns {
                let Some(items) = turn.get("items").and_then(Value::as_array) else {
                    continue;
                };
                for item in items {
                    for proj in project_item_messages(item) {
                        let (bounded_text, was_truncated) = bounded(&proj.text, MAX_TEXT);
                        let tool_call_id = tool_call_id_for_key(&proj.key);
                        let content = proj
                            .key
                            .starts_with("reason:")
                            .then(|| thinking_content(&bounded_text));
                        collected.push(ChildMessage {
                            key: proj.key,
                            tool_call_id,
                            role: proj.role,
                            kind: proj.kind,
                            text: bounded_text,
                            name: proj.name,
                            is_error: proj.is_error,
                            truncated: was_truncated,
                            phase: ObservationStreamPhase::Complete,
                            content,
                        });
                    }
                }
            }
        }
        if collected.is_empty()
            && let Some(run) = tracked
            && !run.messages.is_empty()
        {
            return self.inspect_from_cache(request, owner, epoch, revision);
        }
        if !collected.is_empty() {
            let collected_keys: HashSet<String> =
                collected.iter().map(|msg| msg.key.clone()).collect();
            let mut merged: Vec<ChildMessage> = collected;
            if let Some(run) = tracked {
                for msg in &run.messages {
                    if !collected_keys.contains(&msg.key) && !msg.key.starts_with("collab:") {
                        merged.push(msg.clone());
                    }
                }
            }
            let total = merged.len();
            let start = total.saturating_sub(limit);
            omitted_messages = tracked.map_or(0, |r| r.omitted_messages).max(start as u64);
            for msg in merged.into_iter().skip(start) {
                truncated_any |= msg.truncated;
                messages.push(InspectionMessage {
                    normalized: None,
                    raw_message: None,
                    tool_event: None,
                    tool_call_id: msg.tool_call_id.clone(),
                    content: msg.content.clone(),
                    phase: Some(msg.phase),
                    role: msg.role.to_owned(),
                    kind: msg.kind,
                    text: msg.text.clone(),
                    name: msg.name.clone(),
                    is_error: Some(msg.is_error),
                });
                child_messages.push(msg);
            }
        }
        let stream = (!child_messages.is_empty()).then(|| {
            build_stream_from_messages(
                run_id,
                tracked.map_or(1, |r| r.stream_sequence.max(1)),
                &child_messages,
            )
        });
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
            stream,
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
    let parent = run
        .parent_thread_id
        .as_deref()
        .map(|pid| ObservationIdentity {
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

    #[test]
    fn post_failure_idle_preserves_terminal_state_and_derives_single_line_title() {
        let mut tracker = Tracker::default();
        let owner = "owner";
        let ep = epoch(owner, 1);
        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "call-1",
                "type": "collabAgentToolCall",
                "tool": "spawn_agent",
                "prompt": "Audit auth flow\nwith extra details",
                "senderThreadId": owner,
                "receiverThreadIds": ["sub-err"],
                "agentsStates": { "sub-err": { "status": "running" } }
            })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/started",
            &json!({
                "threadId": "sub-err",
                "item": { "id": "cmd-1", "type": "commandExecution", "command": "cargo test" }
            })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "turn/completed",
            &json!({ "threadId": "sub-err", "turn": { "status": "failed" } })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "thread/status/changed",
            &json!({ "threadId": "sub-err", "status": { "type": "idle" } })
        ));
        let snap = tracker
            .snapshot(owner, &ep, 1, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(snap.roots[0].label, "Audit auth flow");
        assert_eq!(snap.roots[0].state, SubagentState::Failed);
        assert_eq!(
            snap.roots[0]
                .activity
                .as_ref()
                .and_then(|a| a.current_tool.as_deref()),
            None
        );

        assert!(tracker.merge_thread_list(
            owner,
            &[json!({ "id": "sub-err", "status": { "type": "idle" } })]
        ));
        let merged = tracker
            .snapshot(owner, &ep, 2, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(merged.roots[0].state, SubagentState::Failed);
    }

    #[test]
    fn subscribe_seeds_turns_pushes_deltas_and_unsubscribes() {
        let mut tracker = Tracker::default();
        let owner = "owner";
        let ep = epoch(owner, 1);
        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "call-1",
                "type": "collabAgentToolCall",
                "tool": "spawn_agent",
                "prompt": "Inspect codex push",
                "senderThreadId": owner,
                "receiverThreadIds": ["sub-push"],
                "agentsStates": { "sub-push": { "status": "running" } }
            })
        ));
        // Equal-length live entries (2) + earlier thread/read turns (2) must merge all 4 in turn order.
        assert!(tracker.on_child_notification(
            owner,
            "item/agentMessage/delta",
            &json!({ "threadId": "sub-push", "itemId": "a2", "delta": "Live delta" })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/started",
            &json!({
                "threadId": "sub-push",
                "item": { "id": "cmd-live", "type": "commandExecution", "command": "ls" }
            })
        ));
        tracker.seed_messages_from_thread(
            "sub-push",
            &json!({
                "turns": [{
                    "items": [
                        { "id": "u1", "type": "userMessage", "content": [{ "type": "text", "text": "Start" }] },
                        { "id": "a1", "type": "agentMessage", "text": "Earlier turn" }
                    ]
                }]
            }),
        );
        let request = ObservationInspectRequest {
            request_id: "codex-sub-1".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.into(),
                    provider_id: crate::KEY.into(),
                    run_id: "sub-push".into(),
                    node_id: "sub-push".into(),
                },
                epoch: ep.clone(),
            },
            limit: 50,
        };
        let initial = tracker.inspect_from_thread_read(&request, owner, &ep, 1, &json!({}));
        let initial_stream = initial.reply.stream.as_ref().expect("stream populated");
        assert_eq!(initial_stream.messages.len(), 4);
        assert_eq!(initial_stream.messages[0].text, "Start");
        assert_eq!(initial_stream.messages[1].text, "Earlier turn");
        assert_eq!(initial_stream.messages[2].text, "Live delta");
        assert_eq!(
            initial_stream.messages[3].tool_call_id.as_deref(),
            Some("cmd-live")
        );

        let t0 = Instant::now();
        tracker.subscribe(request.clone(), t0);
        assert!(tracker.on_child_notification(
            owner,
            "item/agentMessage/delta",
            &json!({ "threadId": "sub-push", "itemId": "a2", "delta": " continued" })
        ));
        assert!(
            tracker
                .take_due_inspections(
                    t0 + Duration::from_millis(50),
                    Duration::from_millis(100),
                    owner,
                    &ep,
                    1
                )
                .is_empty()
        );
        let pushed = tracker.take_due_inspections(
            t0 + Duration::from_millis(110),
            Duration::from_millis(100),
            owner,
            &ep,
            2,
        );
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].reply.request_id, "codex-sub-1");
        let pushed_stream = pushed[0]
            .reply
            .stream
            .as_ref()
            .expect("stream populated on push");
        assert!(pushed_stream.sequence > initial_stream.sequence);
        assert!(
            pushed[0]
                .reply
                .messages
                .iter()
                .any(|m| m.text == "Earlier turn")
        );
        assert!(
            pushed[0]
                .reply
                .messages
                .iter()
                .any(|m| m.text == "Live delta continued")
        );

        tracker.unsubscribe("codex-sub-1");
        assert!(tracker.on_child_notification(
            owner,
            "item/agentMessage/delta",
            &json!({ "threadId": "sub-push", "itemId": "a3", "delta": "After unsub" })
        ));
        assert!(
            tracker
                .take_due_inspections(
                    t0 + Duration::from_millis(300),
                    Duration::from_millis(100),
                    owner,
                    &ep,
                    3
                )
                .is_empty()
        );
    }

    #[test]
    fn reasoning_deltas_output_deltas_and_paired_tool_calls_project_cleanly() {
        let mut tracker = Tracker::default();
        let owner = "owner";
        let ep = epoch(owner, 1);
        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "call-1",
                "type": "collabAgentToolCall",
                "tool": "spawn_agent",
                "prompt": "Inspect files",
                "senderThreadId": owner,
                "receiverThreadIds": ["sub-rich"],
                "agentsStates": { "sub-rich": { "status": "running" } }
            })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/reasoning/summaryTextDelta",
            &json!({ "threadId": "sub-rich", "itemId": "r1", "delta": "Check " })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/reasoning/textDelta",
            &json!({ "threadId": "sub-rich", "itemId": "r1", "delta": "layout" })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/started",
            &json!({
                "threadId": "sub-rich",
                "item": { "id": "c1", "type": "commandExecution", "command": "ls -la" }
            })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/commandExecution/outputDelta",
            &json!({ "threadId": "sub-rich", "itemId": "c1", "delta": "Cargo.toml\n" })
        ));
        assert!(tracker.on_child_notification(
            owner,
            "item/completed",
            &json!({
                "threadId": "sub-rich",
                "item": {
                    "id": "c1",
                    "type": "commandExecution",
                    "command": "ls -la",
                    "status": "completed",
                    "exitCode": 0
                }
            })
        ));
        let request = ObservationInspectRequest {
            request_id: "codex-rich-1".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.into(),
                    provider_id: crate::KEY.into(),
                    run_id: "sub-rich".into(),
                    node_id: "sub-rich".into(),
                },
                epoch: ep.clone(),
            },
            limit: 50,
        };
        let cached = tracker.inspect_from_cache(&request, owner, &ep, 2);
        let stream = cached.reply.stream.as_ref().expect("cached stream");
        let reason = stream
            .messages
            .iter()
            .find(|m| m.key == "reason:r1")
            .expect("reasoning present");
        assert_eq!(reason.text, "Check layout");
        assert_eq!(
            reason.content,
            Some(vec![
                json!({"type": "thinking", "thinking": "Check layout"})
            ])
        );
        let call = stream
            .messages
            .iter()
            .find(|m| m.key == "cmd:c1")
            .expect("tool call present");
        assert_eq!(call.name.as_deref(), Some("shell"));
        assert_eq!(call.phase, ObservationStreamPhase::Complete);
        assert_eq!(call.text, r#"{"command":"ls -la"}"#);
        let result = stream
            .messages
            .iter()
            .find(|m| m.key == "cmd-out:c1")
            .expect("tool result present");
        assert_eq!(result.name.as_deref(), Some("shell"));
        assert_eq!(result.phase, ObservationStreamPhase::Complete);
        assert_eq!(result.text, "Cargo.toml\n");

        // thread/read with reasoning + completed commandExecution + mcpToolCall + fileChange
        let from_read = tracker.inspect_from_thread_read(
            &request,
            owner,
            &ep,
            3,
            &json!({
                "turns": [{
                    "items": [
                        { "id": "r2", "type": "reasoning", "summary": [{ "text": "Plan step" }] },
                        {
                            "id": "c2",
                            "type": "commandExecution",
                            "command": "pwd",
                            "status": "completed",
                            "aggregatedOutput": "/repo\n",
                            "exitCode": 0
                        },
                        {
                            "id": "m2",
                            "type": "mcpToolCall",
                            "server": "fs",
                            "tool": "read",
                            "arguments": { "path": "README.md" },
                            "status": "completed",
                            "result": { "content": [{ "type": "text", "text": "hello" }] }
                        },
                        {
                            "id": "p2",
                            "type": "fileChange",
                            "status": "completed",
                            "changes": [{ "path": "src/lib.rs", "diff": "+ok" }]
                        }
                    ]
                }]
            }),
        );
        let read_stream = from_read.reply.stream.as_ref().expect("thread/read stream");
        assert!(read_stream.messages.iter().any(|m| {
            m.key == "reason:r2"
                && m.content == Some(vec![json!({"type": "thinking", "thinking": "Plan step"})])
        }));
        assert!(
            read_stream
                .messages
                .iter()
                .any(|m| m.key == "cmd:c2" && m.kind == InspectionMessageKind::ToolCall)
        );
        assert!(read_stream.messages.iter().any(|m| m.key == "cmd-out:c2"
            && m.kind == InspectionMessageKind::ToolResult
            && m.text == "/repo\n"));
        assert!(
            read_stream
                .messages
                .iter()
                .any(|m| m.key == "mcp:m2" && m.name.as_deref() == Some("fs.read"))
        );
        assert!(
            read_stream
                .messages
                .iter()
                .any(|m| m.key == "mcp-out:m2" && m.text == "hello")
        );
        assert!(
            read_stream
                .messages
                .iter()
                .any(|m| m.key == "patch:p2" && m.name.as_deref() == Some("apply_patch"))
        );
        assert!(
            read_stream
                .messages
                .iter()
                .any(|m| m.key == "patch-out:p2" && m.text == "+ok")
        );
    }

    #[test]
    fn failed_thread_read_fallback_subscribes_and_pushes_subsequent_deltas() {
        let mut tracker = Tracker::default();
        let owner = "owner";
        let ep = epoch(owner, 1);
        assert!(tracker.on_parent_item(
            owner,
            &json!({
                "id": "call-1",
                "type": "collabAgentToolCall",
                "tool": "spawn_agent",
                "prompt": "Warming up",
                "senderThreadId": owner,
                "receiverThreadIds": ["sub-late"],
                "agentsStates": { "sub-late": { "status": "running" } }
            })
        ));
        let request = ObservationInspectRequest {
            request_id: "codex-late-1".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.into(),
                    provider_id: crate::KEY.into(),
                    run_id: "sub-late".into(),
                    node_id: "sub-late".into(),
                },
                epoch: ep.clone(),
            },
            limit: 50,
        };
        assert!(tracker.is_tracked("sub-late"));
        assert!(!tracker.is_terminal("sub-late"));
        let fallback = tracker.inspect_from_cache(&request, owner, &ep, 1);
        assert!(fallback.reply.error.is_none());
        let t0 = Instant::now();
        tracker.subscribe(request, t0);
        assert!(tracker.on_child_notification(
            owner,
            "item/agentMessage/delta",
            &json!({ "threadId": "sub-late", "itemId": "a1", "delta": "Now visible" })
        ));
        let pushed = tracker.take_due_inspections(
            t0 + Duration::from_millis(120),
            Duration::from_millis(100),
            owner,
            &ep,
            2,
        );
        assert_eq!(pushed.len(), 1);
        assert!(
            pushed[0]
                .reply
                .stream
                .as_ref()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.text == "Now visible")
        );
    }
}

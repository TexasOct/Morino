//! Native ACP v2 subagent observation tracker and bounded inspector.
//!
//! Child sessions are identified solely by their ACP `sessionId` announced in
//! `SubagentUpdate`. Duplicate `ObservationIdentity` entries are structurally
//! impossible because `index_by_id` indexes runs uniquely by child session ID.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_client_protocol::{schema::MaybeUndefined, v2::schema as v2};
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

pub(crate) const MAX_RUNS: usize = 64;
pub(crate) const MAX_DEPTH: u64 = 8;
pub(crate) const MAX_MESSAGES: usize = 200;
pub(crate) const MAX_SUBSCRIPTIONS: usize = 16;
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
        request_id: format!("acp-inspect-{seq}"),
        target,
        limit,
    })
}

pub(crate) fn subagent_epoch(owner: &str, generation: u64) -> String {
    format!("acp:{owner}:{generation}")
}

fn map_state(state: &v2::StateUpdate) -> SubagentState {
    match state {
        v2::StateUpdate::Running(_) | v2::StateUpdate::Unknown(_) => SubagentState::Running,
        v2::StateUpdate::RequiresAction(_) => SubagentState::Paused,
        v2::StateUpdate::Idle(idle) => match idle.stop_reason.as_ref() {
            None | Some(v2::StopReason::EndTurn) => SubagentState::Complete,
            Some(v2::StopReason::Cancelled) => SubagentState::Stopped,
            Some(v2::StopReason::Refusal) => SubagentState::Rejected,
            Some(
                v2::StopReason::Error(_)
                | v2::StopReason::MaxTokens
                | v2::StopReason::MaxTurnRequests
                | v2::StopReason::Other(_),
            ) => SubagentState::Failed,
            Some(_) => SubagentState::Failed,
        },
        _ => SubagentState::Running,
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

#[derive(Clone)]
struct ChildMessage {
    key: String,
    tool_call_id: Option<String>,
    is_thinking: bool,
    role: &'static str,
    kind: InspectionMessageKind,
    text: String,
    name: Option<String>,
    truncated: bool,
    phase: ObservationStreamPhase,
}

struct ChildRun {
    session_id: String,
    parent_session_id: Option<String>,
    label: String,
    description: Option<String>,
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
    fn new(session_id: String, parent_session_id: Option<String>, depth: u64) -> Self {
        let now = now_ms();
        Self {
            label: session_id.clone(),
            session_id,
            parent_session_id,
            description: None,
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

    fn apply_state(&mut self, state: &v2::StateUpdate) {
        let next = map_state(state);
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

    #[allow(clippy::too_many_arguments)]
    fn append_message(
        &mut self,
        key: String,
        role: &'static str,
        kind: InspectionMessageKind,
        name: Option<String>,
        delta: &str,
        replace: bool,
        tool_call_id: Option<String>,
        is_thinking: bool,
        phase: ObservationStreamPhase,
    ) {
        if delta.is_empty() && !replace {
            return;
        }
        if let Some(&idx) = self.message_index.get(&key) {
            let entry = &mut self.messages[idx];
            entry.phase = phase;
            entry.is_thinking |= is_thinking;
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
            self.bump_sequence();
            return;
        }
        if self.messages.len() >= MAX_MESSAGES {
            self.omitted_messages = self.omitted_messages.saturating_add(1);
            return;
        }
        let (text, truncated) = bounded(delta, MAX_TEXT);
        let idx = self.messages.len();
        self.message_index.insert(key.clone(), idx);
        self.messages.push(ChildMessage {
            key,
            tool_call_id,
            is_thinking,
            role,
            kind,
            text,
            name,
            truncated,
            phase,
        });
        self.bump_sequence();
    }
}

fn blocks_text(blocks: &[v2::ContentBlock]) -> String {
    let mut out = String::new();
    for block in blocks {
        if let v2::ContentBlock::Text(text) = block {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&text.text);
        }
    }
    out
}

#[derive(Default)]
pub(crate) struct V2SubagentTracker {
    runs: Vec<ChildRun>,
    index_by_id: HashMap<String, usize>,
    observed: bool,
    omitted: u64,
    subscriptions: HashMap<String, ObservationInspectRequest>,
    subscription_order: VecDeque<String>,
    dirty_runs: HashSet<String>,
    last_push_at: HashMap<String, Instant>,
}

impl V2SubagentTracker {
    pub(crate) fn is_tracked(&self, session_id: &str) -> bool {
        self.index_by_id.contains_key(session_id)
    }

    pub(crate) fn is_terminal_run(&self, session_id: &str) -> bool {
        self.index_by_id
            .get(session_id)
            .is_some_and(|&idx| is_terminal(self.runs[idx].state))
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
                    .is_none_or(|&idx| is_terminal(self.runs[idx].state));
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
        provider: &str,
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
                .is_none_or(|&idx| is_terminal(self.runs[idx].state));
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
            emitted.push(self.inspect(&request, provider, owner, epoch, revision));
            self.dirty_runs.remove(&run_id);
            if drop_after {
                self.unsubscribe(&id);
            } else {
                self.last_push_at.insert(id, now);
            }
        }
        emitted
    }

    #[cfg(test)]
    pub(crate) fn observed(&self) -> bool {
        self.observed
    }

    fn ensure_run(
        &mut self,
        child_id: &str,
        parent_session_id: Option<String>,
        depth: u64,
    ) -> Option<usize> {
        if let Some(&idx) = self.index_by_id.get(child_id) {
            return Some(idx);
        }
        if !valid_token(child_id) || self.runs.len() >= MAX_RUNS || depth > MAX_DEPTH {
            self.omitted = self.omitted.saturating_add(1);
            self.observed = true;
            return None;
        }
        let idx = self.runs.len();
        self.index_by_id.insert(child_id.to_owned(), idx);
        self.runs
            .push(ChildRun::new(child_id.to_owned(), parent_session_id, depth));
        self.observed = true;
        Some(idx)
    }

    pub(crate) fn on_subagent_update(
        &mut self,
        parent_session_id: &str,
        is_root_parent: bool,
        update: &v2::SubagentUpdate,
    ) -> bool {
        let child_id = update.session_id.0.as_ref();
        if child_id == parent_session_id {
            return false;
        }
        let (parent_id, depth) = if is_root_parent {
            (None, 1)
        } else {
            let parent_depth = self
                .index_by_id
                .get(parent_session_id)
                .map_or(1, |&idx| self.runs[idx].depth);
            (
                Some(parent_session_id.to_owned()),
                parent_depth.saturating_add(1),
            )
        };
        let Some(idx) = self.ensure_run(child_id, parent_id, depth) else {
            return true;
        };
        let run = &mut self.runs[idx];
        run.updated_at = Some(now_ms());
        match &update.title {
            MaybeUndefined::Value(title) if !title.trim().is_empty() => {
                run.label = bounded(title, MAX_LABEL).0;
            }
            MaybeUndefined::Null => {
                run.label = run.session_id.clone();
            }
            _ => {}
        }
        match &update.description {
            MaybeUndefined::Value(desc) => {
                run.description = Some(bounded(desc, MAX_TEXT).0);
                if run.label == run.session_id
                    && let Some(title) = first_line_label(desc)
                {
                    run.label = title;
                }
            }
            MaybeUndefined::Null => {
                run.description = None;
            }
            MaybeUndefined::Undefined => {}
        }
        if let MaybeUndefined::Value(state) = &update.state {
            run.apply_state(state);
        }
        self.mark_run_dirty(child_id);
        true
    }

    pub(crate) fn on_child_notification(
        &mut self,
        child_session_id: &str,
        update: &v2::SessionUpdate,
    ) -> bool {
        if let v2::SessionUpdate::SubagentUpdate(nested) = update {
            return self.on_subagent_update(child_session_id, false, nested);
        }
        let Some(&idx) = self.index_by_id.get(child_session_id) else {
            return false;
        };
        let run = &mut self.runs[idx];
        let now = now_ms();
        run.updated_at = Some(now);
        let changed = match update {
            v2::SessionUpdate::StateUpdate(state) => {
                run.apply_state(state);
                if matches!(state, v2::StateUpdate::Running(_)) {
                    run.turn_count = run.turn_count.saturating_add(1);
                }
                true
            }
            v2::SessionUpdate::ToolCallUpdate(tool) => {
                let tool_id = tool.tool_call_id.0.to_string();
                let name = tool
                    .name
                    .as_opt_ref()
                    .flatten()
                    .cloned()
                    .or_else(|| tool.title.as_opt_ref().flatten().cloned())
                    .unwrap_or_else(|| tool_id.clone());
                if run.current_tool.as_deref() != Some(name.as_str()) {
                    run.current_tool = Some(bounded(&name, MAX_LABEL).0);
                    run.current_tool_started_at = Some(now);
                    run.tool_count = run.tool_count.saturating_add(1);
                }
                if matches!(run.state, SubagentState::Queued) {
                    run.state = SubagentState::Running;
                }
                let text = tool
                    .title
                    .as_opt_ref()
                    .flatten()
                    .cloned()
                    .unwrap_or_else(|| format!("tool {tool_id}"));
                run.append_message(
                    format!("tool:{tool_id}"),
                    "assistant",
                    InspectionMessageKind::ToolCall,
                    Some(bounded(&name, MAX_LABEL).0),
                    &text,
                    true,
                    Some(tool_id),
                    false,
                    ObservationStreamPhase::Streaming,
                );
                true
            }
            v2::SessionUpdate::ToolCallContentChunk(chunk) => {
                if let v2::ToolCallContent::Content(content) = &chunk.content
                    && let v2::ContentBlock::Text(text) = &content.content
                {
                    let tool_id = chunk.tool_call_id.0.to_string();
                    run.append_message(
                        format!("tool-result:{tool_id}"),
                        "tool",
                        InspectionMessageKind::ToolResult,
                        None,
                        &text.text,
                        false,
                        Some(tool_id),
                        false,
                        ObservationStreamPhase::Streaming,
                    );
                }
                true
            }
            v2::SessionUpdate::UserMessageChunk(chunk) => {
                if let v2::ContentBlock::Text(text) = &chunk.content {
                    if run.label == run.session_id
                        && let Some(title) = first_line_label(&text.text)
                    {
                        run.label = title;
                    }
                    run.append_message(
                        format!("user:{}", chunk.message_id.0),
                        "user",
                        InspectionMessageKind::Text,
                        None,
                        &text.text,
                        false,
                        None,
                        false,
                        ObservationStreamPhase::Streaming,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::UserMessage(message) => {
                if let MaybeUndefined::Value(blocks) = &message.content {
                    let text = blocks_text(blocks);
                    if run.label == run.session_id
                        && let Some(title) = first_line_label(&text)
                    {
                        run.label = title;
                    }
                    run.append_message(
                        format!("user:{}", message.message_id.0),
                        "user",
                        InspectionMessageKind::Text,
                        None,
                        &text,
                        true,
                        None,
                        false,
                        ObservationStreamPhase::Complete,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::AgentMessageChunk(chunk) => {
                if let v2::ContentBlock::Text(text) = &chunk.content {
                    if matches!(run.state, SubagentState::Queued) {
                        run.state = SubagentState::Running;
                    }
                    run.append_message(
                        format!("agent:{}", chunk.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text.text,
                        false,
                        None,
                        false,
                        ObservationStreamPhase::Streaming,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::AgentMessage(message) => {
                if let MaybeUndefined::Value(blocks) = &message.content {
                    let text = blocks_text(blocks);
                    run.append_message(
                        format!("agent:{}", message.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text,
                        true,
                        None,
                        false,
                        ObservationStreamPhase::Complete,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::AgentThoughtChunk(chunk) => {
                if let v2::ContentBlock::Text(text) = &chunk.content {
                    run.append_message(
                        format!("thought:{}", chunk.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text.text,
                        false,
                        None,
                        true,
                        ObservationStreamPhase::Streaming,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::AgentThought(message) => {
                if let MaybeUndefined::Value(blocks) = &message.content {
                    let text = blocks_text(blocks);
                    run.append_message(
                        format!("thought:{}", message.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text,
                        true,
                        None,
                        true,
                        ObservationStreamPhase::Complete,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::SessionMessageChunk(chunk) => {
                if let v2::ContentBlock::Text(text) = &chunk.content {
                    run.append_message(
                        format!("session-msg:{}", chunk.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text.text,
                        false,
                        None,
                        false,
                        ObservationStreamPhase::Streaming,
                    );
                    true
                } else {
                    false
                }
            }
            v2::SessionUpdate::SessionMessage(message) => {
                if let MaybeUndefined::Value(blocks) = &message.content {
                    let text = blocks_text(blocks);
                    run.append_message(
                        format!("session-msg:{}", message.message_id.0),
                        "assistant",
                        InspectionMessageKind::Text,
                        None,
                        &text,
                        true,
                        None,
                        false,
                        ObservationStreamPhase::Complete,
                    );
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed {
            self.mark_run_dirty(child_session_id);
        }
        changed
    }

    pub(crate) fn snapshot(
        &self,
        provider: &str,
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
                .parent_session_id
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
                    .map(|run| build_node(run, &children_by_parent, provider, owner, freshness))
                    .collect()
            })
            .unwrap_or_default();
        Some(Box::new(ObservationSnapshot {
            kind: OBSERVATION_KIND.into(),
            inventory_mode: Some("acp-v2-subagents".into()),
            version: 1,
            owner_session_uuid: owner.to_owned(),
            epoch: epoch.to_owned(),
            revision,
            coverage: ObservationCoverage {
                complete: self.omitted == 0,
                modes: vec!["acp-v2".into()],
                limitations: vec![
                    "ACP v2 subagent steering is not exposed until supported by the peer contract"
                        .into(),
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

    pub(crate) fn inspect(
        &self,
        request: &ObservationInspectRequest,
        provider: &str,
        owner: &str,
        epoch: &str,
        revision: u64,
    ) -> ObservationInspection {
        let limit = request.limit.min(MAX_MESSAGES);
        let run_id = &request.target.identity.run_id;
        let Some(&idx) = self.index_by_id.get(run_id) else {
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
                        provider_id: provider.to_owned(),
                        run_id: run_id.clone(),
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
                    message: "ACP v2 subagent session is not tracked".into(),
                }),
            };
            let source = serde_json::to_string(&reply).unwrap_or_default();
            return ObservationInspection {
                history: None,
                reply,
                source,
            };
        };
        let run = &self.runs[idx];
        let total = run.messages.len();
        let start = total.saturating_sub(limit);
        let slice = &run.messages[start..];
        let messages: Vec<InspectionMessage> = slice
            .iter()
            .map(|msg| InspectionMessage {
                normalized: None,
                raw_message: None,
                tool_event: None,
                tool_call_id: msg.tool_call_id.clone(),
                content: msg
                    .is_thinking
                    .then(|| vec![serde_json::json!({"type": "thinking", "thinking": msg.text})]),
                phase: Some(msg.phase),
                role: msg.role.to_owned(),
                kind: msg.kind,
                text: msg.text.clone(),
                name: msg.name.clone(),
                is_error: Some(false),
            })
            .collect();
        let stream_messages: Vec<ObservationStreamMessage> = slice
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
                    content: msg.is_thinking.then(|| {
                        vec![serde_json::json!({"type": "thinking", "thinking": msg.text})]
                    }),
                    key: msg.key.clone(),
                    role: role.to_owned(),
                    kind: msg.kind,
                    text: msg.text.clone(),
                    name: msg.name.clone(),
                    is_error: false,
                    phase: msg.phase,
                    canonical_id: None,
                }
            })
            .collect();
        let stream = (!stream_messages.is_empty()).then(|| ObservationStream {
            attempt: run.session_id.clone(),
            sequence: run.stream_sequence.max(1),
            session_id: run.session_id.clone(),
            committed_through: None,
            task_entry_id: None,
            task_message_key: None,
            metadata: None,
            content_loss: None,
            messages: stream_messages,
        });
        let omitted_messages = run.omitted_messages.saturating_add(start as u64);
        let final_output = run
            .messages
            .iter()
            .rev()
            .find(|msg| {
                msg.role == "assistant"
                    && msg.kind == InspectionMessageKind::Text
                    && !msg.is_thinking
            })
            .map(|msg| msg.text.clone());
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
                    provider_id: provider.to_owned(),
                    run_id: run.session_id.clone(),
                    node_id: run.session_id.clone(),
                },
                epoch: epoch.to_owned(),
            },
            revision,
            node_kind: Some(ObservationNodeKind::Agent),
            label: Some(run.label.clone()),
            status: Some(run.state),
            execution_error: None,
            host_step: None,
            task: run.description.clone(),
            messages,
            transcript: None,
            final_output,
            fields: ObservationFields {
                task: if run.description.is_some() {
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
                transcript: omitted_messages > 0 || run.messages.iter().any(|m| m.truncated),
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
}

fn build_node(
    run: &ChildRun,
    children_by_parent: &HashMap<Option<&str>, Vec<&ChildRun>>,
    provider: &str,
    owner: &str,
    freshness: ObservationFreshness,
) -> ObservationNode {
    let parent = run
        .parent_session_id
        .as_deref()
        .map(|pid| ObservationIdentity {
            owner_session_uuid: owner.to_owned(),
            provider_id: provider.to_owned(),
            run_id: pid.to_owned(),
            node_id: pid.to_owned(),
        });
    let controls = (freshness != ObservationFreshness::Disconnected)
        .then_some(ObservationControls { steer: false });
    let children = children_by_parent
        .get(&Some(run.session_id.as_str()))
        .map(|items| {
            items
                .iter()
                .map(|child| build_node(child, children_by_parent, provider, owner, freshness))
                .collect()
        })
        .unwrap_or_default();
    ObservationNode {
        identity: ObservationIdentity {
            owner_session_uuid: owner.to_owned(),
            provider_id: provider.to_owned(),
            run_id: run.session_id.clone(),
            node_id: run.session_id.clone(),
        },
        parent,
        kind: ObservationNodeKind::Agent,
        label: run.label.clone(),
        state: run.state,
        mode: Some("subagent".into()),
        execution: None,
        detached: false,
        workflow_key: None,
        predecessor: None,
        context: run.description.clone(),
        runner: Some(ObservationRunner {
            kind: "agent".into(),
            provider: Some(provider.to_owned()),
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
        AgentCapabilities, Capability, SubagentCapabilities,
        verify::{DeterministicRng, SubagentTraceOracle},
    };
    use morino_domain::session::subagents::observation::ObservationEvent;

    use super::*;

    fn test_caps() -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SubagentEvents)
            .with(Capability::SubagentControl)
    }

    #[test]
    fn nested_subagents_disconnect_and_inspection_satisfy_formal_oracle() {
        let mut tracker = V2SubagentTracker::default();
        let owner = "parent-1";
        let epoch = subagent_epoch(owner, 1);
        let mut oracle = SubagentTraceOracle::new(test_caps());
        oracle
            .record_discovered(SubagentCapabilities {
                refresh: true,
                inspect: true,
                steer: false,
            })
            .unwrap();

        let root_update = v2::SubagentUpdate::new("child-1")
            .title("Researcher")
            .description("Investigate ACP v2")
            .state(v2::StateUpdate::Running(v2::RunningStateUpdate::new()));
        assert!(tracker.on_subagent_update(owner, true, &root_update));
        let nested_update = v2::SubagentUpdate::new("child-2")
            .title("Helper")
            .state(v2::StateUpdate::Running(v2::RunningStateUpdate::new()));
        assert!(
            tracker.on_child_notification(
                "child-1",
                &v2::SessionUpdate::SubagentUpdate(nested_update)
            )
        );
        assert!(tracker.on_child_notification(
            "child-1",
            &v2::SessionUpdate::AgentMessageChunk(v2::ContentChunk::new(
                v2::ContentBlock::Text(v2::TextContent::new("found root cause")),
                "m1",
            ))
        ));

        let snap = tracker
            .snapshot("agy", owner, &epoch, 1, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(snap.roots.len(), 1);
        assert_eq!(snap.roots[0].children.len(), 1);
        oracle
            .record_observation(&ObservationEvent::Snapshot(Some(snap)))
            .unwrap();

        let target = ObservationTarget {
            identity: ObservationIdentity {
                owner_session_uuid: owner.into(),
                provider_id: "agy".into(),
                run_id: "child-1".into(),
                node_id: "child-1".into(),
            },
            epoch: epoch.clone(),
        };
        let req = new_inspection_request(target, 10).unwrap();
        let inspection = tracker.inspect(&req, "agy", owner, &epoch, 1);
        assert_eq!(inspection.reply.messages.len(), 1);
        assert_eq!(
            inspection.reply.final_output.as_deref(),
            Some("found root cause")
        );
        oracle
            .record_observation(&ObservationEvent::Inspection(Some(Box::new(inspection))))
            .unwrap();

        let disconnected = tracker
            .snapshot("agy", owner, &epoch, 2, ObservationFreshness::Disconnected)
            .unwrap();
        assert!(disconnected.roots[0].controls.is_none());
        oracle
            .record_observation(&ObservationEvent::Snapshot(Some(disconnected)))
            .unwrap();
        oracle.record_process_exit().unwrap();
    }

    #[test]
    fn formal_oracle_verifies_randomized_acp_v2_subagent_traces() {
        for seed in 0..32_u64 {
            let mut rng = DeterministicRng::new(seed);
            let mut tracker = V2SubagentTracker::default();
            let owner = "owner";
            let epoch = subagent_epoch(owner, 1);
            let mut oracle = SubagentTraceOracle::new(test_caps());
            let mut rev = 0_u64;
            for _ in 0..40 {
                let id_num = rng.next_u64() % 6;
                let child = format!("child-{id_num}");
                let state = match rng.next_u64() % 4 {
                    0 => v2::StateUpdate::Running(v2::RunningStateUpdate::new()),
                    1 => v2::StateUpdate::RequiresAction(v2::RequiresActionStateUpdate::new()),
                    2 => v2::StateUpdate::Idle(
                        v2::IdleStateUpdate::new().stop_reason(v2::StopReason::EndTurn),
                    ),
                    _ => v2::StateUpdate::Idle(
                        v2::IdleStateUpdate::new().stop_reason(v2::StopReason::Cancelled),
                    ),
                };
                let update = v2::SubagentUpdate::new(child.clone())
                    .title(format!("Worker {id_num}"))
                    .state(state);
                let is_nested = id_num >= 4 && tracker.is_tracked("child-0");
                let changed = if is_nested {
                    tracker.on_child_notification(
                        "child-0",
                        &v2::SessionUpdate::SubagentUpdate(update),
                    )
                } else {
                    tracker.on_subagent_update(owner, true, &update)
                };
                if changed {
                    rev += 1;
                    let snap = tracker
                        .snapshot("agy", owner, &epoch, rev, ObservationFreshness::Live)
                        .unwrap();
                    oracle
                        .record_observation(&ObservationEvent::Snapshot(Some(snap)))
                        .unwrap();
                }
            }
            if tracker.observed() {
                rev += 1;
                let snap = tracker
                    .snapshot(
                        "agy",
                        owner,
                        &epoch,
                        rev,
                        ObservationFreshness::Disconnected,
                    )
                    .unwrap();
                oracle
                    .record_observation(&ObservationEvent::Snapshot(Some(snap)))
                    .unwrap();
            }
            oracle.record_process_exit().unwrap();
        }
    }

    #[test]
    fn fallback_title_refusal_and_terminal_tool_clearing() {
        let mut tracker = V2SubagentTracker::default();
        let owner = "owner";
        let ep = subagent_epoch(owner, 1);
        let update = v2::SubagentUpdate::new("sess-12345678")
            .description("Check ACP v2 alignment\nline two")
            .state(v2::StateUpdate::Running(v2::RunningStateUpdate::new()));
        assert!(tracker.on_subagent_update(owner, true, &update));
        assert!(tracker.on_child_notification(
            "sess-12345678",
            &v2::SessionUpdate::ToolCallUpdate(v2::ToolCallUpdate::new("tool-1").name("read_file"))
        ));
        let live = tracker
            .snapshot("agy", owner, &ep, 1, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(live.roots[0].label, "Check ACP v2 alignment");
        assert_eq!(
            live.roots[0]
                .activity
                .as_ref()
                .and_then(|a| a.current_tool.as_deref()),
            Some("read_file")
        );

        let refused = v2::SubagentUpdate::new("sess-12345678").state(v2::StateUpdate::Idle(
            v2::IdleStateUpdate::new().stop_reason(v2::StopReason::Refusal),
        ));
        assert!(tracker.on_subagent_update(owner, true, &refused));
        let done = tracker
            .snapshot("agy", owner, &ep, 2, ObservationFreshness::Live)
            .unwrap();
        assert_eq!(done.roots[0].state, SubagentState::Rejected);
        assert_eq!(
            done.roots[0]
                .activity
                .as_ref()
                .and_then(|a| a.current_tool.as_deref()),
            None
        );
    }

    #[test]
    fn subscribe_pushes_throttled_updates_flushes_terminal_immediately_and_unsubscribes() {
        let mut tracker = V2SubagentTracker::default();
        let owner = "owner";
        let ep = subagent_epoch(owner, 1);
        assert!(
            tracker.on_subagent_update(
                owner,
                true,
                &v2::SubagentUpdate::new("child-push")
                    .title("Push Worker")
                    .state(v2::StateUpdate::Running(v2::RunningStateUpdate::new()))
            )
        );
        let request = ObservationInspectRequest {
            request_id: "acp-sub-1".into(),
            target: ObservationTarget {
                identity: ObservationIdentity {
                    owner_session_uuid: owner.into(),
                    provider_id: "agy".into(),
                    run_id: "child-push".into(),
                    node_id: "child-push".into(),
                },
                epoch: ep.clone(),
            },
            limit: 50,
        };
        let t0 = Instant::now();
        tracker.subscribe(request.clone(), t0);
        assert!(tracker.on_child_notification(
            "child-push",
            &v2::SessionUpdate::AgentThoughtChunk(v2::ContentChunk::new(
                v2::ContentBlock::Text(v2::TextContent::new("thinking step")),
                "th-1",
            ))
        ));
        assert!(
            tracker.on_child_notification(
                "child-push",
                &v2::SessionUpdate::ToolCallUpdate(
                    v2::ToolCallUpdate::new("t-1")
                        .name("read")
                        .title("Read file")
                )
            )
        );
        assert!(tracker.on_child_notification(
            "child-push",
            &v2::SessionUpdate::ToolCallContentChunk(v2::ToolCallContentChunk::new(
                "t-1",
                v2::ToolCallContent::Content(Box::new(v2::Content::new(v2::ContentBlock::Text(
                    v2::TextContent::new("file contents"),
                )))),
            ))
        ));
        assert!(tracker.on_child_notification(
            "child-push",
            &v2::SessionUpdate::AgentMessageChunk(v2::ContentChunk::new(
                v2::ContentBlock::Text(v2::TextContent::new("hello ")),
                "msg-1",
            ))
        ));
        // Before 100ms elapses, non-terminal delta is held for coalescing.
        assert!(
            tracker
                .take_due_inspections(
                    t0 + Duration::from_millis(40),
                    Duration::from_millis(100),
                    "agy",
                    owner,
                    &ep,
                    1
                )
                .is_empty()
        );
        // After 100ms elapses, delta pushes with the same request_id.
        let pushed = tracker.take_due_inspections(
            t0 + Duration::from_millis(110),
            Duration::from_millis(100),
            "agy",
            owner,
            &ep,
            2,
        );
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0].reply.request_id, "acp-sub-1");
        assert_eq!(pushed[0].reply.final_output.as_deref(), Some("hello "));
        let stream1 = pushed[0].reply.stream.as_ref().expect("stream populated");
        assert!(stream1.messages.iter().any(|m| {
            m.content
                .as_ref()
                .is_some_and(|c| c[0]["type"] == "thinking")
        }));
        assert!(
            stream1
                .messages
                .iter()
                .any(|m| m.kind == InspectionMessageKind::ToolCall
                    && m.tool_call_id.as_deref() == Some("t-1"))
        );
        assert!(
            stream1
                .messages
                .iter()
                .any(|m| m.kind == InspectionMessageKind::ToolResult
                    && m.tool_call_id.as_deref() == Some("t-1"))
        );

        // Terminal update flushes immediately even inside the throttle window and auto-drops.
        assert!(tracker.on_subagent_update(
            owner,
            true,
            &v2::SubagentUpdate::new("child-push").state(v2::StateUpdate::Idle(
                v2::IdleStateUpdate::new().stop_reason(v2::StopReason::EndTurn),
            ))
        ));
        let final_push = tracker.take_due_inspections(
            t0 + Duration::from_millis(120),
            Duration::from_millis(100),
            "agy",
            owner,
            &ep,
            3,
        );
        assert_eq!(final_push.len(), 1);
        assert_eq!(final_push[0].reply.status, Some(SubagentState::Complete));
        let stream2 = final_push[0]
            .reply
            .stream
            .as_ref()
            .expect("final stream populated");
        assert!(stream2.sequence > stream1.sequence);
        assert!(
            stream2
                .messages
                .iter()
                .all(|m| m.phase == ObservationStreamPhase::Complete)
        );
        assert!(tracker.subscriptions.is_empty());

        // Explicit unsubscribe drops active subscriptions before any later push.
        tracker.subscribe(request, t0 + Duration::from_millis(200));
        tracker.unsubscribe("acp-sub-1");
        assert!(tracker.on_child_notification(
            "child-push",
            &v2::SessionUpdate::AgentMessageChunk(v2::ContentChunk::new(
                v2::ContentBlock::Text(v2::TextContent::new("ignored")),
                "msg-2",
            ))
        ));
        assert!(
            tracker
                .take_due_inspections(
                    t0 + Duration::from_millis(400),
                    Duration::from_millis(100),
                    "agy",
                    owner,
                    &ep,
                    4
                )
                .is_empty()
        );
    }
}

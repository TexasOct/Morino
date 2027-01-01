//! ACP's typed updates enter the same domain stream as Pi and native Codex.
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    error::Error,
    fmt::{Display, Formatter},
    time::Duration,
};

use agent_client_protocol::{
    AcpAgentConfig,
    v1::schema::{
        self, ContentChunk, PlanEntryStatus, PromptResponse, SessionConfigId,
        SessionConfigOptionValue, SessionId, SessionModeId, SessionNotification, StopReason,
    },
};
use morino_domain::session::{
    activity::ActivityState,
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
    permission::PermissionDecision,
    plan::{PlanStep, PlanStepStatus, SessionPlan},
    prompt::PromptInputPolicy,
    usage::{UsageObservation, UsageSnapshot},
};
use serde_json::{Value, json};
use tokio::runtime::Handle;

use crate::{
    AcpConnection, ConnectionError, Event, EventWake, SessionOptions,
    connection::{EVENT_BYTES, MAX_PROMPT_BYTES, MAX_UPDATE_BYTES},
    driver::StartupFailureKind,
    storage::Store,
};

mod content;
mod replay;
mod terminal;
mod tools;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    ForeignSession,
    NoActivePrompt,
    ReceiptMismatch,
    Busy,
    Capacity,
    InvalidContent,
    OrphanTool,
    ConflictingTool,
    LateEndedToolUpdate,
    Storage(String),
    Connection(ConnectionError),
}

impl Display for StreamError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for StreamError {}
impl From<ConnectionError> for StreamError {
    fn from(error: ConnectionError) -> Self {
        Self::Connection(error)
    }
}

#[derive(Debug)]
pub enum StreamEvent {
    Session(SessionEvent),
    /// Exact retained-entry observation from the imported continuation path,
    /// not an edit to the current prompt's transcript.
    ImportedHistoryEntry(Box<SessionEntry>),
    /// Control-plane metadata and connection evidence stay separate from the
    /// transcript. Consumers never decode raw ACP to infer a tool outcome.
    Source(Event),
    /// Non-fatal protocol noise ignored without terminating the session
    /// (e.g., trailing updates after prompt completion or late metadata on an ended tool).
    Ignored(StreamError),
    Refused(StreamError),
}

struct PreparedPrompt {
    raw: Value,
    blocks: Vec<ContentBlock>,
}

/// Runtime completion is drained one message at a time, before its source
/// receipt. Cold content must never be expanded into a lifetime-sized queue.
struct PromptCompletion {
    receipt: u64,
    next: usize,
    state: ActivityState,
    stop: Option<String>,
    error: Option<String>,
    source_result: Value,
    lifecycle_emitted: bool,
    fallback: bool,
    refusal: Option<StreamError>,
    source: Option<Event>,
}

struct Turn {
    receipt: u64,
    in_flight: Vec<u64>,
    id: String,
    messages: BTreeMap<String, NormalizedMessage>,
    approx_bytes: BTreeMap<String, usize>,
    evicted: Vec<(String, NormalizedMessage)>,
    order: Vec<String>,
    flushed_order_prefix: usize,
    focus: Option<String>,
    focus_message_id: Option<String>,
    steered_focus_alias: Option<(String, String)>,
    segment: u64,
}

/// Source-owned, bounded live projection. `scope` must identify this runtime
/// attachment, so locally allocated prompt IDs cannot alias a prior attachment.
pub struct StreamProjection {
    session: SessionId,
    scope: String,
    turn: Option<Turn>,
    /// Loaded source messages can receive detached continuation; they never own
    /// an accepted prompt receipt or synthesize a live turn lifecycle.
    imported_turn: Option<Turn>,
    tools: Store,
    tool_cache: BTreeMap<String, (tools::Tool, bool)>,
    tool_cache_order: VecDeque<String>,
    imported_tools: HashSet<String>,
    parent: Option<String>,
    last_receipt: u64,
    usage_sequence: u64,
    replaying: bool,
    replay_scope: Option<String>,
    /// Imported entry updates retain their original place in the history chain.
    history_parents: BTreeMap<String, Option<String>>,
    /// Latest replay key per producer messageId, used to resume a detached
    /// continuation after session/load without collapsing distinct turns.
    imported_message_keys: BTreeMap<String, String>,
    /// Producer messageIds that exist in the load history boundary.
    loaded_message_ids: HashSet<String>,
    /// Loaded messageIds that have already received a post-load continuation.
    /// Only these remain owned by history while a local prompt is active; other
    /// historical IDs may be legitimately reused by a live turn.
    continued_imported_messages: HashSet<String>,
    /// True only while applying a detached continuation chunk.
    continuation_chunk: bool,
}

// A failed prompt has one failure owner. Earlier segments still need their
// original IDs retired, but must not each render the turn's error.
fn settle_message(
    message: &mut NormalizedMessage,
    state: ActivityState,
    stop: Option<&str>,
    error: Option<&str>,
    last: bool,
) {
    // Keep the terminal state for every producer. An unreadable body also
    // needs an explicit failure marker so the reducer retires its preview.
    message.state = Some(state);
    if error.is_some() && !last {
        message.is_error = message.terminal_body_unavailable;
        return;
    }
    message.stop_reason = stop.map(str::to_owned);
    message.is_error = error.is_some();
    message.error_message = error.map(str::to_owned);
}

impl StreamProjection {
    pub fn new(session: SessionId, scope: String) -> Self {
        Self {
            session,
            scope,
            turn: None,
            imported_turn: None,
            tools: Store::default(),
            tool_cache: BTreeMap::new(),
            tool_cache_order: VecDeque::new(),
            imported_tools: HashSet::new(),
            parent: None,
            last_receipt: 0,
            usage_sequence: 0,
            replaying: false,
            replay_scope: None,
            history_parents: BTreeMap::new(),
            imported_message_keys: BTreeMap::new(),
            loaded_message_ids: HashSet::new(),
            continued_imported_messages: HashSet::new(),
            continuation_chunk: false,
        }
    }

    fn tool(&self, id: &str) -> Result<Option<tools::Tool>, StreamError> {
        if let Some((tool, _)) = self.tool_cache.get(id) {
            return Ok(Some(tool.clone()));
        }
        self.tools.get("tools", id).map_err(StreamError::Storage)
    }

    fn save_tool(&mut self, id: &str, tool: &tools::Tool) -> Result<(), StreamError> {
        const TOOL_HOT_CAPACITY: usize = 64;
        if tool.imported {
            self.imported_tools.insert(id.to_owned());
        } else {
            self.imported_tools.remove(id);
        }
        if tool.ended {
            self.tool_cache.remove(id);
            if let Some(pos) = self.tool_cache_order.iter().position(|entry| entry == id) {
                self.tool_cache_order.remove(pos);
            }
            return self
                .tools
                .put("tools", id, tool)
                .map_err(StreamError::Storage);
        }
        if !self.tool_cache.contains_key(id) {
            while self.tool_cache.len() >= TOOL_HOT_CAPACITY {
                let Some(oldest) = self.tool_cache_order.pop_front() else {
                    break;
                };
                if let Some((evicted, dirty)) = self.tool_cache.remove(&oldest)
                    && dirty
                {
                    self.tools
                        .put("tools", &oldest, &evicted)
                        .map_err(StreamError::Storage)?;
                }
            }
            self.tool_cache_order.push_back(id.to_owned());
        }
        self.tool_cache.insert(id.to_owned(), (tool.clone(), true));
        Ok(())
    }

    fn key(&self, parts: &[&str]) -> String {
        let scope = if self.replaying {
            self.replay_scope.as_deref().unwrap_or(&self.scope)
        } else {
            &self.scope
        };
        json!([scope, self.session, parts]).to_string()
    }

    fn reserve(&mut self, bytes: usize) -> Result<(), StreamError> {
        // Bound each source record. Lifetime tool/history bytes live in the
        // private spill store and are not in-flight transport pressure.
        let limit = if self.replaying {
            EVENT_BYTES
        } else {
            MAX_UPDATE_BYTES
        };
        if bytes > limit {
            return Err(StreamError::Capacity);
        }
        Ok(())
    }

    fn entry(&mut self, id: String, mut message: NormalizedMessage) -> SessionEvent {
        message.source_entry_id = Some(id.clone());
        let parent = if let Some(parent) = self.history_parents.get(&id) {
            parent.clone()
        } else {
            let parent = self.parent.replace(id.clone());
            self.history_parents.insert(id.clone(), parent.clone());
            parent
        };
        let entry = SessionEntry {
            meta: EntryMeta::new(Some(id), parent, None, crate::history::encode(&message)),
            kind: SessionEntryKind::Message(message),
        };
        SessionEvent::EntryAppended { entry }
    }

    /// Call only after the corresponding session/prompt was accepted.
    pub fn begin_prompt(
        &mut self,
        receipt: u64,
        prompt: &[schema::ContentBlock],
    ) -> Result<Vec<SessionEvent>, StreamError> {
        if receipt == 0 || receipt <= self.last_receipt {
            return Err(StreamError::ReceiptMismatch);
        }
        let prepared = self.prepare_prompt(prompt)?;
        Ok(self.commit_prompt(receipt, prepared))
    }

    fn prepare_content(
        &self,
        prompt: &[schema::ContentBlock],
    ) -> Result<PreparedPrompt, StreamError> {
        let raw = serde_json::to_value(prompt).map_err(|_| StreamError::InvalidContent)?;
        let bytes = raw.to_string().len();
        if bytes > MAX_PROMPT_BYTES {
            return Err(StreamError::Capacity);
        }
        let blocks = prompt
            .iter()
            .map(content::block)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PreparedPrompt { raw, blocks })
    }

    fn prepare_prompt(
        &self,
        prompt: &[schema::ContentBlock],
    ) -> Result<PreparedPrompt, StreamError> {
        if self.turn.is_some() {
            return Err(StreamError::Busy);
        }
        self.prepare_content(prompt)
    }

    fn prepare_steer(
        &self,
        prompt: &[schema::ContentBlock],
    ) -> Result<PreparedPrompt, StreamError> {
        if self.turn.is_none() {
            return Err(StreamError::NoActivePrompt);
        }
        self.prepare_content(prompt)
    }

    /// All fallible source conversion and capacity checks precede wire admission.
    fn commit_prompt(&mut self, receipt: u64, prepared: PreparedPrompt) -> Vec<SessionEvent> {
        debug_assert!(receipt > self.last_receipt && self.turn.is_none());
        let PreparedPrompt { raw, blocks } = prepared;
        let id = self.key(&["prompt", &receipt.to_string()]);
        let user_id = self.key(&[&id, "user"]);
        let mut message = NormalizedMessage::new(MessageRole::User, blocks, raw);
        message.producer_message_id = Some(user_id.clone());
        message.state = Some(ActivityState::Succeeded);
        let user = self.entry(user_id, message);
        self.turn = Some(Turn {
            receipt,
            in_flight: vec![receipt],
            id,
            messages: BTreeMap::new(),
            approx_bytes: BTreeMap::new(),
            evicted: Vec::new(),
            order: Vec::new(),
            flushed_order_prefix: 0,
            focus: None,
            focus_message_id: None,
            steered_focus_alias: None,
            segment: 0,
        });
        self.last_receipt = receipt;
        vec![user, SessionEvent::AgentStart, SessionEvent::TurnStart]
    }

    /// Record a steering prompt injected into the active turn. Finalizes
    /// already-completed pre-steer assistant segments so they precede the
    /// steered user entry in both the live stream and parent chain, while
    /// preserving a single producer-identified focused message so continuing
    /// chunks stay contiguous across the steer boundary.
    fn commit_steer(&mut self, receipt: u64, prepared: PreparedPrompt) -> Vec<SessionEvent> {
        debug_assert!(receipt > self.last_receipt && self.turn.is_some());
        let PreparedPrompt { raw, blocks } = prepared;
        let id = self.key(&["prompt", &receipt.to_string()]);
        let user_id = self.key(&[&id, "user"]);
        let mut message = NormalizedMessage::new(MessageRole::User, blocks, raw);
        message.producer_message_id = Some(user_id.clone());
        message.state = Some(ActivityState::Succeeded);
        let mut finalized = Vec::new();
        if let Some(turn) = self.turn.as_mut() {
            let keep_focus = turn
                .focus
                .clone()
                .zip(turn.focus_message_id.clone())
                .map(|(focused_key, message_id)| (message_id, focused_key));
            let mut remaining_order = Vec::new();
            for key in std::mem::take(&mut turn.order) {
                if Some(&key) == keep_focus.as_ref().map(|(_, focused_key)| focused_key) {
                    remaining_order.push(key);
                    continue;
                }
                let removed = turn.messages.remove(&key);
                let pre_steer = removed.or_else(|| self.tools.message(&key).ok().flatten());
                if let Some(mut msg) = pre_steer {
                    turn.approx_bytes.remove(&key);
                    msg.state = Some(ActivityState::Succeeded);
                    finalized.push((key, msg));
                } else {
                    remaining_order.push(key);
                }
            }
            turn.order = remaining_order;
            turn.flushed_order_prefix = 0;
            turn.segment = turn.segment.saturating_add(1);
            if let Some((message_id, focused_key)) = keep_focus {
                turn.focus = Some(focused_key.clone());
                turn.focus_message_id = Some(message_id.clone());
                turn.steered_focus_alias = Some((message_id, focused_key));
            } else {
                turn.focus = None;
                turn.focus_message_id = None;
                turn.steered_focus_alias = None;
            }
            turn.receipt = receipt;
            turn.in_flight.push(receipt);
        }
        let mut events = Vec::with_capacity(finalized.len() * 2 + 1);
        for (key, msg) in finalized {
            events.push(SessionEvent::MessageEnd {
                message: msg.clone(),
            });
            events.push(self.entry(key, msg));
        }
        let user = self.entry(user_id, message);
        events.push(user);
        self.last_receipt = receipt;
        events
    }

    /// Remove a finished prompt receipt from the active turn. Returns `Ok(false)`
    /// when another steered prompt is still in flight (so the turn must not settle),
    /// or `Ok(true)` when this is the final prompt of the turn.
    fn retire_in_flight(&mut self, receipt: u64) -> Result<bool, StreamError> {
        let turn = self.turn.as_mut().ok_or(StreamError::NoActivePrompt)?;
        let Some(pos) = turn.in_flight.iter().position(|&id| id == receipt) else {
            return Err(StreamError::ReceiptMismatch);
        };
        if turn.in_flight.len() > 1 {
            turn.in_flight.remove(pos);
            turn.receipt = *turn.in_flight.last().expect("remaining in-flight prompt");
            return Ok(false);
        }
        Ok(true)
    }

    pub fn notification(
        &mut self,
        notification: &SessionNotification,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let mapped = matches!(
            &notification.update,
            schema::SessionUpdate::AgentMessageChunk(_)
                | schema::SessionUpdate::AgentThoughtChunk(_)
                | schema::SessionUpdate::ToolCall(_)
                | schema::SessionUpdate::ToolCallUpdate(_)
                | schema::SessionUpdate::Plan(_)
        );
        let raw_bytes = if mapped {
            serde_json::to_vec(notification)
                .map_err(|_| StreamError::InvalidContent)?
                .len()
        } else {
            0
        };
        self.notification_with_bytes(notification, raw_bytes)
    }

    pub(crate) fn notification_with_bytes(
        &mut self,
        notification: &SessionNotification,
        raw_bytes: usize,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        if notification.session_id != self.session {
            return Err(StreamError::ForeignSession);
        }
        if !self.replaying && self.is_imported_continuation(&notification.update)? {
            return self.imported_continuation(notification);
        }
        // Usage is an absolute session observation, including between turns.
        // It replaces prior evidence and spends no retained transcript budget.
        if let schema::SessionUpdate::UsageUpdate(update) = &notification.update {
            self.usage_sequence = self.usage_sequence.saturating_add(1);
            let mut usage = UsageSnapshot::default();
            usage.observation = Some(UsageObservation::new(
                self.key(&["usage"]),
                self.usage_sequence,
            ));
            usage.counters_available = Some(false);
            usage.context_tokens = Some(update.used);
            usage.context_window = Some(update.size);
            usage.raw = serde_json::to_value(update).map_err(|_| StreamError::InvalidContent)?;
            return Ok(vec![SessionEvent::UsageUpdated(usage)]);
        }
        let mapped = matches!(
            &notification.update,
            schema::SessionUpdate::AgentMessageChunk(_)
                | schema::SessionUpdate::AgentThoughtChunk(_)
                | schema::SessionUpdate::ToolCall(_)
                | schema::SessionUpdate::ToolCallUpdate(_)
                | schema::SessionUpdate::Plan(_)
        );
        if !mapped {
            return Ok(Vec::new());
        }
        self.reserve(raw_bytes)?;
        let mut prefix_events = Vec::new();
        if !self.replaying
            && matches!(
                &notification.update,
                schema::SessionUpdate::ToolCall(_) | schema::SessionUpdate::ToolCallUpdate(_)
            )
            && self.should_flush_before_tool(&notification.update)?
        {
            prefix_events = self.flush_pending_before_tool()?;
            if let Some(turn) = &mut self.turn {
                // A tool boundary always starts a new assistant segment, even when
                // the producer reused its messageId for text on both sides.
                turn.segment = turn.segment.saturating_add(1);
                turn.focus = None;
                turn.focus_message_id = None;
                turn.steered_focus_alias = None;
            }
        }
        let mut events = match &notification.update {
            schema::SessionUpdate::AgentMessageChunk(chunk) => self.chunk(chunk, false),
            schema::SessionUpdate::AgentThoughtChunk(chunk) => self.chunk(chunk, true),
            schema::SessionUpdate::ToolCall(call) => self.tool_call(call.clone()),
            schema::SessionUpdate::ToolCallUpdate(update) => self.tool_update(update),
            schema::SessionUpdate::Plan(plan) => {
                let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
                let steps = plan
                    .entries
                    .iter()
                    .map(|entry| {
                        let status = match entry.status {
                            PlanEntryStatus::Pending => PlanStepStatus::Pending,
                            PlanEntryStatus::InProgress => PlanStepStatus::Running,
                            PlanEntryStatus::Completed => PlanStepStatus::Completed,
                            _ => PlanStepStatus::Pending,
                        };
                        PlanStep::new(entry.content.clone(), status)
                    })
                    .collect();
                Ok(vec![SessionEvent::PlanUpdated(SessionPlan::new(
                    turn.id.clone(),
                    None,
                    steps,
                    serde_json::to_value(plan).map_err(|_| StreamError::InvalidContent)?,
                ))])
            }
            _ => Ok(Vec::new()),
        }?;
        if prefix_events.is_empty() {
            return Ok(events);
        }
        prefix_events.append(&mut events);
        Ok(prefix_events)
    }

    fn should_flush_before_tool(
        &self,
        update: &schema::SessionUpdate,
    ) -> Result<bool, StreamError> {
        if self.turn.is_none() {
            return Ok(false);
        }
        match update {
            schema::SessionUpdate::ToolCall(call) => {
                let source_id = call.tool_call_id.to_string();
                if source_id.trim().is_empty() {
                    return Ok(false);
                }
                if let Some(previous) = self.tool(&source_id)? {
                    let current_turn_id = self.turn.as_ref().map(|turn| turn.id.as_str());
                    let reused_across_turns = previous.ended
                        && current_turn_id.is_some_and(|turn_id| {
                            !turn_id.is_empty() && previous.turn_id != turn_id
                        });
                    if !reused_across_turns && (previous.ended || previous.call == *call) {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            schema::SessionUpdate::ToolCallUpdate(update) => {
                let id = update.tool_call_id.to_string();
                let Some(previous) = self.tool(&id)? else {
                    return Ok(false);
                };
                if previous.ended {
                    return Ok(false);
                }
                let mut call = previous.call.clone();
                call.update(update.fields.clone());
                let output_chunk = update.meta.as_ref().is_some_and(|meta| {
                    meta.contains_key("terminal_output_delta")
                        || meta.contains_key("terminal_output")
                });
                Ok(call != previous.call || output_chunk)
            }
            _ => Ok(false),
        }
    }

    fn flush_pending_before_tool(&mut self) -> Result<Vec<SessionEvent>, StreamError> {
        let keys = {
            let Some(turn) = self.turn.as_ref() else {
                return Ok(Vec::new());
            };
            if turn.flushed_order_prefix >= turn.order.len() {
                return Ok(Vec::new());
            }
            turn.order[turn.flushed_order_prefix..].to_vec()
        };
        let mut pending = Vec::with_capacity(keys.len());
        for key in keys {
            let message = if let Some(message) =
                self.turn.as_ref().and_then(|turn| turn.messages.get(&key))
            {
                Some(message.clone())
            } else {
                self.tools.message(&key).map_err(StreamError::Storage)?
            };
            if let Some(mut message) = message {
                // Provisional pre-tool anchors preserve chronological order
                // without manufacturing a settled outcome before PromptFinished.
                message.state = None;
                pending.push((key, message));
            }
        }
        if let Some(turn) = self.turn.as_mut() {
            turn.flushed_order_prefix = turn.order.len();
        }
        let mut events = Vec::with_capacity(pending.len());
        for (key, message) in pending {
            events.push(self.entry(key, message));
        }
        Ok(events)
    }

    fn chunk(
        &mut self,
        chunk: &ContentChunk,
        thinking: bool,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let turn_id = self
            .turn
            .as_ref()
            .ok_or(StreamError::NoActivePrompt)?
            .id
            .clone();
        let segment = self
            .turn
            .as_ref()
            .ok_or(StreamError::NoActivePrompt)?
            .segment;
        let segment_text = segment.to_string();
        let key = if let Some(id) = &chunk.message_id {
            let id = id.to_string();
            let resumed = if self.replaying && self.continuation_chunk {
                self.imported_message_keys.get(&id).cloned()
            } else if !self.replaying {
                self.turn.as_ref().and_then(|turn| {
                    let (alias_id, alias_key) = turn.steered_focus_alias.as_ref()?;
                    (alias_id == &id && turn.focus.as_deref() == Some(alias_key.as_str()))
                        .then(|| alias_key.clone())
                })
            } else {
                None
            };
            let key =
                resumed.unwrap_or_else(|| self.key(&[&turn_id, "message", &segment_text, &id]));
            if self.replaying {
                self.imported_message_keys.insert(id, key.clone());
            }
            key
        } else {
            self.key(&[&turn_id, "segment", &segment_text])
        };
        let normalized = content::block(&chunk.content)?;
        // Only a small hot set of accumulators stays in RAM. A producer can
        // return to an older message without losing its exact accumulated text.
        let turn = self.turn.as_mut().ok_or(StreamError::NoActivePrompt)?;
        if !turn.messages.contains_key(&key) && turn.messages.len() >= 16 {
            let oldest = turn
                .messages
                .keys()
                .next()
                .cloned()
                .ok_or(StreamError::InvalidContent)?;
            let message = turn
                .messages
                .get(&oldest)
                .ok_or(StreamError::InvalidContent)?;
            self.tools
                .put_message(&oldest, message)
                .map_err(StreamError::Storage)?;
            if self.replaying {
                turn.evicted.push((oldest.clone(), message.clone()));
            }
            turn.messages.remove(&oldest);
            turn.approx_bytes.remove(&oldest);
        }
        if !turn.messages.contains_key(&key)
            && let Some(message) = self.tools.message(&key).map_err(StreamError::Storage)?
        {
            let initial_bytes = serde_json::to_vec(&crate::history::encode(&message))
                .map_err(|_| StreamError::InvalidContent)?
                .len();
            turn.approx_bytes.insert(key.clone(), initial_bytes);
            turn.messages.insert(key.clone(), message);
            if !turn.order.iter().any(|known| known == &key) {
                turn.order.push(key.clone());
            }
        }
        if !turn.messages.contains_key(&key) {
            let mut message = NormalizedMessage::new(
                MessageRole::Assistant,
                Vec::new(),
                json!({
                    "protocol": "acp",
                    "messageId": chunk.message_id,
                    "replayed": self.replaying,
                    "chunkCount": 0_u64,
                }),
            );
            message.producer_message_id = Some(key.clone());
            // ACP content chunks do not report per-message lifecycle. The
            // prompt response settles these messages; tool status cannot.
            turn.approx_bytes.insert(key.clone(), 256);
            turn.messages.insert(key.clone(), message);
            turn.order.push(key.clone());
        }
        let mut events = Vec::new();
        let message = turn
            .messages
            .get_mut(&key)
            .ok_or(StreamError::InvalidContent)?;
        if self.replaying {
            let raw = message.raw.value_mut();
            raw["replayed"] = json!(true);
            let count = raw["chunkCount"].as_u64().unwrap_or(0).saturating_add(1);
            raw["chunkCount"] = json!(count);
        }
        if turn.focus.as_ref() != Some(&key) {
            events.push(SessionEvent::MessageStart {
                message: message.clone(),
            });
            turn.focus = Some(key.clone());
            turn.focus_message_id = chunk.message_id.as_ref().map(ToString::to_string);
            turn.steered_focus_alias = None;
        }
        let approx_delta = match &normalized {
            ContentBlock::Text(text) | ContentBlock::Thinking(text) => text
                .bytes()
                .map(|byte| {
                    if byte < 0x20 || byte == b'"' || byte == b'\\' {
                        6
                    } else {
                        1
                    }
                })
                .sum::<usize>()
                .saturating_add(32),
            _ => serde_json::to_vec(&normalized)
                .map_err(|_| StreamError::InvalidContent)?
                .len()
                .saturating_add(32),
        };
        if let ContentBlock::Text(text) = normalized {
            let append = matches!(
                (message.blocks.last(), thinking),
                (Some(ContentBlock::Text(_)), false) | (Some(ContentBlock::Thinking(_)), true)
            );
            if !append {
                message.blocks.push(if thinking {
                    ContentBlock::Thinking(String::new())
                } else {
                    ContentBlock::Text(String::new())
                });
            }
            let index = message.blocks.len() - 1;
            match &mut message.blocks[index] {
                ContentBlock::Text(value) | ContentBlock::Thinking(value) => value.push_str(&text),
                _ => return Err(StreamError::InvalidContent),
            }
            events.push(SessionEvent::MessageUpdate {
                delta: if thinking {
                    MessageDelta::Thinking { index, delta: text }
                } else {
                    MessageDelta::Text { index, delta: text }
                },
            });
        } else {
            message.blocks.push(normalized);
            events.push(SessionEvent::MessageStart {
                message: message.clone(),
            });
        }
        // Per-message safety is distinct from lifetime conversation history.
        // Only run exact full-message JSON encoding when approaching the byte cap.
        let approx = turn.approx_bytes.entry(key).or_insert(256);
        *approx = approx.saturating_add(approx_delta);
        if *approx > EVENT_BYTES * 3 / 4 {
            let exact = serde_json::to_vec(&crate::history::encode(message))
                .map_err(|_| StreamError::InvalidContent)?
                .len();
            *approx = exact;
            if exact > EVENT_BYTES {
                return Err(StreamError::Capacity);
            }
        }
        Ok(events)
    }

    pub fn finish_prompt(
        &mut self,
        receipt: u64,
        result: &Result<PromptResponse, String>,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        if !self.retire_in_flight(receipt)? {
            return Ok(Vec::new());
        }
        let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
        if turn.receipt != receipt {
            return Err(StreamError::ReceiptMismatch);
        }
        // Resolve cold records before consuming the turn. A failed disk read
        // must leave its receipt and producer identities available to refusal.
        let mut messages = Vec::with_capacity(turn.order.len());
        for key in &turn.order {
            let message = match turn.messages.get(key) {
                Some(message) => message.clone(),
                None => self
                    .tools
                    .message(key)
                    .map_err(StreamError::Storage)?
                    .ok_or(StreamError::InvalidContent)?,
            };
            messages.push((key.clone(), message));
        }
        let (state, stop, error) = match result {
            Ok(response) => (
                if response.stop_reason == StopReason::Cancelled {
                    ActivityState::Cancelled
                } else {
                    ActivityState::Succeeded
                },
                if response.stop_reason == StopReason::Cancelled {
                    Some("aborted".into())
                } else {
                    serde_json::to_value(response.stop_reason)
                        .map_err(|_| StreamError::InvalidContent)?
                        .as_str()
                        .map(str::to_owned)
                },
                None,
            ),
            Err(error) => (
                ActivityState::Failed,
                Some("error".into()),
                Some(error.clone()),
            ),
        };
        if error.is_some() && messages.is_empty() {
            let key = self.key(&[&turn.id, "failure"]);
            let mut message =
                NormalizedMessage::new(MessageRole::Assistant, Vec::new(), Value::Null);
            message.producer_message_id = Some(key.clone());
            messages.push((key, message));
        }
        self.turn = None;
        Ok(self.terminal_messages(receipt, messages, state, stop, error, result.as_ref().ok()))
    }

    fn start_completion(
        &mut self,
        source: &Event,
        refusal: Option<StreamError>,
    ) -> Result<PromptCompletion, StreamError> {
        let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
        let (receipt, result) = match &source {
            Event::PromptFinished { id, result } if refusal.is_none() => (*id, result.clone()),
            _ => (
                turn.receipt,
                Err(format!(
                    "ACP stream projection refused: {}",
                    refusal.as_ref().ok_or(StreamError::InvalidContent)?
                )),
            ),
        };
        if turn.receipt != receipt {
            return Err(StreamError::ReceiptMismatch);
        }
        let (state, stop, error) = match &result {
            Ok(response) if response.stop_reason == StopReason::Cancelled => {
                (ActivityState::Cancelled, Some("aborted".into()), None)
            }
            Ok(response) => (
                ActivityState::Succeeded,
                serde_json::to_value(response.stop_reason)
                    .map_err(|_| StreamError::InvalidContent)?
                    .as_str()
                    .map(str::to_owned),
                None,
            ),
            Err(detail) => (
                ActivityState::Failed,
                Some("error".into()),
                Some(detail.clone()),
            ),
        };
        if error.is_some() && turn.order.is_empty() {
            let key = self.key(&[&turn.id, "failure"]);
            let mut message =
                NormalizedMessage::new(MessageRole::Assistant, Vec::new(), Value::Null);
            message.producer_message_id = Some(key.clone());
            let turn = self.turn.as_mut().ok_or(StreamError::NoActivePrompt)?;
            turn.order.push(key.clone());
            turn.messages.insert(key, message);
        }
        Ok(PromptCompletion {
            receipt,
            next: 0,
            state,
            stop,
            error,
            source_result: serde_json::to_value(result.as_ref().ok())
                .map_err(|_| StreamError::InvalidContent)?,
            lifecycle_emitted: false,
            fallback: false,
            refusal,
            source: None,
        })
    }

    fn completion_step(
        &mut self,
        completion: &mut PromptCompletion,
    ) -> Result<(Vec<SessionEvent>, bool), StreamError> {
        if completion.lifecycle_emitted {
            return Ok((Vec::new(), true));
        }
        let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
        if turn.receipt != completion.receipt {
            return Err(StreamError::ReceiptMismatch);
        }
        if let Some(key) = turn.order.get(completion.next).cloned() {
            let mut message = if let Some(message) = turn.messages.get(&key) {
                message.clone()
            } else {
                match self.tools.message(&key) {
                    Ok(Some(message)) => message,
                    _ if completion.fallback => {
                        // Only this unavailable producer gets an empty terminal
                        // marker. An unrelated cold fault must not erase other
                        // readable messages while retiring their previews.
                        let mut message =
                            NormalizedMessage::new(MessageRole::Assistant, Vec::new(), Value::Null);
                        message.producer_message_id = Some(key.clone());
                        message.terminal_body_unavailable = true;
                        message
                    }
                    Ok(None) => return Err(StreamError::InvalidContent),
                    Err(detail) => return Err(StreamError::Storage(detail)),
                }
            };
            settle_message(
                &mut message,
                completion.state,
                completion.stop.as_deref(),
                completion.error.as_deref(),
                completion.next + 1 == turn.order.len(),
            );
            let events = vec![
                SessionEvent::MessageEnd {
                    message: message.clone(),
                },
                self.entry(key, message),
            ];
            completion.next += 1;
            return Ok((events, false));
        }
        self.turn = None;
        completion.lifecycle_emitted = true;
        Ok((
            vec![
                SessionEvent::TurnEnd {
                    raw: json!({"promptReceipt":completion.receipt,"stopReason":completion.stop,"sourceResult":completion.source_result}),
                },
                SessionEvent::AgentEnd { will_retry: false },
                SessionEvent::AgentSettled,
            ],
            false,
        ))
    }

    /// Refusal must remain terminal even if the cold store itself is broken.
    /// Missing cold content is not invented; exact producer IDs still retire
    /// every preview and one failed message records the unavailable evidence.
    #[cfg(test)]
    fn refuse_prompt(&mut self, detail: String) -> Vec<SessionEvent> {
        let Some(turn) = self.turn.as_ref() else {
            return Vec::new();
        };
        let receipt = turn.receipt;
        if let Ok(events) = self.finish_prompt(receipt, &Err(detail.clone())) {
            return events;
        }
        let Some(mut turn) = self.turn.take() else {
            return Vec::new();
        };
        let mut messages = Vec::with_capacity(turn.order.len());
        for key in turn.order {
            let message = turn.messages.remove(&key).unwrap_or_else(|| {
                let mut message =
                    NormalizedMessage::new(MessageRole::Assistant, Vec::new(), Value::Null);
                message.producer_message_id = Some(key.clone());
                message.terminal_body_unavailable = true;
                message
            });
            messages.push((key, message));
        }
        self.terminal_messages(
            receipt,
            messages,
            ActivityState::Failed,
            Some("error".into()),
            Some(detail),
            None,
        )
    }

    fn terminal_messages(
        &mut self,
        receipt: u64,
        messages: Vec<(String, NormalizedMessage)>,
        state: ActivityState,
        stop: Option<String>,
        error: Option<String>,
        source_result: Option<&PromptResponse>,
    ) -> Vec<SessionEvent> {
        let mut events = Vec::new();
        let count = messages.len();
        for (index, (key, mut message)) in messages.into_iter().enumerate() {
            settle_message(
                &mut message,
                state,
                stop.as_deref(),
                error.as_deref(),
                index + 1 == count,
            );
            events.push(SessionEvent::MessageEnd {
                message: message.clone(),
            });
            events.push(self.entry(key, message));
        }
        events.extend([
            SessionEvent::TurnEnd {
                raw: json!({"promptReceipt":receipt,"stopReason":stop,"sourceResult":source_result}),
            },
            SessionEvent::AgentEnd { will_retry: false },
            SessionEvent::AgentSettled,
        ]);
        events
    }
}

/// ACP live updates and a separately bounded authoritative load-history batch.
/// Loading never creates a local prompt receipt or replays an accepted input.
pub struct AcpStream {
    connection: AcpConnection,
    projection: StreamProjection,
    permission_tools: VecDeque<(String, String)>,
    pending: VecDeque<StreamEvent>,
    // One connection snapshot at a time. Incremental consumers may stop under
    // output pressure without dropping later control/terminal evidence.
    sources: VecDeque<Event>,
    source_bytes: VecDeque<usize>,
    batch_open: bool,
    wake: Option<EventWake>,
    poisoned: bool,
    completion: Option<PromptCompletion>,
    history: HistoryBatch,
}

impl AcpStream {
    pub fn connect(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
    ) -> Result<Self, StreamError> {
        Self::connect_with(config, options, scope, AcpConnection::connect)
    }

    pub fn connect_on(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
        runtime: &Handle,
    ) -> Result<Self, StreamError> {
        Self::connect_with(config, options, scope, |config, options| {
            AcpConnection::connect_on(config, options, runtime)
        })
    }

    pub(crate) fn connect_classified(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
    ) -> Result<Self, (StreamError, StartupFailureKind)> {
        Self::connect_with_classified(config, options, scope, |config, options| {
            AcpConnection::connect_on_classified(
                config,
                options,
                crate::connection::standalone_runtime(),
            )
        })
    }

    pub(crate) fn connect_on_classified(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
        runtime: &Handle,
    ) -> Result<Self, (StreamError, StartupFailureKind)> {
        Self::connect_with_classified(config, options, scope, |config, options| {
            AcpConnection::connect_on_classified(config, options, runtime)
        })
    }

    fn connect_with(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
        open: impl FnOnce(AcpAgentConfig, SessionOptions) -> Result<AcpConnection, ConnectionError>,
    ) -> Result<Self, StreamError> {
        Self::connect_with_classified(config, options, scope, |config, options| {
            open(config, options).map_err(|error| (error, StartupFailureKind::Transport))
        })
        .map_err(|(error, _)| error)
    }

    fn connect_with_classified(
        config: AcpAgentConfig,
        options: SessionOptions,
        scope: String,
        open: impl FnOnce(
            AcpAgentConfig,
            SessionOptions,
        ) -> Result<AcpConnection, (ConnectionError, StartupFailureKind)>,
    ) -> Result<Self, (StreamError, StartupFailureKind)> {
        use sha2::{Digest, Sha256};
        let history_scope = options.history_scope.clone().unwrap_or_else(|| {
            format!(
                "acp-history:{}",
                Sha256::digest(
                    serde_json::to_vec(&(&config, &options.workspace))
                        .expect("ACP history scope serialization")
                )
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
            )
        });
        let connection = open(config, options)
            .map_err(|(error, kind)| (StreamError::Connection(error), kind))?;
        let mut projection = StreamProjection::new(connection.session_id().clone(), scope);
        let (history, replay_events) = projection
            .replay(connection.take_startup_history(), history_scope)
            .map_err(|error| (error, StartupFailureKind::ResumeFailed))?;
        Ok(Self {
            connection,
            projection,
            permission_tools: VecDeque::new(),
            pending: replay_events.into(),
            sources: VecDeque::new(),
            source_bytes: VecDeque::new(),
            batch_open: false,
            wake: None,
            poisoned: false,
            completion: None,
            history,
        })
    }

    pub(crate) fn supports_load_session(&self) -> bool {
        self.connection
            .initialized()
            .agent_capabilities
            .load_session
    }

    pub(crate) fn supports_resume_session(&self) -> bool {
        self.connection
            .initialized()
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some()
    }

    pub(crate) fn resumed_without_replay(&self) -> bool {
        self.connection.resumed_without_replay()
    }

    pub(crate) fn adopted_live_process(&self) -> bool {
        self.connection.adopted_live_process()
    }

    pub fn session_id(&self) -> &SessionId {
        self.connection.session_id()
    }

    pub fn protocol_version(&self) -> agent_client_protocol::schema::ProtocolVersion {
        self.connection.protocol_version()
    }

    pub(crate) fn subagents_tracker(
        &self,
    ) -> &std::sync::Arc<std::sync::Mutex<crate::v2::subagents::V2SubagentTracker>> {
        self.connection.subagents_tracker()
    }

    pub(crate) fn take_history(&mut self) -> HistoryBatch {
        std::mem::replace(&mut self.history, replay::empty_history())
    }

    pub fn physical_exit(&self) -> Option<Option<i32>> {
        self.connection.physical_exit()
    }

    pub fn backpressure_exceeded(&self) -> bool {
        self.connection.backpressure_exceeded()
    }

    /// Configuration changes retire occupancy without inventing attribution.
    /// Preserve the same source and advance its ordering so old history cannot
    /// restore the retired context before a fresh usage observation arrives.
    pub(crate) fn invalidate_usage(&mut self) -> SessionEvent {
        self.projection.usage_sequence = self.projection.usage_sequence.saturating_add(1);
        let mut usage = UsageSnapshot::default();
        usage.observation = Some(UsageObservation::new(
            self.projection.key(&["usage"]),
            self.projection.usage_sequence,
        ));
        usage.counters_available = Some(false);
        SessionEvent::UsageUpdated(usage)
    }

    pub(crate) fn input_policy(&self) -> PromptInputPolicy {
        self.connection.input_policy()
    }

    pub fn prompt(&mut self, content: Vec<schema::ContentBlock>) -> Result<u64, StreamError> {
        self.prompt_with_original(content.clone(), content)
    }

    pub(crate) fn prompt_with_original(
        &mut self,
        wire: Vec<schema::ContentBlock>,
        original: Vec<schema::ContentBlock>,
    ) -> Result<u64, StreamError> {
        let id = self.prompt_without_wake(wire, original)?;
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(id)
    }

    /// Runtime queue dispatch holds its authorization mutex across this bounded
    /// commitment. Wake only after that mutex is released, never reentrantly.
    pub(crate) fn prompt_without_wake(
        &mut self,
        wire: Vec<schema::ContentBlock>,
        original: Vec<schema::ContentBlock>,
    ) -> Result<u64, StreamError> {
        if self.poisoned {
            return Err(StreamError::Connection(ConnectionError::Closed));
        }
        let prepared = self.projection.prepare_prompt(&original)?;
        let id = self.connection.prompt(wire)?;
        self.pending.extend(
            self.projection
                .commit_prompt(id, prepared)
                .into_iter()
                .map(StreamEvent::Session),
        );
        Ok(id)
    }

    pub(crate) fn steer_prompt_with_original(
        &mut self,
        wire: Vec<schema::ContentBlock>,
        original: Vec<schema::ContentBlock>,
    ) -> Result<u64, StreamError> {
        let id = self.steer_prompt_without_wake(wire, original)?;
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(id)
    }

    pub(crate) fn steer_prompt_without_wake(
        &mut self,
        wire: Vec<schema::ContentBlock>,
        original: Vec<schema::ContentBlock>,
    ) -> Result<u64, StreamError> {
        if self.poisoned {
            return Err(StreamError::Connection(ConnectionError::Closed));
        }
        let prepared = self.projection.prepare_steer(&original)?;
        let id = self.connection.steer_prompt(wire)?;
        self.pending.extend(
            self.projection
                .commit_steer(id, prepared)
                .into_iter()
                .map(StreamEvent::Session),
        );
        Ok(id)
    }

    pub(crate) fn producers_joined(&self) -> bool {
        self.connection.producers_joined()
    }

    pub fn set_event_ready_wake(&mut self, wake: Option<EventWake>) {
        self.wake = wake.clone();
        self.connection.set_event_ready_wake(wake.clone());
        if self.batch_pending()
            && let Some(wake) = wake
        {
            wake();
        }
    }
    pub(crate) fn set_config_option(
        &self,
        config_id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<u64, ConnectionError> {
        self.connection.set_config_option(config_id, value)
    }
    pub(crate) fn set_mode(&self, mode: SessionModeId) -> Result<u64, ConnectionError> {
        self.connection.set_mode(mode)
    }
    pub(crate) fn set_auto_approve(&self, enabled: bool) -> Result<(), ConnectionError> {
        self.connection.set_auto_approve(enabled)
    }
    pub(crate) fn decide_permission(
        &self,
        request: String,
        decision: PermissionDecision,
    ) -> Result<u64, ConnectionError> {
        self.connection.decide_permission(request, decision)
    }
    pub fn cancel(&self) -> Result<(), ConnectionError> {
        self.connection.cancel()
    }
    pub fn shutdown(&mut self, timeout: Duration) -> Result<(), ConnectionError> {
        self.connection.shutdown(timeout)
    }

    pub(crate) fn begin_batch(&mut self) {
        if !self.batch_open {
            for (event, bytes) in self.connection.poll_with_bytes() {
                self.sources.push_back(event);
                self.source_bytes.push_back(bytes);
            }
            self.batch_open = true;
        }
    }

    pub(crate) fn batch_pending(&self) -> bool {
        !self.pending.is_empty() || self.completion.is_some() || !self.sources.is_empty()
    }

    // Keep only bounded identity hints until a real update arrives. A permission
    // request alone does not prove execution, and must never replace a known call.
    fn remember_permission_tool(&mut self, id: &str, title: Option<&str>) {
        if self.projection.turn.is_none() || id.trim().is_empty() {
            return;
        }
        self.permission_tools.retain(|(key, _)| key != id);
        if self.permission_tools.len() == crate::permissions::CAPACITY {
            self.permission_tools.pop_front();
        }
        let title = title
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Tool action · {id}"));
        self.permission_tools.push_back((id.to_owned(), title));
    }

    fn live_update(
        &mut self,
        update: &SessionNotification,
        bytes: usize,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let result = if bytes > 0 {
            self.projection.notification_with_bytes(update, bytes)
        } else {
            self.projection.notification(update)
        };
        let schema::SessionUpdate::ToolCallUpdate(patch) = &update.update else {
            return result;
        };
        if !matches!(result, Err(StreamError::OrphanTool)) || self.projection.turn.is_none() {
            return result;
        }
        // The SDK accepts a v1 patch as a full call when it carries a title.
        // Never infer identity from a terminal ID or another tool's output.
        let id = patch.tool_call_id.0.as_ref();
        if id.trim().is_empty() {
            return result;
        }
        let mut patch = patch.clone();
        if patch
            .fields
            .title
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        {
            let Some((_, title)) = self.permission_tools.iter().find(|(key, _)| key == id) else {
                return result;
            };
            patch.fields.title = Some(title.clone());
        }
        let call = schema::ToolCall::try_from(patch).map_err(|_| StreamError::InvalidContent)?;
        self.projection.notification(&SessionNotification::new(
            update.session_id.clone(),
            schema::SessionUpdate::ToolCall(call),
        ))
    }

    /// Never starts another source snapshot. A terminal/configuration event
    /// later in this snapshot must be consumed before automatic dispatch.
    pub(crate) fn next_in_batch(&mut self) -> Option<StreamEvent> {
        if let Some(event) = self.pending.pop_front() {
            return Some(event);
        }
        loop {
            if let Some(mut completion) = self.completion.take() {
                let step = self.projection.completion_step(&mut completion);
                let (events, done) = match step {
                    Ok(step) => step,
                    Err(error) => {
                        completion.state = ActivityState::Failed;
                        completion.stop = Some("error".into());
                        completion.error = Some(format!("ACP stream projection refused: {error}"));
                        completion.fallback = true;
                        completion.refusal.get_or_insert(error);
                        // The fallback uses retained IDs/hot records only.
                        match self.projection.completion_step(&mut completion) {
                            Ok(step) => step,
                            Err(error) => {
                                self.pending.push_back(StreamEvent::Refused(error));
                                self.poisoned = true;
                                let _ = self.connection.shutdown(Duration::ZERO);
                                if let Some(source) = completion.source {
                                    self.pending.push_back(StreamEvent::Source(source));
                                }
                                return self.pending.pop_front();
                            }
                        }
                    }
                };
                self.pending
                    .extend(events.into_iter().map(StreamEvent::Session));
                if done {
                    self.permission_tools.clear();
                    if let Some(error) = completion.refusal {
                        self.pending.push_back(StreamEvent::Refused(error));
                        self.poisoned = true;
                        let _ = self.connection.shutdown(Duration::ZERO);
                    }
                    if let Some(source) = completion.source {
                        self.pending.push_back(StreamEvent::Source(source));
                    }
                } else {
                    self.completion = Some(completion);
                }
                return self.pending.pop_front();
            }
            let Some(event) = self.sources.pop_front() else {
                break;
            };
            let bytes = self.source_bytes.pop_front().unwrap_or(0);
            if self.poisoned {
                return Some(StreamEvent::Source(event));
            }
            if let Event::PromptFinished { id, .. } = &event
                && self.projection.turn.is_some()
            {
                match self.projection.retire_in_flight(*id) {
                    Ok(false) => {
                        return Some(StreamEvent::Source(event));
                    }
                    Ok(true) => match self.projection.start_completion(&event, None) {
                        Ok(mut completion) => {
                            completion.source = Some(event);
                            self.completion = Some(completion);
                            continue;
                        }
                        Err(error) => {
                            self.pending.push_back(StreamEvent::Refused(error));
                            self.poisoned = true;
                            let _ = self.connection.shutdown(Duration::ZERO);
                            self.pending.push_back(StreamEvent::Source(event));
                            return self.pending.pop_front();
                        }
                    },
                    Err(error) => {
                        self.pending.push_back(StreamEvent::Refused(error));
                        self.poisoned = true;
                        let _ = self.connection.shutdown(Duration::ZERO);
                        self.pending.push_back(StreamEvent::Source(event));
                        return self.pending.pop_front();
                    }
                }
            }
            let provenance = match &event {
                Event::Update(update) => self.projection.is_imported_continuation(&update.update),
                _ => Ok(false),
            };
            let imported = provenance.as_ref().copied().unwrap_or(false);
            let mapped = provenance.and_then(|_| match &event {
                Event::Update(update) => self.live_update(update, bytes),
                Event::PermissionRequested(request) => {
                    self.remember_permission_tool(&request.tool, Some(&request.title));
                    Ok(Vec::new())
                }
                Event::AutoApprovedTool { id, title } => {
                    self.remember_permission_tool(id, title.as_deref());
                    Ok(Vec::new())
                }
                Event::PromptFinished { id, result } => self.projection.finish_prompt(*id, result),
                _ => Ok(Vec::new()),
            });
            match mapped {
                Ok(events) => self
                    .pending
                    .extend(events.into_iter().map(|event| match event {
                        SessionEvent::EntryAppended { entry } if imported => {
                            StreamEvent::ImportedHistoryEntry(Box::new(entry))
                        }
                        event => StreamEvent::Session(event),
                    })),
                Err(error)
                    if matches!(&event, Event::Update(_))
                        && matches!(
                            error,
                            StreamError::NoActivePrompt
                                | StreamError::LateEndedToolUpdate
                                | StreamError::OrphanTool
                        ) =>
                {
                    self.pending.push_back(StreamEvent::Ignored(error));
                }
                Err(error) => {
                    if self.projection.turn.is_some()
                        && let Ok(mut completion) = self
                            .projection
                            .start_completion(&event, Some(error.clone()))
                    {
                        completion.source = Some(event);
                        self.completion = Some(completion);
                        continue;
                    }
                    self.pending.push_back(StreamEvent::Refused(error));
                    self.poisoned = true;
                    let _ = self.connection.shutdown(Duration::ZERO);
                }
            }
            self.pending.push_back(StreamEvent::Source(event));
            if let Some(event) = self.pending.pop_front() {
                return Some(event);
            }
        }
        self.batch_open = false;
        None
    }

    pub fn poll(&mut self) -> Vec<StreamEvent> {
        self.begin_batch();
        std::iter::from_fn(|| self.next_in_batch()).collect()
    }
}

#[cfg(test)]
mod steer_tests {
    use super::*;

    fn notification(update: Value) -> SessionNotification {
        serde_json::from_value(json!({
            "sessionId": "native",
            "update": update,
        }))
        .expect("valid notification")
    }

    fn text_chunk(message_id: Option<&str>, text: &str) -> SessionNotification {
        let mut update = json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": text },
        });
        if let Some(id) = message_id {
            update["messageId"] = json!(id);
        }
        notification(update)
    }

    fn tool_call(id: &str) -> SessionNotification {
        notification(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "rawInput": { "path": "a.rs" },
        }))
    }

    fn prompt_block(text: &str) -> Vec<schema::ContentBlock> {
        vec![schema::ContentBlock::Text(schema::TextContent::new(text))]
    }

    fn entry_text(entry: &SessionEntry) -> String {
        match &entry.kind {
            SessionEntryKind::Message(msg) => msg
                .blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect(),
            _ => String::new(),
        }
    }

    #[test]
    fn commit_steer_finalizes_prior_segments_and_keeps_identified_focus_contiguous() {
        let mut projection = StreamProjection::new(schema::SessionId::new("native"), "s".into());
        let init_events = projection
            .begin_prompt(1, &prompt_block("initial"))
            .unwrap();
        let init_id = init_events
            .iter()
            .find_map(|e| match e {
                SessionEvent::EntryAppended { entry } => entry.meta.id.clone(),
                _ => None,
            })
            .unwrap();
        let seg1_and_tool = projection
            .notification(&text_chunk(Some("seg-1"), "before tool"))
            .unwrap();
        assert!(
            seg1_and_tool
                .iter()
                .all(|e| !matches!(e, SessionEvent::EntryAppended { .. }))
        );
        let tool_events = projection.notification(&tool_call("tool-1")).unwrap();
        let tool_ids = tool_events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::EntryAppended { entry } => entry.meta.id.clone(),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            tool_ids.len(),
            3,
            "seg-1 anchor + tool-1 call + tool-1 result"
        );
        projection
            .notification(&text_chunk(Some("step-1"), "starting"))
            .unwrap();

        let prepared = projection.prepare_steer(&prompt_block("redirect")).unwrap();
        let steer_events = projection.commit_steer(2, prepared);
        let mut finalized_before_user = Vec::new();
        let mut steered_user = None;
        for event in &steer_events {
            if let SessionEvent::EntryAppended { entry } = event {
                if matches!(&entry.kind, SessionEntryKind::Message(m) if m.role == MessageRole::User)
                {
                    steered_user = Some(entry.clone());
                } else {
                    finalized_before_user.push(entry.clone());
                }
            }
        }
        assert_eq!(finalized_before_user.len(), 1);
        assert_eq!(entry_text(&finalized_before_user[0]), "before tool");
        assert_eq!(
            finalized_before_user[0].meta.parent_id.as_deref(),
            Some(init_id.as_str()),
            "pre-tool segment stays anchored before tool-1"
        );
        let steered_user = steered_user.expect("steered user entry emitted");
        assert_eq!(
            steered_user.meta.parent_id.as_deref(),
            Some(tool_ids[2].as_str()),
            "steered user parent must chain after the preceding tool-1 result"
        );
        assert!(
            steer_events
                .iter()
                .any(|e| matches!(e, SessionEvent::MessageEnd { message } if message.blocks.iter().any(|b| matches!(b, ContentBlock::Text(t) if t == "before tool")))),
            "prior completed segment must emit MessageEnd before steered user"
        );

        // Continuing chunk on focused messageId stays contiguous across steer.
        let cont = projection
            .notification(&text_chunk(Some("step-1"), " continued"))
            .unwrap();
        assert!(
            !cont
                .iter()
                .any(|e| matches!(e, SessionEvent::MessageStart { .. })),
            "focused messageId must stay open without restarting: {cont:?}"
        );

        // Reusing a finalized messageId starts a fresh post-steer segment.
        let reused = projection
            .notification(&text_chunk(Some("seg-1"), "post steer"))
            .unwrap();
        assert!(
            reused
                .iter()
                .any(|e| matches!(e, SessionEvent::MessageStart { .. })),
            "reused finalized messageId must start a new message: {reused:?}"
        );

        let finish_superseded = projection
            .finish_prompt(1, &Ok(PromptResponse::new(schema::StopReason::EndTurn)))
            .unwrap();
        assert!(
            finish_superseded.is_empty(),
            "turn must stay open while steered receipt 2 is still in flight: {finish_superseded:?}"
        );
        let finish = projection
            .finish_prompt(2, &Ok(PromptResponse::new(schema::StopReason::EndTurn)))
            .unwrap();
        let finished_texts = finish
            .iter()
            .filter_map(|e| match e {
                SessionEvent::EntryAppended { entry } => Some(entry_text(entry)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(finished_texts, ["starting continued", "post steer"]);
    }

    #[test]
    fn commit_steer_finalizes_all_entries_when_post_tool_or_anonymous_focus() {
        // Case 1: focus cleared by tool boundary.
        let mut post_tool = StreamProjection::new(schema::SessionId::new("native"), "pt".into());
        let init_events = post_tool.begin_prompt(1, &prompt_block("init")).unwrap();
        let init_id = init_events
            .iter()
            .find_map(|e| match e {
                SessionEvent::EntryAppended { entry } => entry.meta.id.clone(),
                _ => None,
            })
            .unwrap();
        post_tool
            .notification(&text_chunk(Some("m1"), "first"))
            .unwrap();
        let tool_events = post_tool.notification(&tool_call("t1")).unwrap();
        let tool_result_id = tool_events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::EntryAppended { entry } => entry.meta.id.clone(),
                _ => None,
            })
            .last()
            .unwrap();
        let prepared = post_tool.prepare_steer(&prompt_block("steer")).unwrap();
        let events = post_tool.commit_steer(2, prepared);
        let entries = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::EntryAppended { entry } => Some(entry),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 2);
        assert_eq!(entry_text(entries[0]), "first");
        assert_eq!(entries[0].meta.parent_id.as_deref(), Some(init_id.as_str()));
        assert_eq!(entry_text(entries[1]), "steer");
        assert_eq!(
            entries[1].meta.parent_id.as_deref(),
            Some(tool_result_id.as_str())
        );
        assert!(post_tool.turn.as_ref().unwrap().order.is_empty());

        // Case 2: anonymous focused segment (messageId: None).
        let mut anon = StreamProjection::new(schema::SessionId::new("native"), "an".into());
        anon.begin_prompt(1, &prompt_block("init")).unwrap();
        anon.notification(&text_chunk(None, "anon before")).unwrap();
        let prepared = anon.prepare_steer(&prompt_block("steer")).unwrap();
        let events = anon.commit_steer(2, prepared);
        let entries = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::EntryAppended { entry } => Some(entry),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 2);
        assert_eq!(entry_text(entries[0]), "anon before");
        assert_eq!(entry_text(entries[1]), "steer");
        assert_eq!(entries[1].meta.parent_id, entries[0].meta.id);
        assert!(anon.turn.as_ref().unwrap().order.is_empty());
        assert!(anon.turn.as_ref().unwrap().focus.is_none());
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use morino_domain::session::permission::PermissionConsumer;
    use std::time::Instant;

    #[test]
    fn permission_only_tool_preserves_the_result_with_manual_and_auto_approval() {
        for auto in [false, true] {
            let consumer = PermissionConsumer::default();
            let _guard = consumer.acquire();
            let mut stream = AcpStream::connect(
                AcpAgentConfig::new("python3").args([
                    format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
                    "permission-only".into(),
                ]),
                SessionOptions::new(std::env::current_dir().unwrap())
                    .with_permission_consumer(consumer),
                "permission-only".into(),
            )
            .unwrap();
            stream.set_auto_approve(auto).unwrap();
            stream
                .prompt(vec![schema::ContentBlock::Text(schema::TextContent::new(
                    "test",
                ))])
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut results = 0;
            let mut requests = 0;
            'poll: loop {
                for event in stream.poll() {
                    match event {
                        StreamEvent::Source(Event::PermissionRequested(request)) => {
                            requests += 1;
                            stream
                                .decide_permission(
                                    request.id,
                                    PermissionDecision::Select("allow".into()),
                                )
                                .unwrap();
                        }
                        StreamEvent::Session(SessionEvent::ToolEnd { state, .. }) => {
                            assert_eq!(state, ActivityState::Succeeded);
                            results += 1;
                        }
                        StreamEvent::Refused(error) => panic!("stream refused: {error}"),
                        StreamEvent::Source(Event::PromptFinished { result: Ok(_), .. }) => {
                            break 'poll;
                        }
                        _ => {}
                    }
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(requests, usize::from(!auto));
            assert_eq!(results, 1);
            stream.shutdown(Duration::from_secs(3)).unwrap();
        }
    }

    #[test]
    fn failed_turn_reports_one_error_across_multiple_segments() {
        for incremental in [true, false] {
            let mut projection = StreamProjection::new(SessionId::new("test"), "scope".into());
            projection
                .begin_prompt(
                    1,
                    &[schema::ContentBlock::Text(schema::TextContent::new("test"))],
                )
                .unwrap();
            for id in ["a", "b", "c"] {
                projection.notification(&serde_json::from_value(json!({"sessionId":"test","update":{
                    "sessionUpdate":"agent_message_chunk","messageId":id,"content":{"type":"text","text":id}
                }})).unwrap()).unwrap();
            }
            let result = Err("failure".to_string());
            let events = if incremental {
                let mut completion = projection
                    .start_completion(&Event::PromptFinished { id: 1, result }, None)
                    .unwrap();
                let mut events = Vec::new();
                loop {
                    let (step, done) = projection.completion_step(&mut completion).unwrap();
                    events.extend(step);
                    if done {
                        break;
                    }
                }
                events
            } else {
                projection.finish_prompt(1, &result).unwrap()
            };
            let messages = events
                .iter()
                .filter_map(|e| match e {
                    SessionEvent::MessageEnd { message } => Some(message),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(messages.len(), 3);
            assert_eq!(messages.iter().filter(|m| m.was_failed()).count(), 1);
            assert_eq!(messages[2].error_message.as_deref(), Some("failure"));
        }
    }
}

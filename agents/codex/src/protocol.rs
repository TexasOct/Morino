//! Codex-owned normalization. Raw evidence never selects a generic projection.
use std::collections::{HashMap, HashSet, VecDeque};

use morino_agent_protocol::{AvailableModel, ModelIdentity, SessionSelection};
use morino_domain as domain;
#[cfg(test)]
use morino_domain::session::message::MessageDelta;
use morino_domain::{
    DiagnosticOrigin,
    session::{
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{
            ContentBlock, ExtensionNotificationLevel, MessageRole, NormalizedMessage,
            PayloadCoverage,
        },
        usage::UsageSnapshot,
    },
};
use serde_json::{Value, json};
use streaming::streamable;

use crate::tools::CompletedTool;

pub(crate) const MAX_FRAME: usize = 4 * 1024 * 1024;
pub(crate) const MAX_HISTORY: usize = 8 * 1024 * 1024;
const MAX_PENDING_TOOL_PROGRESS: usize = 1024;
/// Morino evidence beside a native record, never a field of the native item.
const OBSERVED_FILE_OUTPUT: &str = "morinoObservedFileOutput";
const OBSERVED_TERMINAL: &str = "morinoObservedTerminal";
/// Admitted start process binding when the native completion omits it.
const OBSERVED_COMMAND_PROCESS: &str = "morinoObservedCommandProcess";

pub(crate) fn token(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
}
pub(crate) fn model(value: &Value) -> Result<AvailableModel, String> {
    let id = token(&value["model"]).ok_or("missing Codex model")?;
    let mut metadata = value.as_object().cloned().unwrap_or_default();
    if !metadata.contains_key("input")
        && let Some(modalities) = value["inputModalities"].as_array()
    {
        let input: Vec<Value> = modalities
            .iter()
            .filter_map(|modality| modality.as_str())
            .map(|modality| Value::String(modality.to_ascii_lowercase()))
            .collect();
        if !input.is_empty() {
            metadata.insert("input".into(), Value::Array(input));
        }
    }
    Ok(AvailableModel {
        provider: "codex".into(),
        id: id.into(),
        name: value["displayName"].as_str().unwrap_or(id).into(),
        reasoning: value["supportedReasoningEfforts"]
            .as_array()
            .is_some_and(|v| !v.is_empty()),
        metadata,
    })
}

#[derive(Clone)]
struct PendingToolProgress {
    method: String,
    params: Value,
    bytes: usize,
}

pub(crate) struct Projection {
    pub(crate) thread: String,
    pub(crate) selection: SessionSelection,
    pub(crate) turn: Option<String>,
    last_turn: Option<String>,
    turn_models: HashMap<String, Option<ModelIdentity>>,
    usage: Option<UsageSnapshot>,
    usage_record: Option<Value>,
    usage_sequence: u64,
    streaming: Option<(String, String)>,
    history: Vec<SessionEntry>,
    /// Committed records in history order: `(entry_count, serialized_bytes)`.
    history_groups: VecDeque<(usize, usize)>,
    records: Vec<Value>,
    committed: HashSet<(String, String)>,
    history_bytes: usize,
    active_bytes: usize,
    completed_turns: HashSet<String>,
    completed_turn_order: VecDeque<String>,
    /// Unknown native fields remain evidence, not a source of semantic joins.
    items: HashMap<(String, String), Value>,
    /// Original starts in receive order. Replay comparison must not compare
    /// with mutable delta buffers. Snapshots share the active byte budget.
    item_starts: Vec<((String, String), Value)>,
    /// Latest non-command progress is not a native completion receipt. Its
    /// serialized bytes share the active-item budget and its exact item owner.
    tool_progress: HashMap<(String, String), Value>,
    /// A tool progress notification can arrive before its item/started frame.
    /// Keep bounded, exact-owner evidence until start admission or settlement.
    pending_tool_progress: HashMap<(String, String), VecDeque<PendingToolProgress>>,
    pending_tool_progress_count: usize,
    /// Last exact terminal notification, separate from native items and output.
    terminals: HashMap<(String, String), Value>,
    /// A model tool invocation can return while its command process survives.
    /// Entries are bounded by retained command owners, not raw event count.
    returned_commands: HashSet<(String, String)>,
    /// Last bounded control-plane facts, retained outside transcript history.
    control: HashMap<String, Value>,
    internal_hooks: hooks::InternalHooks,
    hooks: Vec<Value>,
    live_hooks: HashSet<String>,
    hook_revision: u64,
    hook_omitted: u64,
    retrying: bool,
    turn_error: Option<Value>,
}
impl Projection {
    pub(crate) fn new(_local: &str, result: &Value) -> Result<Self, String> {
        Self::from_result(result, false)
    }
    pub(crate) fn from_saved_thread(thread: &Value) -> Result<Self, String> {
        Self::from_result(
            &json!({"thread": thread, "model": thread["model"], "reasoningEffort": thread["reasoningEffort"]}),
            true,
        )
    }
    fn from_result(result: &Value, allow_unknown_model: bool) -> Result<Self, String> {
        let thread = token(&result["thread"]["id"])
            .ok_or("missing Codex thread ID")?
            .to_owned();
        let model = if allow_unknown_model && result["model"].is_null() {
            None
        } else {
            let id = token(&result["model"]).ok_or("missing effective Codex model")?;
            Some(AvailableModel {
                provider: "codex".into(),
                id: id.into(),
                name: id.into(),
                reasoning: false,
                metadata: Default::default(),
            })
        };
        Ok(Self {
            thread: thread.clone(),
            selection: SessionSelection {
                session_id: thread,
                model,
                thinking_level: result["reasoningEffort"].as_str().map(Into::into),
                session_name: result["thread"]["name"].as_str().map(str::to_owned),
                is_streaming: Some(false),
                is_compacting: Some(false),
                ..Default::default()
            },
            turn: None,
            last_turn: None,
            turn_models: HashMap::new(),
            usage: None,
            usage_record: None,
            usage_sequence: 0,
            streaming: None,
            history: vec![],
            history_groups: VecDeque::new(),
            records: vec![],
            committed: HashSet::new(),
            history_bytes: 0,
            active_bytes: 0,
            completed_turns: HashSet::new(),
            completed_turn_order: VecDeque::new(),
            items: HashMap::new(),
            item_starts: vec![],
            tool_progress: HashMap::new(),
            pending_tool_progress: HashMap::new(),
            pending_tool_progress_count: 0,
            terminals: HashMap::new(),
            returned_commands: HashSet::new(),
            control: HashMap::new(),
            internal_hooks: Default::default(),
            hooks: vec![],
            live_hooks: HashSet::new(),
            hook_revision: 0,
            hook_omitted: 0,
            retrying: false,
            turn_error: None,
        })
    }
    pub(crate) fn commit(&mut self, record: &Value) -> Result<Vec<SessionEntry>, String> {
        let observed = self.observed_file_output(record)?;
        let tool = CompletedTool::parse(&record["item"])?.map(|tool| tool.with_output(observed));
        self.commit_projected(record, tool.as_ref())
    }

    fn commit_projected(
        &mut self,
        record: &Value,
        tool: Option<&CompletedTool>,
    ) -> Result<Vec<SessionEntry>, String> {
        let turn = token(&record["turnId"])
            .ok_or("Codex history record has no turn identity")?
            .to_owned();
        let item = &record["item"];
        let id = token(&item["id"])
            .ok_or("Codex history record has no item identity")?
            .to_owned();
        let key = (turn.clone(), id.clone());
        if self.committed.contains(&key) {
            return Ok(vec![]);
        }
        if let Some(process) = record.get(OBSERVED_COMMAND_PROCESS)
            && (item["type"] != "commandExecution"
                || item["processId"].as_str().is_some()
                || token(process).is_none()
                || self
                    .items
                    .get(&key)
                    .and_then(|start| self.terminal_process(&key, start))
                    != process.as_str())
        {
            return Err("command process observation without retained command owner".into());
        }
        let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?.len();
        let tool_id = crate::tools::key(&self.thread, &turn, &id);
        let mut messages = crate::tools::project_messages(item, &tool_id, tool)
            .unwrap_or_else(|| vec![normalize(item)]);
        if let Some(terminal) = record.get(OBSERVED_TERMINAL) {
            let interaction_turn = token(&terminal["turnId"]).ok_or("missing terminal turn")?;
            self.validate_terminal_observation(interaction_turn, &id, terminal)?;
            // A cross-turn envelope stays exact, but its sidecar belongs only
            // to the original owner resolved at live admission, not its poller.
            if interaction_turn != turn && self.terminals.get(&key) != Some(terminal) {
                return Err("terminal observation without retained command owner".into());
            }
            for message in &mut messages {
                for facts in message.tool_presentations.values_mut() {
                    Self::enrich_terminal(facts, terminal);
                }
                if let Some(facts) = &mut message.result_presentation {
                    Self::enrich_terminal(facts, terminal);
                }
            }
        }
        // The runtime history is a bounded suffix cache; native Codex pages
        // remain the full history authority. A single record must fit by
        // itself, then oldest committed groups are evicted to admit it instead
        // of failing the live protocol and disconnecting the session.
        if bytes > MAX_HISTORY || messages.len() > 4096 {
            return Err("Codex observed history capacity exceeded".into());
        }
        let mut evicted_entries = 0usize;
        let mut evicted_bytes = 0usize;
        let mut evicted_records = 0usize;
        while self
            .history_bytes
            .saturating_sub(evicted_bytes)
            .saturating_add(bytes)
            > MAX_HISTORY
            || self
                .history
                .len()
                .saturating_sub(evicted_entries)
                .saturating_add(messages.len())
                > 4096
        {
            let Some((entries, group_bytes)) = self.history_groups.pop_front() else {
                return Err("Codex observed history capacity exceeded".into());
            };
            evicted_entries += entries;
            evicted_bytes += group_bytes;
            evicted_records += 1;
        }
        if evicted_records > 0 {
            let drain_entries = evicted_entries.min(self.history.len());
            self.history.drain(..drain_entries);
            let drain_records = evicted_records.min(self.records.len());
            self.records.drain(..drain_records);
            self.history_bytes = self.history_bytes.saturating_sub(evicted_bytes);
        }
        let mut entries = vec![];
        for (index, mut message) in messages.into_iter().enumerate() {
            self.identify(&mut message, &turn, item, index);
            let entry_id = serde_json::to_string(&json!([self.thread, turn, id, index]))
                .map_err(|e| e.to_string())?;
            let entry = SessionEntry {
                meta: EntryMeta::new(
                    Some(entry_id),
                    self.history.last().and_then(|entry| entry.meta.id.clone()),
                    None,
                    record.clone(),
                ),
                kind: if item["type"] == "contextCompaction" {
                    SessionEntryKind::CompactionMarker
                } else {
                    SessionEntryKind::Message(message)
                },
            };
            self.history.push(entry.clone());
            entries.push(entry);
        }
        self.history_bytes += bytes;
        self.history_groups.push_back((entries.len(), bytes));
        self.records.push(record.clone());
        self.committed.insert(key);
        Ok(entries)
    }
    fn identify(&self, message: &mut NormalizedMessage, turn: &str, item: &Value, index: usize) {
        // ExactSource reconciliation must include the native tuple, not merely
        // equal item bytes repeated in another turn or another projection.
        message.producer_message_id =
            Some(json!([self.thread, turn, item["id"], index]).to_string());
        message.raw =
            json!({"threadId":self.thread,"turnId":turn,"item":item,"projection":index}).into();
    }
    pub(crate) fn history(&self, after: Option<&str>) -> Result<HistoryBatch, String> {
        let start = match after {
            None => 0,
            Some(id) => self
                .history
                .iter()
                .position(|entry| entry.meta.id.as_deref() == Some(id))
                .map(|index| index + 1)
                .ok_or("Codex history cursor is no longer retained")?,
        };
        Ok(HistoryBatch {
            entries: self.history[start..].to_vec(),
            leaf_id: self.history.last().and_then(|entry| entry.meta.id.clone()),
            usage: self.usage.clone(),
            hooks: self.hook_history(),
            hook_retention: Some(self.hook_retention(false)),
        })
    }
    pub(super) fn record_completed_turn(&mut self, id: String) {
        if self.completed_turns.contains(&id) {
            return;
        }
        while self.completed_turns.len() >= 4096 {
            let Some(oldest) = self.completed_turn_order.pop_front() else {
                break;
            };
            self.completed_turns.remove(&oldest);
        }
        self.completed_turn_order.push_back(id.clone());
        self.completed_turns.insert(id);
    }

    fn start_turn(&mut self, turn: &str, events: &mut Vec<SessionEvent>) -> Result<(), String> {
        if self.completed_turns.contains(turn) {
            return Err("late event for a completed Codex turn".into());
        }
        if let Some(active) = &self.turn {
            if active != turn {
                return Err("overlapping Codex turn identities".into());
            }
            return Ok(());
        }
        self.last_turn = Some(turn.into());
        self.turn_models.insert(
            turn.into(),
            self.selection.model.as_ref().map(AvailableModel::identity),
        );
        // A progress frame observed before the active turn was established may
        // belong to this turn. Evidence for any other turn is stale and cannot
        // become an orphaned budget or bind when a matching item ID appears.
        self.retain_pending_tool_progress(turn);
        self.turn = Some(turn.into());
        self.selection.is_streaming = Some(true);
        events.extend([SessionEvent::AgentStart, SessionEvent::TurnStart]);
        Ok(())
    }
    pub(crate) fn accepted_turn(&mut self, value: &Value) -> Result<Vec<SessionEvent>, String> {
        let turn = token(&value["turn"]["id"]).ok_or("missing accepted Codex turn ID")?;
        // A very fast turn can complete before its start response arrives.
        if self.completed_turns.contains(turn) {
            return Ok(vec![]);
        }
        let mut events = vec![];
        self.start_turn(turn, &mut events)?;
        Ok(events)
    }
    pub(crate) fn notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<Vec<SessionEvent>, String> {
        if params
            .get("threadId")
            .filter(|id| !id.is_null())
            .is_some_and(|id| id.as_str() != Some(&self.thread))
        {
            return Err("foreign Codex thread".into());
        }
        let mut events = vec![];
        if matches!(method, "hook/started" | "hook/completed") {
            return self.hook_notification(method, params);
        }
        if method == "thread/tokenUsage/updated" {
            if let Some(event) = self.usage_notification(params)? {
                events.push(event);
            } else if !self.valid_usage(params) {
                events.push(SessionEvent::Unknown {
                    event_type: Some(method.into()),
                    raw: params.clone(),
                });
            }
            return Ok(events);
        }
        if self.control_notification(method, params)? {
            return Ok(events);
        }
        match method {
            "rawResponseItem/completed" => return self.invocation_return(params),
            // Raw model-response accounting is already represented by the
            // canonical thread/tokenUsage notification, not a transcript row.
            "rawResponse/completed" => {}
            "turn/plan/updated" => {
                events.push(self.plan_notification(params).unwrap_or_else(|| {
                    SessionEvent::Unknown {
                        event_type: Some(method.into()),
                        raw: params.clone(),
                    }
                }));
            }
            // Deprecated compatibility notification contains no operation ID
            // and cannot settle a current compaction. Keep bounded evidence.
            "thread/compacted"
                if params["threadId"].as_str() == Some(&self.thread)
                    && token(&params["turnId"]).is_some() =>
            {
                self.control.insert(method.into(), params.clone());
            }
            "thread/name/updated" => {
                self.selection.session_name = params["threadName"]
                    .as_str()
                    .or_else(|| params["name"].as_str())
                    .map(str::to_owned);
                events.push(SessionEvent::SessionInfoChanged {
                    name: self.selection.session_name.clone(),
                });
            }
            "item/commandExecution/terminalInteraction" => {
                if let Some(event) = self.terminal_interaction(params)? {
                    events.push(event);
                }
            }
            "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta"
            | "item/fileChange/patchUpdated"
            | "item/mcpToolCall/progress" => {
                events.extend(self.tool_progress_notification(method, params)?);
            }
            "warning" | "guardianWarning" | "configWarning" => {
                let field = if method == "configWarning" {
                    "summary"
                } else {
                    "message"
                };
                let message = params[field].as_str().ok_or("invalid Codex warning")?;
                events.push(SessionEvent::ExtensionNotification {
                    message: message.into(),
                    level: ExtensionNotificationLevel::Warning,
                    raw: params.clone(),
                });
            }
            "error" => self.native_error(params, &mut events)?,
            "item/agentMessage/delta"
            | "item/plan/delta"
            | "item/reasoning/summaryPartAdded"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta" => self.stream_delta(method, params, &mut events)?,
            "turn/started" => {
                if params["threadId"].as_str() != Some(&self.thread) {
                    return Err("missing thread identity".into());
                }
                let turn = token(&params["turn"]["id"]).ok_or("missing turn ID")?;
                self.start_turn(turn, &mut events)?;
            }
            "item/started" | "item/completed" => {
                if params["threadId"].as_str() != Some(&self.thread) {
                    return Err("missing thread identity".into());
                }
                let turn = token(&params["turnId"])
                    .ok_or("missing item turn ID")?
                    .to_owned();
                let item = &params["item"];
                let id = token(&item["id"])
                    .ok_or("missing item identity")?
                    .to_owned();
                let key = (turn.clone(), id.clone());
                if self.committed.contains(&key) {
                    return Ok(events);
                }
                // Async subagent activity can arrive after the parent turn has
                // already settled; it is tracked by the subagent observer and
                // must never fail or reopen the completed parent turn.
                if item["type"] == "subAgentActivity" {
                    return Ok(events);
                }
                // An output-only item or terminal snapshot already carries
                // the source's result.
                // Admit it directly as completion rather than injecting a
                // Running tool merely because it arrived on the start path.
                // Partial output alone is never terminal evidence.
                let explicit = method == "item/completed" || item["type"] == "functionCallOutput";
                let inferred = if !explicit && item.get("status").is_some() {
                    CompletedTool::parse(item).ok().flatten()
                } else {
                    None
                };
                let completed = explicit || inferred.is_some();
                if completed {
                    self.validate_pending_tool_progress_kind(&key, item)?;
                } else {
                    self.validate_pending_tool_progress_for_start(&key, item)?;
                }
                // Replay admission precedes turn checks: a retained background
                // command may receive an identical start after its parent settled.
                if !completed
                    && let Some((_, original)) =
                        self.item_starts.iter().find(|(owner, _)| owner == &key)
                {
                    return if original == item {
                        Ok(events)
                    } else {
                        Err("conflicting Codex item start".into())
                    };
                }
                // A yielded command can outlive its model turn. Only its
                // retained native start authorizes a late receipt; it must not
                // restart this turn or interfere with a newer assistant stream.
                let late_command = self.completed_turns.contains(&turn)
                    && completed
                    && item["type"] == "commandExecution"
                    && self
                        .items
                        .get(&key)
                        .is_some_and(|previous| previous["type"] == "commandExecution");
                if self.completed_turns.contains(&turn) && !late_command {
                    return Err("late event for a completed Codex turn".into());
                }
                if !late_command {
                    self.start_turn(&turn, &mut events)?;
                }
                if !completed {
                    let bytes = serde_json::to_vec(item)
                        .map_err(|error| error.to_string())?
                        .len();
                    let pending_bytes = self.pending_tool_progress_bytes(&key);
                    if self
                        .active_bytes
                        .saturating_sub(pending_bytes)
                        .saturating_add(bytes.saturating_mul(2))
                        > MAX_HISTORY
                    {
                        return Err("Codex active item byte capacity exceeded".into());
                    }
                    if self.items.len() >= 1024 {
                        return Err("Codex active item capacity exceeded".into());
                    }
                    if let Some(start) =
                        crate::tools::started(item, &crate::tools::key(&self.thread, &turn, &id))
                    {
                        events.extend(start);
                    }
                    self.active_bytes += bytes * 2;
                    self.item_starts.push((key.clone(), item.clone()));
                    self.items.insert(key.clone(), item.clone());
                    if item["type"] == "contextCompaction" {
                        self.selection.is_compacting = Some(true);
                        events.push(SessionEvent::CompactionObserved {
                            source_id: self.compaction_id(&turn, &id),
                            state: domain::session::activity::ActivityState::Running,
                            raw: params.clone(),
                        });
                    }
                    if streamable(item) {
                        self.show_stream(&key, &mut events);
                    }
                    self.replay_pending_tool_progress(&key, &mut events)?;
                } else {
                    if self
                        .items
                        .get(&key)
                        .is_some_and(|previous| previous["type"] != item["type"])
                    {
                        return Err("Codex item completion kind differs from its start".into());
                    }
                    let tool = if explicit {
                        CompletedTool::parse(item)?
                    } else {
                        inferred
                    };
                    // Progress is an observation, not part of the terminal
                    // native item. Retain only file execution text; the final
                    // item's diff supersedes earlier patch snapshots.
                    let mut record = json!({"turnId":turn,"item":item});
                    if item["type"] == "fileChange"
                        && let Some(output) = self.file_observed_output(&key)
                    {
                        record[OBSERVED_FILE_OUTPUT] =
                            json!({"threadId":self.thread,"text":output});
                    }
                    if let Some(terminal) = self.terminals.get(&key) {
                        record[OBSERVED_TERMINAL] = terminal.clone();
                    }
                    // Preserve an admitted start handle even if completion
                    // wins the race with the first cross-turn interaction.
                    // This private sibling shares the canonical byte/count
                    // budget; the native completion item stays untouched.
                    if item["type"] == "commandExecution"
                        && item["processId"].as_str().is_none()
                        && let Some(process) = self
                            .items
                            .get(&key)
                            .and_then(|start| self.terminal_process(&key, start))
                    {
                        record[OBSERVED_COMMAND_PROCESS] = json!(process);
                    }
                    let observed = self.observed_file_output(&record)?;
                    let tool = tool.map(|tool| tool.with_output(observed));
                    // Admit all retained evidence atomically before consuming
                    // active state; a history-capacity refusal must not discard
                    // the only copy of observed execution output.
                    let entries = self.commit_projected(&record, tool.as_ref())?;
                    let terminal = self.terminals.remove(&key);
                    if let Some(terminal) = &terminal {
                        self.active_bytes = self.active_bytes.saturating_sub(
                            serde_json::to_vec(terminal)
                                .map_err(|error| error.to_string())?
                                .len(),
                        );
                    }
                    let previous = self.items.remove(&key);
                    let returned_command = self.returned_commands.remove(&key);
                    if let Some(index) =
                        self.item_starts.iter().position(|(owner, _)| owner == &key)
                    {
                        let (_, original) = self.item_starts.remove(index);
                        self.active_bytes = self.active_bytes.saturating_sub(
                            serde_json::to_vec(&original)
                                .map_err(|error| error.to_string())?
                                .len(),
                        );
                    }
                    if let Some(progress) = self.tool_progress.remove(&key) {
                        self.active_bytes = self.active_bytes.saturating_sub(
                            serde_json::to_vec(&progress)
                                .map_err(|error| error.to_string())?
                                .len(),
                        );
                    }
                    let _ = self.take_pending_tool_progress(&key);
                    let closes_stream = streamable(item) && previous.is_some();
                    let resume = closes_stream
                        .then(|| {
                            self.streaming
                                .clone()
                                .filter(|active| active != &key)
                                .or_else(|| {
                                    self.item_starts
                                        .iter()
                                        .find(|(key, _)| {
                                            self.items.get(key).is_some_and(streamable)
                                        })
                                        .map(|(key, _)| key.clone())
                                })
                        })
                        .flatten();
                    if let Some(previous) = &previous {
                        let size = serde_json::to_vec(&previous)
                            .map_err(|error| error.to_string())?
                            .len();
                        self.active_bytes = self.active_bytes.saturating_sub(size);
                    }
                    if closes_stream {
                        let mut message = normalize(item);
                        self.identify(&mut message, &turn, item, 0);
                        if self.streaming.as_ref() != Some(&key) {
                            events.push(SessionEvent::MessageStart {
                                message: message.clone(),
                            });
                        }
                        self.streaming = None;
                        events.push(SessionEvent::MessageEnd { message });
                    }
                    if let Some(tool) = tool {
                        let mut annotations =
                            tool.events(item, &crate::tools::key(&self.thread, &turn, &id));
                        if let Some(terminal) = &terminal {
                            for annotation in &mut annotations {
                                if let SessionEvent::ToolPresentationUpdated {
                                    presentation, ..
                                } = annotation
                                {
                                    Self::enrich_terminal(presentation, terminal);
                                }
                            }
                        }
                        events.extend(annotations);
                    }
                    if item["type"] == "contextCompaction" {
                        self.selection.is_compacting = Some(
                            self.items
                                .values()
                                .any(|active| active["type"] == "contextCompaction"),
                        );
                        events.push(SessionEvent::CompactionObserved {
                            source_id: self.compaction_id(&turn, &id),
                            state: domain::session::activity::ActivityState::Succeeded,
                            raw: params.clone(),
                        });
                    }
                    for entry in entries {
                        events.push(SessionEvent::EntryAppended { entry });
                    }
                    if returned_command {
                        events.push(SessionEvent::ToolProcessExitPending {
                            tool_call_id: crate::tools::key(&self.thread, &turn, &id),
                            tool_name: "shell".into(),
                            pending: false,
                        });
                    }
                    if let Some(active) = resume {
                        self.show_stream(&active, &mut events);
                    }
                }
            }
            "turn/completed" => {
                if params["threadId"].as_str() != Some(&self.thread) {
                    return Err("missing thread identity".into());
                }
                let turn = token(&params["turn"]["id"]).ok_or("missing completed turn ID")?;
                if self.completed_turns.contains(turn) {
                    return Ok(events);
                }
                self.start_turn(turn, &mut events)?;
                let status = params["turn"]["status"]
                    .as_str()
                    .ok_or("missing terminal turn status")?;
                if !matches!(status, "completed" | "interrupted" | "failed") {
                    return Err("nonterminal completed-turn event".into());
                }
                let error = params["turn"]["error"]["message"].as_str().or_else(|| {
                    self.turn_error
                        .as_ref()
                        .and_then(|error| error["message"].as_str())
                });
                let active: Vec<_> = self
                    .item_starts
                    .iter()
                    .filter(|(key, _)| key.0 == turn)
                    .filter_map(|(key, _)| self.items.get(key).map(|item| (key, item)))
                    .collect();
                let had_stream = active.iter().any(|(_, item)| streamable(item));
                for (key, partial) in active {
                    if partial["type"] == "commandExecution"
                        && (status == "completed" || self.returned_commands.contains(key))
                    {
                        // Successful turn completion does not stop background
                        // processes or confirm that they remain alive. Retain
                        // their owner for a genuine, possibly late exit receipt.
                        continue;
                    }
                    if streamable(partial) {
                        let mut message = normalize(partial);
                        self.identify(&mut message, turn, partial, 0);
                        if self.streaming.as_ref() != Some(key) {
                            events.push(SessionEvent::MessageStart {
                                message: message.clone(),
                            });
                        }
                        message.state = Some(match status {
                            "failed" => domain::session::activity::ActivityState::Failed,
                            _ => domain::session::activity::ActivityState::Interrupted,
                        });
                        match status {
                            "interrupted" => message.stop_reason = Some("aborted".into()),
                            "failed" => {
                                message.stop_reason = Some("error".into());
                                message.error_message =
                                    Some(error.unwrap_or("Codex turn failed").into());
                            }
                            _ => {}
                        }
                        // Turn settlement is not an item-completed receipt. Keep
                        // the partial live, never commit or invent its outcome.
                        events.push(SessionEvent::MessageEnd { message });
                    } else if partial["type"] == "contextCompaction" {
                        let state = match status {
                            "failed" => domain::session::activity::ActivityState::Failed,
                            "interrupted" => domain::session::activity::ActivityState::Interrupted,
                            _ => domain::session::activity::ActivityState::Succeeded,
                        };
                        events.push(SessionEvent::CompactionObserved {
                            source_id: self.compaction_id(&key.0, &key.1),
                            state,
                            raw: params.clone(),
                        });
                    } else if let Some((tool_name, _, result, _)) = crate::tools::facts(partial) {
                        let observed = self.tool_progress.get(key).unwrap_or(&result);
                        let mut content =
                            observed["content"].as_array().cloned().unwrap_or_default();
                        content.push(json!({"type":"text","text":"Turn ended without a tool completion receipt"}));
                        events.push(SessionEvent::ToolOutputUpdated {
                            tool_call_id: crate::tools::key(&self.thread, &key.0, &key.1),
                            tool_name: tool_name.clone(),
                            blocks: crate::tools::output(&json!({"content":content})),
                            final_output: true,
                        });
                        events.push(SessionEvent::ToolStateUpdated {
                            tool_call_id: crate::tools::key(&self.thread, &key.0, &key.1),
                            tool_name,
                            state: domain::session::activity::ActivityState::Interrupted,
                        });
                    }
                }
                self.streaming = None;
                if self.retrying {
                    events.push(SessionEvent::RetryEnd {
                        state: match status {
                            "completed" => domain::ActivityState::Succeeded,
                            "failed" => domain::ActivityState::Failed,
                            _ => domain::ActivityState::Interrupted,
                        },
                        success: status == "completed",
                        raw: params.clone(),
                    });
                    self.retrying = false;
                }
                if status == "failed" && !had_stream {
                    let mut message =
                        NormalizedMessage::new(MessageRole::Assistant, vec![], params.clone());
                    message.state = Some(domain::session::activity::ActivityState::Failed);
                    message.stop_reason = Some("error".into());
                    message.error_message = Some(error.unwrap_or("Codex turn failed").into());
                    events.push(SessionEvent::MessageEnd { message });
                }
                if let Some(error) = params["turn"]["error"]["message"].as_str().or_else(|| {
                    (status == "interrupted" && !had_stream && error.is_none())
                        .then_some("Codex turn interrupted")
                }) {
                    events.push(SessionEvent::Diagnostic {
                        message: error.into(),
                        origin: DiagnosticOrigin::Unspecified,
                    });
                }
                self.record_completed_turn(turn.into());
                self.turn = None;
                self.items.retain(|key, item| {
                    key.0 != turn
                        || (item["type"] == "commandExecution"
                            && (status == "completed" || self.returned_commands.contains(key)))
                });
                self.returned_commands
                    .retain(|key| self.items.contains_key(key));
                self.tool_progress
                    .retain(|key, _| self.items.contains_key(key));
                self.item_starts
                    .retain(|(key, _)| self.items.contains_key(key));
                self.terminals.retain(|key, _| self.items.contains_key(key));
                self.retain_pending_tool_progress_for_items();
                self.turn_error = None;
                self.recompute_active_bytes()?;
                self.selection.is_streaming = Some(false);
                self.selection.is_compacting = Some(
                    self.items
                        .values()
                        .any(|item| item["type"] == "contextCompaction"),
                );
                events.extend([
                    SessionEvent::TurnEnd {
                        raw: params.clone(),
                    },
                    SessionEvent::AgentEnd { will_retry: false },
                    SessionEvent::AgentSettled,
                ]);
            }
            _ => events.push(SessionEvent::Unknown {
                event_type: Some(method.into()),
                raw: params.clone(),
            }),
        }
        Ok(events)
    }
}

fn normalize(item: &Value) -> NormalizedMessage {
    if item["type"] == "hookPrompt"
        && let Some(message) = hooks::prompt(item)
    {
        return message;
    }
    let (role, blocks) = match item["type"].as_str() {
        Some("userMessage") => (
            MessageRole::User,
            item["content"]
                .as_array()
                .map(|content| content.iter().map(crate::content::block).collect())
                .unwrap_or_else(|| vec![ContentBlock::Unknown(item.clone().into())]),
        ),
        Some("agentMessage" | "plan") if item["text"].is_string() => (
            MessageRole::Assistant,
            vec![ContentBlock::Text(item["text"].as_str().unwrap().into())],
        ),
        Some("reasoning") => (
            MessageRole::Assistant,
            vec![ContentBlock::Thinking(
                ["summary", "content"]
                    .into_iter()
                    .flat_map(|field| item[field].as_array().into_iter().flatten())
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )],
        ),
        Some(kind) => (
            MessageRole::Unknown(kind.into()),
            vec![ContentBlock::Unknown(item.clone().into())],
        ),
        None => (
            MessageRole::Unknown("codex-item".into()),
            vec![ContentBlock::Unknown(item.clone().into())],
        ),
    };
    let mut message = NormalizedMessage::new(role, blocks, item.clone());
    if matches!(
        item["type"].as_str(),
        Some("agentMessage" | "userMessage" | "reasoning" | "plan")
    ) {
        message.state = Some(domain::session::activity::ActivityState::Succeeded);
    }
    // The complete native item stays in raw evidence. Only distinct residual
    // metadata needs an additional Source section beside represented content.
    let fields: &[&str] = match item["type"].as_str() {
        Some("agentMessage" | "plan") if item["text"].is_string() => &["text"],
        Some("userMessage") if item["content"].is_array() => &["content"],
        // Joining two indexed native spaces loses their boundaries. Keep the
        // original arrays inspectable beside the stable single thinking block.
        Some("reasoning") => &[],
        _ => {
            message.coverage = PayloadCoverage::source_envelope();
            return message;
        }
    };
    let mut residual = item.as_object().cloned().unwrap_or_default();
    residual.remove("id");
    residual.remove("type");
    for field in fields {
        if *field != "summary" && *field != "content" || item[field].is_array() {
            residual.remove(*field);
        }
    }
    message.coverage = PayloadCoverage::normalized(
        (!residual.is_empty())
            .then_some(Value::Object(residual))
            .into_iter()
            .collect(),
    );
    message
}

mod hooks;
mod hydration;
mod invocation;
pub(crate) mod notifications;
mod observations;
mod streaming;
mod terminal;
mod usage;

#[cfg(test)]
mod tests;

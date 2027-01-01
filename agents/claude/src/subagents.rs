//! Native subagent observation.
//!
//! Claude Code publishes subagent lifecycle frames and keeps one transcript per
//! child under `<session>/subagents/`. This module projects those facts into the
//! neutral observation model; it never guesses a child identity from display
//! text and never steers a run.
use std::{
    collections::HashMap,
    fs::File,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use morino_domain::{
    SessionId,
    session::{
        history::HistoryBatch,
        subagents::{
            ChildHistorySource, ChildHistoryTruncated, ChildSessionHistory, InspectionError,
            InspectionErrorCode, InspectionMessage, InspectionMessageKind, SubagentActivity,
            SubagentState,
            observation::{
                InspectProducer, MAX_STEER_TEXT_BYTES, OBSERVATION_INSPECTION_KIND,
                OBSERVATION_KIND, ObservationControls, ObservationCoverage, ObservationExecution,
                ObservationField, ObservationFields, ObservationFreshness, ObservationIdentity,
                ObservationInspectReply, ObservationInspectRequest, ObservationNode,
                ObservationNodeKind, ObservationOmitted, ObservationRunner, ObservationSnapshot,
                ObservationSteerRequest, ObservationStreamPhase, ObservationTarget,
                ObservationTruncated,
            },
        },
    },
};
use serde_json::Value;

use crate::history;

pub(crate) const PROVIDER: &str = "claude";
/// One snapshot never materializes more than this many runs.
pub(crate) const MAX_RUNS: usize = 64;
/// Deeper nesting is retained as a flat run with coverage marked incomplete.
pub(crate) const MAX_DEPTH: u64 = 8;
/// Bounds on one inspection reply, independent of the transcript on disk.
pub(crate) const MAX_MESSAGES: usize = 200;
const MAX_TEXT: usize = 8 * 1024;
const MAX_LABEL: usize = 512;
const MAX_META_BYTES: u64 = 64 * 1024;
const MAX_RUN_FILES: usize = 256;

pub(crate) fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as f64)
        .unwrap_or(0.0)
}

fn status(value: &str) -> SubagentState {
    match value.trim().to_ascii_lowercase().as_str() {
        "completed" | "complete" | "success" => SubagentState::Complete,
        "failed" | "error" => SubagentState::Failed,
        "stopped" | "killed" | "cancelled" | "canceled" | "aborted" => SubagentState::Stopped,
        "paused" | "waiting" => SubagentState::Paused,
        "queued" | "pending" => SubagentState::Queued,
        "rejected" | "refused" => SubagentState::Rejected,
        _ => SubagentState::Running,
    }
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

fn first_clean_line(text: &str, limit: usize) -> Option<String> {
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            return Some(bounded(&collapsed, limit).0);
        }
    }
    None
}

fn derive_label(
    description: Option<&str>,
    agent_type: Option<&str>,
    prompt: Option<&str>,
) -> String {
    if let Some(desc) = description.and_then(|s| first_clean_line(s, MAX_LABEL)) {
        return desc;
    }
    let role = agent_type.and_then(|s| first_clean_line(s, MAX_LABEL));
    let excerpt = prompt.and_then(|s| first_clean_line(s, 80));
    match (role, excerpt) {
        (Some(role), Some(excerpt)) => {
            if excerpt
                .to_ascii_lowercase()
                .starts_with(&role.to_ascii_lowercase())
            {
                bounded(&excerpt, MAX_LABEL).0
            } else {
                bounded(&format!("{role}: {excerpt}"), MAX_LABEL).0
            }
        }
        (None, Some(excerpt)) => bounded(&excerpt, MAX_LABEL).0,
        (Some(role), None) => role,
        (None, None) => "Subagent".into(),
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

fn token(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| {
        !text.is_empty() && text.len() <= MAX_LABEL && !text.chars().any(char::is_control)
    })
}

/// Native directory layout for one session's child transcripts.
#[derive(Clone)]
pub(crate) struct SessionDir {
    pub(crate) home: PathBuf,
    pub(crate) workspace: PathBuf,
    pub(crate) session: String,
}

impl SessionDir {
    pub(crate) fn new(home: &Path, workspace: &Path, session: &str) -> Self {
        Self {
            home: home.to_path_buf(),
            workspace: workspace.to_path_buf(),
            session: session.to_owned(),
        }
    }

    fn root(&self) -> PathBuf {
        let file = crate::storage::session_path(&self.home, &self.workspace, &self.session);
        file.with_extension("")
    }

    pub(crate) fn subagents(&self) -> PathBuf {
        self.root().join("subagents")
    }

    pub(crate) fn transcript(&self, agent_id: &str) -> PathBuf {
        self.subagents().join(format!("agent-{agent_id}.jsonl"))
    }
}

/// One child discovered on disk. Native files are the only source of identity.
pub(crate) struct AgentFile {
    pub(crate) agent_id: String,
    pub(crate) tool_use_id: Option<String>,
    pub(crate) agent_type: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) spawn_depth: u64,
    pub(crate) finished: bool,
    pub(crate) updated_ms: f64,
}

fn file_timestamp(path: &Path) -> f64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
}

/// Bounded native scan of one session's child metadata.
pub(crate) fn scan(dir: &SessionDir) -> Result<(Vec<AgentFile>, bool), String> {
    let directory = dir.subagents();
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok((Vec::new(), false));
        }
        Err(error) => return Err(error.to_string()),
    };
    let mut files = Vec::new();
    let mut truncated = false;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(agent_id) = name
            .strip_prefix("agent-")
            .and_then(|rest| rest.strip_suffix(".meta.json"))
        else {
            continue;
        };
        if files.len() >= MAX_RUN_FILES {
            truncated = true;
            break;
        }
        if agent_id.is_empty() || agent_id.len() > 128 || agent_id.chars().any(char::is_control) {
            continue;
        }
        let meta = File::open(&path)
            .and_then(|file| {
                use std::io::Read as _;
                let mut bytes = Vec::new();
                file.take(MAX_META_BYTES).read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let Some(meta) = meta else {
            continue;
        };
        files.push(AgentFile {
            agent_id: agent_id.to_owned(),
            tool_use_id: meta["toolUseId"].as_str().map(str::to_owned),
            agent_type: meta["agentType"].as_str().map(str::to_owned),
            label: meta["description"].as_str().map(str::to_owned),
            spawn_depth: meta["spawnDepth"].as_u64().unwrap_or(1),
            finished: meta["finished"].as_bool().unwrap_or(false),
            updated_ms: file_timestamp(&path),
        });
    }
    files.sort_by(|left, right| left.agent_id.cmp(&right.agent_id));
    Ok((files, truncated))
}

fn resolve_agent(dir: &SessionDir, run_id: &str) -> Option<AgentFile> {
    let (files, _) = scan(dir).ok()?;
    files
        .into_iter()
        .find(|file| file.agent_id == run_id || file.tool_use_id.as_deref() == Some(run_id))
}

/// One observed run. Identity fields come from the agent's own frames/files.
struct LiveRun {
    tool_use_id: Option<String>,
    parent_tool_use_id: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    label: String,
    task: Option<String>,
    state: SubagentState,
    background: bool,
    depth: u64,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    ended_at: Option<f64>,
    current_tool: Option<String>,
    current_tool_started_at: Option<f64>,
    tool_count: u64,
    turn_count: u64,
    tokens: Option<u64>,
    final_output: Option<String>,
}

impl LiveRun {
    fn view(&self) -> RunView {
        RunView {
            run_id: self
                .agent_id
                .clone()
                .or_else(|| self.tool_use_id.clone())
                .unwrap_or_default(),
            tool_use_id: self.tool_use_id.clone(),
            parent_tool_use_id: self.parent_tool_use_id.clone(),
            agent_type: self.agent_type.clone(),
            label: self.label.clone(),
            task: self.task.clone(),
            state: self.state,
            background: self.background,
            started_at: self.started_at,
            updated_at: self.updated_at,
            ended_at: self.ended_at,
            current_tool: self.current_tool.clone(),
            current_tool_started_at: self.current_tool_started_at,
            tool_count: self.tool_count,
            turn_count: self.turn_count,
            final_output: self.final_output.clone(),
        }
    }
}

/// Neutral facts for one run, shared by snapshots and inspections.
#[derive(Clone)]
pub(crate) struct RunView {
    pub(crate) run_id: String,
    pub(crate) tool_use_id: Option<String>,
    pub(crate) parent_tool_use_id: Option<String>,
    pub(crate) agent_type: Option<String>,
    pub(crate) label: String,
    pub(crate) task: Option<String>,
    pub(crate) state: SubagentState,
    pub(crate) background: bool,
    pub(crate) started_at: Option<f64>,
    pub(crate) updated_at: Option<f64>,
    pub(crate) ended_at: Option<f64>,
    pub(crate) current_tool: Option<String>,
    pub(crate) current_tool_started_at: Option<f64>,
    pub(crate) tool_count: u64,
    pub(crate) turn_count: u64,
    pub(crate) final_output: Option<String>,
}

/// Live tracker for one session generation.
pub(crate) struct Tracker {
    owner: String,
    generation: Arc<AtomicU64>,
    revision: u64,
    runs: Vec<LiveRun>,
    spawned: u64,
    disk_complete: bool,
    observed: bool,
    steer: bool,
}

impl Tracker {
    #[cfg(test)]
    pub(crate) fn new(owner: String, generation: u64) -> Self {
        Self::with_generation(owner, Arc::new(AtomicU64::new(generation)))
    }

    pub(crate) fn with_generation(owner: String, generation: Arc<AtomicU64>) -> Self {
        Self {
            owner,
            generation,
            revision: 0,
            runs: Vec::new(),
            spawned: 0,
            disk_complete: false,
            observed: false,
            steer: false,
        }
    }

    /// Steering availability is a runtime fact (registered hook callback).
    pub(crate) fn set_steering(&mut self, steer: bool) {
        self.steer = steer;
    }

    /// Two identities name the same run when either side's native tool-use id is
    /// the agent id the frames publish later.
    pub(crate) fn same_run(&self, left: &str, right: &str) -> bool {
        if left == right {
            return true;
        }
        self.runs.iter().any(|run| {
            (run.agent_id.as_deref() == Some(left) || run.tool_use_id.as_deref() == Some(left))
                && (run.agent_id.as_deref() == Some(right)
                    || run.tool_use_id.as_deref() == Some(right))
        })
    }

    /// Whether this exact run can still accept a message.
    pub(crate) fn live(&self, run_id: &str) -> bool {
        self.runs.iter().any(|run| {
            (run.agent_id.as_deref() == Some(run_id) || run.tool_use_id.as_deref() == Some(run_id))
                && matches!(
                    run.state,
                    SubagentState::Queued | SubagentState::Running | SubagentState::Paused
                )
        })
    }

    fn index_of_tool(&self, tool_use_id: &str) -> Option<usize> {
        self.runs
            .iter()
            .position(|run| run.tool_use_id.as_deref() == Some(tool_use_id))
    }

    fn index_of_agent(&self, agent_id: &str) -> Option<usize> {
        self.runs.iter().position(|run| {
            run.agent_id.as_deref() == Some(agent_id)
                || run.tool_use_id.as_deref() == Some(agent_id)
        })
    }

    fn start(&mut self, tool_use_id: &str, prompt: &Value) -> usize {
        if let Some(index) = self.index_of_tool(tool_use_id) {
            return index;
        }
        let now = now_ms();
        self.runs.push(LiveRun {
            tool_use_id: Some(tool_use_id.to_owned()),
            parent_tool_use_id: None,
            agent_id: None,
            agent_type: prompt["subagent_type"].as_str().map(str::to_owned),
            label: derive_label(
                prompt["description"].as_str(),
                prompt["subagent_type"].as_str(),
                prompt["prompt"].as_str(),
            ),
            task: prompt["prompt"]
                .as_str()
                .map(|task| bounded(task, MAX_TEXT).0),
            state: SubagentState::Running,
            background: prompt["run_in_background"].as_bool().unwrap_or(false),
            depth: 1,
            started_at: Some(now),
            updated_at: Some(now),
            ended_at: None,
            current_tool: None,
            current_tool_started_at: None,
            tool_count: 0,
            turn_count: 0,
            tokens: None,
            final_output: None,
        });
        self.observed = true;
        self.runs.len() - 1
    }

    /// Feed one source frame. `true` means the observable state changed.
    pub(crate) fn on_frame(&mut self, raw: &Value) -> bool {
        match (raw["type"].as_str(), raw["subtype"].as_str()) {
            (Some("system"), Some("task_started")) => {
                let Some(tool_use_id) = token(&raw["tool_use_id"]) else {
                    return false;
                };
                let task_id = token(&raw["task_id"]);
                let index = task_id
                    .and_then(|id| self.index_of_agent(id))
                    .or_else(|| self.index_of_tool(tool_use_id))
                    .unwrap_or_else(|| self.start(tool_use_id, raw));
                let run = &mut self.runs[index];
                if run.tool_use_id.is_none() {
                    run.tool_use_id = Some(tool_use_id.to_owned());
                }
                if let Some(id) = task_id {
                    run.agent_id = Some(id.to_owned());
                }
                run.agent_type = token(&raw["subagent_type"])
                    .map(str::to_owned)
                    .or(run.agent_type.take());
                run.depth = raw["spawn_depth"].as_u64().unwrap_or(1).max(1);
                run.background = raw["is_backgrounded"].as_bool().unwrap_or(false);
                run.task = raw["prompt"]
                    .as_str()
                    .map(|task| bounded(task, MAX_TEXT).0)
                    .or(run.task.take());
                let next_label = derive_label(
                    raw["description"].as_str(),
                    run.agent_type.as_deref(),
                    run.task.as_deref(),
                );
                if raw["description"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
                    || run.label == "Subagent"
                {
                    run.label = next_label;
                }
                true
            }
            (Some("system"), Some("task_progress")) => {
                let Some(run) = self.lookup(raw) else {
                    return false;
                };
                let now = now_ms();
                run.updated_at = Some(now);
                if let Some(tool) = token(&raw["last_tool_name"]) {
                    if run.current_tool.as_deref() != Some(tool) {
                        run.current_tool_started_at = Some(now);
                    }
                    run.current_tool = Some(tool.to_owned());
                }
                if let Some(tools) = raw["usage"]["tool_uses"].as_u64() {
                    run.tool_count = run.tool_count.max(tools);
                }
                if let Some(tokens) = raw["usage"]["total_tokens"].as_u64() {
                    run.tokens = Some(tokens);
                }
                if run.state == SubagentState::Queued {
                    run.state = SubagentState::Running;
                }
                true
            }
            (Some("system"), Some("task_updated")) => {
                let Some(run) = self.lookup(raw) else {
                    return false;
                };
                let now = now_ms();
                run.updated_at = Some(now);
                if let Some(state) = raw["patch"]["status"].as_str() {
                    run.state = status(state);
                    if !matches!(run.state, SubagentState::Running | SubagentState::Queued)
                        && run.ended_at.is_none()
                    {
                        run.ended_at = raw["patch"]["end_time"].as_f64().or(Some(now));
                    }
                    if is_terminal(run.state) {
                        run.current_tool = None;
                        run.current_tool_started_at = None;
                    }
                }
                if let Some(error) = raw["patch"]["error"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                {
                    run.final_output = Some(bounded(error, MAX_TEXT).0);
                }
                true
            }
            (Some("system"), Some("task_notification")) => {
                let Some(run) = self.lookup(raw) else {
                    return false;
                };
                let now = now_ms();
                run.updated_at = Some(now);
                if let Some(state) = raw["status"].as_str() {
                    run.state = status(state);
                }
                if !matches!(run.state, SubagentState::Running | SubagentState::Queued) {
                    run.ended_at = raw["usage"]["duration_ms"]
                        .as_f64()
                        .map(|duration| run.started_at.unwrap_or(now) + duration)
                        .or(Some(now));
                }
                if is_terminal(run.state) {
                    run.current_tool = None;
                    run.current_tool_started_at = None;
                }
                if let Some(summary) = raw["summary"].as_str().filter(|text| !text.is_empty()) {
                    run.final_output = Some(bounded(summary, MAX_TEXT).0);
                }
                true
            }
            (Some("result"), _) => {
                let spawned = raw["subagent_stats"]["spawned"].as_u64().unwrap_or(0);
                if spawned == self.spawned {
                    return false;
                }
                self.spawned = spawned;
                true
            }
            _ => self.on_content_frame(raw),
        }
    }

    fn lookup(&mut self, raw: &Value) -> Option<&mut LiveRun> {
        let tool_use_id = raw["tool_use_id"].as_str();
        let agent_id = raw["task_id"].as_str();
        let index = agent_id
            .and_then(|id| self.index_of_agent(id))
            .or_else(|| tool_use_id.and_then(|id| self.index_of_tool(id)))?;
        self.runs.get_mut(index)
    }

    /// Content frames are a fallback for agents started before this generation
    /// and for background children whose tool result returns early.
    fn on_content_frame(&mut self, raw: &Value) -> bool {
        let parent = raw["parent_tool_use_id"].as_str();
        if matches!(raw["type"].as_str(), Some("assistant")) {
            if let Some(parent) = parent {
                let index = self.start(parent, &Value::Null);
                let now = now_ms();
                let run = &mut self.runs[index];
                run.state = SubagentState::Running;
                run.updated_at = Some(now);
                run.turn_count = run.turn_count.saturating_add(1);
                let mut nested = Vec::new();
                if let Some(blocks) = raw["message"]["content"].as_array() {
                    for block in blocks {
                        if block["type"] != "tool_use" {
                            continue;
                        }
                        run.tool_count = run.tool_count.saturating_add(1);
                        if let Some(name) = block["name"].as_str() {
                            run.current_tool = Some(name.to_owned());
                            run.current_tool_started_at = Some(now);
                        }
                        if matches!(block["name"].as_str(), Some("Agent" | "Task"))
                            && let Some(id) = block["id"].as_str()
                        {
                            nested.push((id.to_owned(), block["input"].clone()));
                        }
                    }
                }
                let child_depth = self
                    .runs
                    .iter()
                    .find(|run| run.tool_use_id.as_deref() == Some(parent))
                    .map_or(2, |run| run.depth.saturating_add(1));
                for (id, input) in nested {
                    let index = self.start(&id, &input);
                    let child = &mut self.runs[index];
                    child.parent_tool_use_id = Some(parent.to_owned());
                    child.depth = child_depth;
                }
                return true;
            }
            if let Some(blocks) = raw["message"]["content"].as_array() {
                for block in blocks {
                    if block["type"] != "tool_use"
                        || !matches!(block["name"].as_str(), Some("Agent" | "Task"))
                    {
                        continue;
                    }
                    let Some(id) = block["id"].as_str() else {
                        continue;
                    };
                    let index = self.start(id, &block["input"]);
                    let run = &mut self.runs[index];
                    run.agent_type = block["input"]["subagent_type"]
                        .as_str()
                        .map(str::to_owned)
                        .or(run.agent_type.take());
                    return true;
                }
            }
            return false;
        }
        if matches!(raw["type"].as_str(), Some("user"))
            && parent.is_none()
            && let Some(blocks) = raw["message"]["content"].as_array()
        {
            let mut changed = false;
            for block in blocks {
                if block["type"] != "tool_result" {
                    continue;
                }
                let Some(id) = block["tool_use_id"].as_str() else {
                    continue;
                };
                let Some(index) = self.index_of_tool(id) else {
                    continue;
                };
                let now = now_ms();
                let run = &mut self.runs[index];
                if matches!(run.state, SubagentState::Running | SubagentState::Queued) {
                    run.state = if block["is_error"].as_bool().unwrap_or(false) {
                        SubagentState::Failed
                    } else {
                        SubagentState::Complete
                    };
                    run.ended_at = Some(now);
                }
                run.updated_at = Some(now);
                run.current_tool = None;
                let text = crate::tools::result_text(&block["content"]);
                if !text.is_empty() {
                    run.final_output = Some(bounded(&text, MAX_TEXT).0);
                }
                changed = true;
            }
            return changed;
        }
        false
    }

    /// Join whatever native metadata exists. A missing directory is not an error.
    pub(crate) fn adopt_disk(&mut self, dir: &SessionDir) -> bool {
        let Ok((files, truncated)) = scan(dir) else {
            return false;
        };
        let mut changed = false;
        for file in files {
            let index = file
                .tool_use_id
                .as_deref()
                .and_then(|id| self.index_of_tool(id))
                .or_else(|| self.index_of_agent(&file.agent_id));
            let index = match index {
                Some(index) => index,
                None => {
                    if self.runs.len() >= MAX_RUNS {
                        continue;
                    }
                    self.runs.push(LiveRun {
                        tool_use_id: file.tool_use_id.clone(),
                        parent_tool_use_id: None,
                        agent_id: Some(file.agent_id.clone()),
                        agent_type: file.agent_type.clone(),
                        label: derive_label(
                            file.label.as_deref(),
                            file.agent_type.as_deref(),
                            None,
                        ),
                        task: None,
                        state: if file.finished {
                            SubagentState::Complete
                        } else {
                            SubagentState::Running
                        },
                        background: false,
                        depth: file.spawn_depth.max(1),
                        started_at: Some(file.updated_ms),
                        updated_at: Some(file.updated_ms),
                        ended_at: file.finished.then_some(file.updated_ms),
                        current_tool: None,
                        current_tool_started_at: None,
                        tool_count: 0,
                        turn_count: 0,
                        tokens: None,
                        final_output: None,
                    });
                    self.observed = true;
                    changed = true;
                    continue;
                }
            };
            let run = &mut self.runs[index];
            if run.agent_id.is_none() {
                run.agent_id = Some(file.agent_id.clone());
                changed = true;
            }
            if run.agent_type.is_none() && file.agent_type.is_some() {
                run.agent_type = file.agent_type.clone();
                changed = true;
            }
            if run.label == "Subagent" && (file.label.is_some() || file.agent_type.is_some()) {
                run.label = derive_label(
                    file.label.as_deref(),
                    file.agent_type.as_deref(),
                    run.task.as_deref(),
                );
                changed = true;
            }
            if file.finished && run.state == SubagentState::Running {
                run.state = SubagentState::Complete;
                run.ended_at = Some(file.updated_ms);
                run.updated_at = Some(file.updated_ms);
                run.current_tool = None;
                run.current_tool_started_at = None;
                changed = true;
            }
        }
        self.disk_complete = !truncated;
        changed
    }

    /// Publishable snapshot. `None` until something was actually observed.
    pub(crate) fn publish(&mut self) -> Option<Box<ObservationSnapshot>> {
        if !self.observed && self.runs.is_empty() {
            return None;
        }
        self.revision = self.revision.saturating_add(1);
        let mut omitted = self.spawned.saturating_sub(self.runs.len() as u64);
        let mut views: Vec<RunView> = Vec::new();
        let mut seen_run_ids = std::collections::HashSet::new();
        for run in &self.runs {
            if views.len() >= MAX_RUNS || run.depth > MAX_DEPTH {
                omitted = omitted.saturating_add(1);
                continue;
            }
            let view = run.view();
            if !seen_run_ids.insert(view.run_id.clone()) {
                continue;
            }
            views.push(view);
        }
        let by_tool: HashMap<String, String> = views
            .iter()
            .filter_map(|view| {
                view.tool_use_id
                    .as_ref()
                    .map(|tool| (tool.clone(), view.run_id.clone()))
            })
            .collect();
        let mut children: HashMap<String, Vec<RunView>> = HashMap::new();
        let mut roots = Vec::new();
        for view in &views {
            match view
                .parent_tool_use_id
                .as_ref()
                .and_then(|parent| by_tool.get(parent))
                .filter(|parent| *parent != &view.run_id)
            {
                Some(parent) => children
                    .entry(parent.clone())
                    .or_default()
                    .push(view.clone()),
                None => roots.push(view.clone()),
            }
        }
        let active = views
            .iter()
            .filter(|view| matches!(view.state, SubagentState::Queued | SubagentState::Running))
            .count() as u64;
        let roots = roots
            .iter()
            .map(|view| build_node(view, &children, &self.owner, 1, &by_tool, self.steer))
            .collect();
        Some(Box::new(ObservationSnapshot {
            kind: OBSERVATION_KIND.into(),
            inventory_mode: Some("native-task-frames".into()),
            version: 1,
            owner_session_uuid: self.owner.clone(),
            epoch: epoch(&self.owner, self.generation.load(Ordering::Acquire)),
            revision: self.revision,
            coverage: ObservationCoverage {
                complete: self.disk_complete && omitted == 0,
                modes: vec!["foreground".into(), "background".into()],
                limitations: vec![
                    "live activity is projected from native task frames; a child without task frames keeps only its transcript".into(),
                ],
            },
            roots,
            active_executions: active,
            omitted: ObservationOmitted {
                roots: omitted,
                nodes: 0,
                history: 0,
            },
            history_error: None,
        }))
    }
}

fn build_node(
    view: &RunView,
    children: &HashMap<String, Vec<RunView>>,
    owner: &str,
    depth: u64,
    by_tool: &HashMap<String, String>,
    steer: bool,
) -> ObservationNode {
    ObservationNode {
        identity: identity(owner, &view.run_id),
        parent: view
            .parent_tool_use_id
            .as_ref()
            .and_then(|parent| by_tool.get(parent))
            .map(|parent| identity(owner, parent)),
        kind: ObservationNodeKind::Agent,
        label: view.label.clone(),
        state: view.state,
        mode: view.agent_type.clone(),
        execution: Some(if view.background {
            ObservationExecution::Async
        } else {
            ObservationExecution::Foreground
        }),
        detached: false,
        workflow_key: None,
        predecessor: None,
        context: view.task.clone(),
        runner: Some(ObservationRunner {
            kind: "agent".into(),
            provider: view.agent_type.clone(),
            machine: None,
        }),
        freshness: Some(ObservationFreshness::Live),
        controls: Some(ObservationControls { steer }),
        started_at: view.started_at,
        updated_at: view.updated_at,
        ended_at: view.ended_at,
        activity: Some(SubagentActivity {
            state: Some(format!("{:?}", view.state).to_lowercase()),
            current_tool: view.current_tool.clone(),
            last_activity_at: view.updated_at,
            current_tool_started_at: view.current_tool_started_at,
            turn_count: (view.turn_count > 0).then_some(view.turn_count),
            tool_count: (view.tool_count > 0).then_some(view.tool_count),
        }),
        host_step: None,
        children: if depth < MAX_DEPTH {
            children
                .get(&view.run_id)
                .map(|items| {
                    items
                        .iter()
                        .map(|child| build_node(child, children, owner, depth + 1, by_tool, steer))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        },
    }
}

/// One runtime generation's observation epoch.
pub(crate) fn epoch(owner: &str, generation: u64) -> String {
    format!("{PROVIDER}:{owner}:{generation}")
}

pub(crate) fn identity(owner: &str, run_id: &str) -> ObservationIdentity {
    ObservationIdentity {
        owner_session_uuid: owner.to_owned(),
        provider_id: PROVIDER.to_owned(),
        run_id: run_id.to_owned(),
        node_id: run_id.to_owned(),
    }
}

/// One inspection result, already in neutral vocabulary.
pub(crate) struct Inspection {
    pub(crate) reply: ObservationInspectReply,
    pub(crate) history: Option<HistoryBatch>,
}

fn field(available: bool) -> ObservationField {
    if available {
        ObservationField::Available
    } else {
        ObservationField::Absent
    }
}

/// Read one child transcript and normalize it, bounded by the request.
pub(crate) fn inspect(
    request: &ObservationInspectRequest,
    dir: &SessionDir,
    owner: &str,
    epoch: &str,
    revision: u64,
    known: Option<&RunView>,
) -> Inspection {
    let run_id = &request.target.identity.run_id;
    let file = resolve_agent(dir, run_id);
    let agent_id = file
        .as_ref()
        .map(|file| file.agent_id.clone())
        .unwrap_or_else(|| run_id.clone());
    let path = dir.transcript(&agent_id);
    let reply = |error: Option<InspectionError>, history: Option<ChildSessionHistory>| {
        ObservationInspectReply {
            stream: None,
            history,
            producer: Some(InspectProducer::Capture),
            kind: OBSERVATION_INSPECTION_KIND.into(),
            version: 1,
            request_id: request.request_id.clone(),
            target: ObservationTarget {
                identity: identity(owner, run_id),
                epoch: epoch.to_owned(),
            },
            revision,
            node_kind: Some(ObservationNodeKind::Agent),
            label: file
                .as_ref()
                .and_then(|file| file.label.clone())
                .or_else(|| known.map(|view| view.label.clone())),
            status: Some(
                file.as_ref()
                    .map(|file| {
                        if file.finished {
                            SubagentState::Complete
                        } else {
                            known
                                .map(|view| view.state)
                                .unwrap_or(SubagentState::Running)
                        }
                    })
                    .or_else(|| known.map(|view| view.state))
                    .unwrap_or(SubagentState::Running),
            ),
            execution_error: None,
            host_step: None,
            task: known.and_then(|view| view.task.clone()),
            messages: Vec::new(),
            transcript: None,
            final_output: known.and_then(|view| view.final_output.clone()),
            fields: ObservationFields {
                task: field(known.and_then(|view| view.task.as_ref()).is_some()),
                transcript: ObservationField::Absent,
                output: field(known.and_then(|view| view.final_output.as_ref()).is_some()),
            },
            field_errors: None,
            truncated: ObservationTruncated {
                task: false,
                messages: 0,
                final_output: false,
                transcript: false,
            },
            error,
        }
    };
    let bytes = match history::read_file(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            return Inspection {
                reply: reply(
                    Some(InspectionError {
                        code: InspectionErrorCode::NotFound,
                        message: "Claude Code child transcript is not available".into(),
                    }),
                    None,
                ),
                history: None,
            };
        }
    };
    let resolved_status = file
        .as_ref()
        .map(|file| {
            if file.finished {
                SubagentState::Complete
            } else {
                known
                    .map(|view| view.state)
                    .unwrap_or(SubagentState::Running)
            }
        })
        .or_else(|| known.map(|view| view.state))
        .unwrap_or(SubagentState::Running);
    let finished = is_terminal(resolved_status);
    let complete_bytes = if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(&[][..], |idx| &bytes[..=idx])
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(complete_bytes);
    let mut messages = Vec::new();
    let mut raw_entries = Vec::new();
    let mut malformed = 0u64;
    let mut omitted = 0u64;
    let mut raw_entries_omitted = 0u64;
    let mut task = None;
    let mut final_output = None;
    let mut leaf = None;
    let mut task_entry = None;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(raw) = serde_json::from_str::<Value>(line) else {
            malformed = malformed.saturating_add(1);
            continue;
        };
        let entry_type = raw["type"].as_str().unwrap_or_default();
        if !matches!(entry_type, "user" | "assistant") {
            continue;
        }
        let id = raw["uuid"].as_str().map(str::to_owned);
        leaf = id.clone().or(leaf);
        let role = raw["message"]["role"].as_str().unwrap_or(entry_type);
        let content = &raw["message"]["content"];
        let mut produced = Vec::new();
        let mut blocks = Vec::new();
        match content {
            Value::String(value) => {
                if entry_type == "user" && task.is_none() {
                    task = Some(bounded(value, MAX_TEXT).0);
                    task_entry = id.clone();
                }
                produced.push((
                    InspectionMessageKind::Text,
                    value.clone(),
                    None,
                    None,
                    false,
                ));
                blocks.push(serde_json::json!({"type":"text","text":value}));
            }
            Value::Array(items) => {
                for item in items {
                    match item["type"].as_str() {
                        Some("text") => {
                            let value = item["text"].as_str().unwrap_or_default();
                            if entry_type == "user" && task.is_none() {
                                task = Some(bounded(value, MAX_TEXT).0);
                                task_entry = id.clone();
                            }
                            produced.push((
                                InspectionMessageKind::Text,
                                value.to_owned(),
                                None,
                                None,
                                false,
                            ));
                            blocks.push(item.clone());
                        }
                        Some("tool_use") => produced.push((
                            InspectionMessageKind::ToolCall,
                            String::new(),
                            item["name"].as_str().map(str::to_owned),
                            item["id"].as_str().map(str::to_owned),
                            false,
                        )),
                        Some("tool_result") => {
                            let value = crate::tools::result_text(&item["content"]);
                            produced.push((
                                InspectionMessageKind::ToolResult,
                                value,
                                None,
                                item["tool_use_id"].as_str().map(str::to_owned),
                                item["is_error"].as_bool().unwrap_or(false),
                            ));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if entry_type == "assistant" {
            let text: String = blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("");
            if !text.is_empty() {
                final_output = Some(bounded(&text, MAX_TEXT).0);
            }
        }
        if raw_entries.len() < MAX_MESSAGES {
            raw_entries.push(raw.clone());
        } else {
            raw_entries_omitted = raw_entries_omitted.saturating_add(1);
            omitted = omitted.saturating_add(1);
        }
        for (kind, text, name, tool_call_id, is_error) in produced {
            if messages.len() >= request.limit.min(MAX_MESSAGES) {
                omitted = omitted.saturating_add(1);
                continue;
            }
            messages.push(InspectionMessage {
                normalized: None,
                raw_message: Some(raw.clone()),
                tool_event: None,
                tool_call_id,
                content: None,
                phase: Some(ObservationStreamPhase::Complete),
                role: role.to_owned(),
                kind,
                text: bounded(&text, MAX_TEXT).0,
                name,
                is_error: Some(is_error),
            });
        }
    }
    let execution_leaf = finished.then(|| leaf.clone()).flatten();
    let history = history::decode_child(complete_bytes, execution_leaf.as_deref()).ok();
    let child = ChildSessionHistory {
        locator: Some(ChildHistorySource {
            path: path.clone(),
            session: SessionId::new(owner.to_owned()),
        }),
        version: 1,
        session_id: Some(owner.to_owned()),
        leaf_id: leaf.clone(),
        execution_leaf_id: execution_leaf,
        task_entry_id: task_entry,
        entries: raw_entries,
        truncated: ChildHistoryTruncated {
            earlier: raw_entries_omitted > 0,
            oversized_records: 0,
            malformed_records: malformed,
            partial_records: 0,
        },
        error: None,
    };
    let mut reply = reply(None, Some(child));
    reply.task = task.or(reply.task);
    reply.final_output = final_output.or(reply.final_output);
    reply.messages = messages;
    reply.fields = ObservationFields {
        task: field(reply.task.is_some()),
        transcript: ObservationField::Available,
        output: field(reply.final_output.is_some()),
    };
    reply.truncated = ObservationTruncated {
        task: false,
        messages: omitted,
        final_output: reply
            .final_output
            .as_ref()
            .is_some_and(|text| text.len() >= MAX_TEXT),
        transcript: false,
    };
    reply.status = Some(resolved_status);
    Inspection { reply, history }
}

/// Validate and allocate one inspection request without touching the runtime.
pub fn new_inspection_request(
    target: ObservationTarget,
    limit: usize,
) -> Result<ObservationInspectRequest, String> {
    if target.identity.provider_id != PROVIDER {
        return Err("subagent target does not belong to Claude Code".into());
    }
    validate_target(&target)?;
    if limit == 0 || limit > MAX_MESSAGES {
        return Err("invalid inspection message bound".into());
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(ObservationInspectRequest {
        request_id: format!("claude-inspect-{}-{sequence}", std::process::id()),
        target,
        limit,
    })
}

/// Validate and allocate one steering request without touching the runtime.
pub fn new_steer_request(
    target: ObservationTarget,
    text: String,
    receipt_only: bool,
) -> Result<ObservationSteerRequest, String> {
    if target.identity.provider_id != PROVIDER {
        return Err("subagent target does not belong to Claude Code".into());
    }
    validate_target(&target)?;
    if text.len() > MAX_STEER_TEXT_BYTES || (!receipt_only && text.trim().is_empty()) {
        return Err("invalid subagent steering text".into());
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(ObservationSteerRequest {
        request_id: format!("claude-steer-{}-{sequence}", std::process::id()),
        target,
        message: text,
        receipt_only,
    })
}

fn validate_target(target: &ObservationTarget) -> Result<(), String> {
    let identity = &target.identity;
    for value in [
        identity.owner_session_uuid.as_str(),
        identity.run_id.as_str(),
        identity.node_id.as_str(),
        target.epoch.as_str(),
    ] {
        if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
            return Err("invalid subagent target".into());
        }
    }
    Ok(())
}

/// Child entries are only meaningful when the exact parent opened them.
pub(crate) fn owns(owner: &str, target: &ObservationTarget) -> bool {
    target.identity.provider_id == PROVIDER && target.identity.owner_session_uuid == owner
}

/// Snapshot for a session that is no longer live: disk metadata only.
pub(crate) fn disk_snapshot(
    dir: &SessionDir,
    owner: &str,
    epoch: &str,
    revision: u64,
    steer: bool,
) -> Option<Box<ObservationSnapshot>> {
    let (files, _truncated) = scan(dir).ok()?;
    if files.is_empty() {
        return None;
    }
    let mut tracker = Tracker {
        owner: owner.to_owned(),
        generation: Arc::new(AtomicU64::new(0)),
        revision,
        runs: Vec::new(),
        spawned: 0,
        // Metadata is written when a child starts; a live child may not be on
        // disk yet, so a file-only inventory never claims completeness.
        disk_complete: false,
        observed: false,
        steer,
    };
    tracker.adopt_disk(dir);
    // A file-only inventory cannot prove that no live child is missing.
    tracker.disk_complete = false;
    tracker.publish().map(|mut snapshot| {
        snapshot.epoch = epoch.to_owned();
        snapshot
    })
}

#[cfg(test)]
mod tests {
    use morino_domain::session::subagents::{
        InspectionMessageKind, observation::ObservationInspectRequest,
    };
    use serde_json::json;

    use super::*;

    fn started(tool_use_id: &str, task_id: &str, depth: u64) -> Value {
        json!({
            "type": "system",
            "subtype": "task_started",
            "task_id": task_id,
            "run_id": "run-1",
            "tool_use_id": tool_use_id,
            "description": "probe",
            "subagent_type": "Explore",
            "is_backgrounded": false,
            "spawn_depth": depth,
            "task_type": "local_agent",
            "prompt": "List the files"
        })
    }

    fn tracker() -> Tracker {
        Tracker::new("session-1".into(), 3)
    }

    #[test]
    fn task_frames_project_one_run_from_start_to_completion() {
        let mut tracker = tracker();
        assert!(tracker.on_frame(&started("call_1", "agent-1", 1)));
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_progress",
            "task_id": "agent-1",
            "tool_use_id": "call_1",
            "last_tool_name": "Bash",
            "usage": {"total_tokens": 48, "tool_uses": 1, "duration_ms": 3589}
        })));
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_updated",
            "task_id": "agent-1",
            "patch": {"status": "completed", "end_time": 1795696997563.0}
        })));
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_notification",
            "task_id": "agent-1",
            "status": "completed",
            "summary": "forty-two files"
        })));

        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.owner_session_uuid, "session-1");
        assert_eq!(snapshot.epoch, "claude:session-1:3");
        assert_eq!(snapshot.roots.len(), 1);
        let node = &snapshot.roots[0];
        assert_eq!(node.label, "probe");
        assert_eq!(node.mode.as_deref(), Some("Explore"));
        assert_eq!(node.state, SubagentState::Complete);
        assert_eq!(node.context.as_deref(), Some("List the files"));
        assert_eq!(node.execution, Some(ObservationExecution::Foreground));
        assert_eq!(node.identity.run_id, "agent-1");
        assert_eq!(node.identity.provider_id, "claude");
        assert_eq!(node.identity.owner_session_uuid, "session-1");
        let activity = node.activity.as_ref().expect("activity");
        assert_eq!(activity.current_tool.as_deref(), None);
        assert_eq!(activity.tool_count, Some(1));
        assert!(node.ended_at.is_some());
        assert_eq!(
            node.controls.as_ref().map(|controls| controls.steer),
            Some(false)
        );
    }

    #[test]
    fn content_frames_are_a_partial_fallback_when_task_frames_are_absent() {
        let mut tracker = tracker();
        assert!(tracker.on_frame(&json!({
            "type": "assistant",
            "parent_tool_use_id": "call_9",
            "message": {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {}}]}
        })));
        let snapshot = tracker.publish().expect("snapshot");
        let node = &snapshot.roots[0];
        assert_eq!(node.identity.run_id, "call_9");
        assert_eq!(node.state, SubagentState::Running);
        assert_eq!(node.label, "Subagent");
        assert!(!snapshot.coverage.complete);

        // The parent's tool result closes the run with its reported output.
        assert!(tracker.on_frame(&json!({
            "type": "user",
            "parent_tool_use_id": null,
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "call_9", "is_error": false, "content": "all done"}
            ]}
        })));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.roots[0].state, SubagentState::Complete);
    }

    #[test]
    fn a_failed_run_keeps_its_error_as_output() {
        let mut tracker = tracker();
        tracker.on_frame(&started("call_2", "agent-2", 1));
        tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_updated",
            "task_id": "agent-2",
            "patch": {"status": "failed", "error": "tool exploded"}
        }));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.roots[0].state, SubagentState::Failed);
        assert!(snapshot.roots[0].ended_at.is_some());
    }

    #[test]
    fn nested_runs_attach_to_their_parent_content_frame() {
        let mut tracker = tracker();
        tracker.on_frame(&started("call_parent", "agent-parent", 1));
        // A nested Agent tool call is observed inside the parent's sidechain.
        tracker.on_frame(&json!({
            "type": "assistant",
            "parent_tool_use_id": "call_parent",
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call_child", "name": "Agent", "input": {"description": "child", "subagent_type": "Plan"}}
            ]}
        }));
        tracker.on_frame(&started("call_child", "agent-child", 2));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.roots.len(), 1);
        let parent = &snapshot.roots[0];
        assert_eq!(parent.identity.run_id, "agent-parent");
        assert_eq!(parent.children.len(), 1);
        assert_eq!(parent.children[0].identity.run_id, "agent-child");
        assert!(parent.children[0].parent.is_some());
    }

    #[test]
    fn a_spawned_count_above_the_observed_runs_marks_the_snapshot_incomplete() {
        let mut tracker = tracker();
        tracker.on_frame(&started("call_1", "agent-1", 1));
        assert!(tracker.on_frame(&json!({
            "type": "result",
            "subagent_stats": {"spawned": 3}
        })));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.omitted.roots, 2);
        assert!(!snapshot.coverage.complete);
    }

    fn child_fixture(root: &Path, agent: &str) -> SessionDir {
        let home = root.join("home");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let dir = SessionDir::new(&home, &workspace, "session-1");
        std::fs::create_dir_all(dir.subagents()).expect("subagents");
        std::fs::write(
            dir.subagents().join(format!("agent-{agent}.meta.json")),
            json!({
                "agentType": "Explore",
                "isBuiltIn": true,
                "description": "probe",
                "toolUseId": "call_1",
                "spawnDepth": 1,
                "finished": true
            })
            .to_string(),
        )
        .expect("meta");
        let entries = [
            json!({"type":"user","uuid":"u1","parentUuid":null,"isSidechain":true,"message":{"role":"user","content":"List the files"}}),
            json!({"type":"assistant","uuid":"a1","parentUuid":"u1","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"working"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}),
            json!({"type":"user","uuid":"u2","parentUuid":"a1","isSidechain":true,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":"a.rs"}]}}),
            json!({"type":"assistant","uuid":"a2","parentUuid":"u2","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"one file"}]}}),
        ];
        let mut text = String::new();
        for entry in entries {
            text.push_str(&entry.to_string());
            text.push('\n');
        }
        std::fs::write(dir.transcript(agent), text).expect("transcript");
        dir
    }

    fn request(run_id: &str, limit: usize) -> ObservationInspectRequest {
        ObservationInspectRequest {
            request_id: "request-1".into(),
            target: ObservationTarget {
                identity: identity("session-1", run_id),
                epoch: "claude:session-1:3".into(),
            },
            limit,
        }
    }

    #[test]
    fn inspection_reads_the_exact_child_transcript() {
        let root = tempfile::tempdir().expect("root");
        let dir = child_fixture(root.path(), "agent-1");
        let inspection = inspect(
            &request("agent-1", 100),
            &dir,
            "session-1",
            "claude:session-1:3",
            7,
            None,
        );
        let reply = &inspection.reply;
        assert_eq!(reply.kind, OBSERVATION_INSPECTION_KIND);
        assert_eq!(reply.request_id, "request-1");
        assert_eq!(reply.revision, 7);
        assert_eq!(reply.target.identity.run_id, "agent-1");
        assert_eq!(reply.label.as_deref(), Some("probe"));
        assert_eq!(reply.status, Some(SubagentState::Complete));
        assert_eq!(reply.task.as_deref(), Some("List the files"));
        assert_eq!(reply.final_output.as_deref(), Some("one file"));
        assert_eq!(reply.fields.task, ObservationField::Available);
        assert_eq!(reply.fields.transcript, ObservationField::Available);
        assert_eq!(reply.fields.output, ObservationField::Available);
        assert!(reply.error.is_none());
        let kinds: Vec<_> = reply.messages.iter().map(|message| message.kind).collect();
        assert_eq!(
            kinds,
            vec![
                InspectionMessageKind::Text,
                InspectionMessageKind::Text,
                InspectionMessageKind::ToolCall,
                InspectionMessageKind::ToolResult,
                InspectionMessageKind::Text
            ]
        );
        let tool = reply
            .messages
            .iter()
            .find(|message| message.kind == InspectionMessageKind::ToolCall)
            .expect("tool call");
        assert_eq!(tool.name.as_deref(), Some("Bash"));
        let history = reply.history.as_ref().expect("child history");
        assert_eq!(history.leaf_id.as_deref(), Some("a2"));
        assert_eq!(history.execution_leaf_id.as_deref(), Some("a2"));
        assert_eq!(history.task_entry_id.as_deref(), Some("u1"));
        assert_eq!(history.entries.len(), 4);
        assert_eq!(
            history
                .locator
                .as_ref()
                .map(|locator| locator.path.clone())
                .expect("locator"),
            dir.transcript("agent-1")
        );
        assert!(inspection.history.is_some());
    }

    #[test]
    fn an_unreadable_child_is_reported_not_fabricated() {
        let root = tempfile::tempdir().expect("root");
        let dir = child_fixture(root.path(), "agent-1");
        let inspection = inspect(
            &request("agent-missing", 10),
            &dir,
            "session-1",
            "claude:session-1:3",
            1,
            None,
        );
        assert_eq!(inspection.reply.fields.transcript, ObservationField::Absent);
        assert!(inspection.reply.history.is_none());
        assert_eq!(
            inspection.reply.error.as_ref().map(|error| error.code),
            Some(InspectionErrorCode::NotFound)
        );
    }

    #[test]
    fn inspection_bounds_reported_messages_and_records_truthful_truncation() {
        let root = tempfile::tempdir().expect("root");
        let dir = child_fixture(root.path(), "agent-1");
        let inspection = inspect(
            &request("agent-1", 2),
            &dir,
            "session-1",
            "claude:session-1:3",
            1,
            None,
        );
        assert_eq!(inspection.reply.messages.len(), 2);
        assert!(inspection.reply.truncated.messages >= 3);
        // Raw entries remain complete for the viewer within its own bound.
        let history = inspection.reply.history.expect("child history");
        assert_eq!(history.entries.len(), 4);
    }

    #[test]
    fn disk_metadata_creates_runs_after_a_restart() {
        let root = tempfile::tempdir().expect("root");
        let dir = child_fixture(root.path(), "agent-1");
        let mut tracker = tracker();
        assert!(tracker.adopt_disk(&dir));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.roots.len(), 1);
        assert_eq!(snapshot.roots[0].identity.run_id, "agent-1");
        assert_eq!(snapshot.roots[0].state, SubagentState::Complete);
        // A complete live scan can claim completeness; a file-only snapshot cannot.
        assert!(snapshot.coverage.complete);
        let disk = disk_snapshot(&dir, "session-1", "claude:session-1:3", 1, false)
            .expect("disk snapshot");
        assert!(!disk.coverage.complete);
    }

    #[test]
    fn request_allocation_rejects_foreign_or_unbounded_targets() {
        let foreign = ObservationTarget {
            identity: ObservationIdentity {
                owner_session_uuid: "session-1".into(),
                provider_id: "pi".into(),
                run_id: "run".into(),
                node_id: "run".into(),
            },
            epoch: "epoch".into(),
        };
        assert!(new_inspection_request(foreign, 10).is_err());

        let target = ObservationTarget {
            identity: identity("session-1", "run"),
            epoch: "claude:session-1:1".into(),
        };
        assert!(new_inspection_request(target.clone(), 0).is_err());
        assert!(new_inspection_request(target.clone(), MAX_MESSAGES + 1).is_err());
        let first = new_inspection_request(target.clone(), 10).expect("request");
        let second = new_inspection_request(target, 10).expect("request");
        assert_ne!(first.request_id, second.request_id);
    }

    #[test]
    fn a_tool_use_alias_and_a_task_id_name_the_same_run() {
        let mut tracker = tracker();
        tracker.on_frame(&json!({
            "type": "assistant",
            "parent_tool_use_id": null,
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call_1", "name": "Agent", "input": {"description": "d"}}
            ]}
        }));
        assert!(tracker.same_run("call_1", "call_1"));
        assert!(!tracker.same_run("call_1", "agent-1"));
        tracker.on_frame(&started("call_1", "agent-1", 1));
        assert!(tracker.same_run("call_1", "agent-1"));
        assert!(tracker.live("call_1"));
        assert!(tracker.live("agent-1"));
        tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_updated",
            "task_id": "agent-1",
            "patch": {"status": "completed"}
        }));
        assert!(!tracker.live("agent-1"));
    }

    #[test]
    fn snapshots_never_claim_a_run_from_another_generation() {
        let mut tracker = tracker();
        tracker.on_frame(&started("call_1", "agent-1", 1));
        let snapshot = tracker.publish().expect("snapshot");
        assert!(snapshot.epoch.starts_with("claude:session-1:"));
        assert_eq!(snapshot.revision, 1);
        let bumped = tracker.publish().expect("snapshot");
        assert_eq!(bumped.revision, 2);
    }

    #[test]
    fn duplicate_task_id_across_tool_use_ids_does_not_duplicate_nodes() {
        let mut tracker = tracker();
        tracker.on_frame(&started("tool_a", "agent_b", 3));
        tracker.on_frame(&started("tool_c", "agent_b", 3));
        let snapshot = tracker.publish().expect("snapshot");
        assert_eq!(snapshot.roots.len(), 1);
        assert_eq!(snapshot.roots[0].identity.run_id, "agent_b");
    }

    #[test]
    fn formal_oracle_verifies_randomized_claude_tracker_traces() {
        use morino_agent_protocol::verify::{SubagentTraceOracle, run_stateful_model};
        use morino_domain::session::subagents::observation::ObservationEvent;

        #[derive(Clone, Debug, PartialEq)]
        enum FrameOp {
            TaskStarted {
                tool: u8,
                agent: u8,
                depth: u64,
                bg: bool,
            },
            TaskProgress {
                tool: u8,
                agent: u8,
                uses: u64,
            },
            TaskUpdated {
                tool: u8,
                agent: u8,
                status: &'static str,
            },
            TaskNotification {
                tool: u8,
                agent: u8,
                status: &'static str,
            },
            ResultSpawned {
                spawned: u64,
            },
            AssistantToolUse {
                tool: u8,
                parent: Option<u8>,
            },
            UserToolResult {
                tool: u8,
                is_error: bool,
            },
            ToggleSteering {
                steer: bool,
            },
        }

        const TOOLS: [&str; 3] = ["tool_a", "tool_b", "tool_c"];
        const AGENTS: [&str; 3] = ["agent_a", "agent_b", "agent_c"];
        const STATUSES: [&str; 4] = ["running", "completed", "failed", "stopped"];

        let result = run_stateful_model(
            0..64,
            50,
            |rng, _| match rng.gen_range(8) {
                0 => FrameOp::TaskStarted {
                    tool: rng.gen_range(3) as u8,
                    agent: rng.gen_range(3) as u8,
                    depth: (rng.gen_range(3) + 1) as u64,
                    bg: rng.gen_bool(),
                },
                1 => FrameOp::TaskProgress {
                    tool: rng.gen_range(3) as u8,
                    agent: rng.gen_range(3) as u8,
                    uses: rng.gen_range(10) as u64,
                },
                2 => FrameOp::TaskUpdated {
                    tool: rng.gen_range(3) as u8,
                    agent: rng.gen_range(3) as u8,
                    status: STATUSES[rng.gen_range(STATUSES.len())],
                },
                3 => FrameOp::TaskNotification {
                    tool: rng.gen_range(3) as u8,
                    agent: rng.gen_range(3) as u8,
                    status: STATUSES[rng.gen_range(STATUSES.len())],
                },
                4 => FrameOp::ResultSpawned {
                    spawned: rng.gen_range(6) as u64,
                },
                5 => FrameOp::AssistantToolUse {
                    tool: rng.gen_range(3) as u8,
                    parent: rng.gen_bool().then_some(rng.gen_range(3) as u8),
                },
                6 => FrameOp::UserToolResult {
                    tool: rng.gen_range(3) as u8,
                    is_error: rng.gen_bool(),
                },
                _ => FrameOp::ToggleSteering {
                    steer: rng.gen_bool(),
                },
            },
            |ops| {
                let mut tracker = tracker();
                let mut oracle = SubagentTraceOracle::new(crate::capabilities());
                for op in ops {
                    let changed = match *op {
                        FrameOp::TaskStarted {
                            tool,
                            agent,
                            depth,
                            bg,
                        } => tracker.on_frame(&json!({
                            "type": "system",
                            "subtype": "task_started",
                            "tool_use_id": TOOLS[tool as usize],
                            "task_id": AGENTS[agent as usize],
                            "subagent_type": "Explore",
                            "description": "probe",
                            "spawn_depth": depth,
                            "is_backgrounded": bg
                        })),
                        FrameOp::TaskProgress { tool, agent, uses } => tracker.on_frame(&json!({
                            "type": "system",
                            "subtype": "task_progress",
                            "tool_use_id": TOOLS[tool as usize],
                            "task_id": AGENTS[agent as usize],
                            "last_tool_name": "Bash",
                            "usage": {"tool_uses": uses, "total_tokens": uses * 10}
                        })),
                        FrameOp::TaskUpdated {
                            tool,
                            agent,
                            status,
                        } => tracker.on_frame(&json!({
                            "type": "system",
                            "subtype": "task_updated",
                            "tool_use_id": TOOLS[tool as usize],
                            "task_id": AGENTS[agent as usize],
                            "patch": {"status": status}
                        })),
                        FrameOp::TaskNotification {
                            tool,
                            agent,
                            status,
                        } => tracker.on_frame(&json!({
                            "type": "system",
                            "subtype": "task_notification",
                            "tool_use_id": TOOLS[tool as usize],
                            "task_id": AGENTS[agent as usize],
                            "status": status,
                            "summary": "done"
                        })),
                        FrameOp::ResultSpawned { spawned } => tracker.on_frame(&json!({
                            "type": "result",
                            "subagent_stats": {"spawned": spawned}
                        })),
                        FrameOp::AssistantToolUse { tool, parent } => {
                            let parent_value = parent
                                .map(|idx| json!(TOOLS[idx as usize]))
                                .unwrap_or(Value::Null);
                            tracker.on_frame(&json!({
                                "type": "assistant",
                                "parent_tool_use_id": parent_value,
                                "message": {"role": "assistant", "content": [
                                    {"type": "tool_use", "id": TOOLS[tool as usize], "name": "Agent", "input": {"description": "d"}}
                                ]}
                            }))
                        }
                        FrameOp::UserToolResult { tool, is_error } => tracker.on_frame(&json!({
                            "type": "user",
                            "parent_tool_use_id": null,
                            "message": {"role": "user", "content": [
                                {"type": "tool_result", "tool_use_id": TOOLS[tool as usize], "is_error": is_error, "content": "res"}
                            ]}
                        })),
                        FrameOp::ToggleSteering { steer } => {
                            tracker.set_steering(steer);
                            true
                        }
                    };
                    if changed && let Some(snapshot) = tracker.publish() {
                        oracle
                            .record_observation(&ObservationEvent::Snapshot(Some(snapshot)))
                            .map_err(|e| e.to_string())?;
                    }
                }
                Ok(())
            },
        );
        assert_eq!(result, Ok(64), "claude tracker trace violation: {result:?}");
    }

    #[test]
    fn derive_label_and_terminal_frames_clear_current_tool() {
        let mut tracker = tracker();
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_started",
            "tool_use_id": "t-1",
            "task_id": "a-1",
            "subagent_type": "Explore",
            "prompt": "Check state machine\nwith details"
        })));
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_progress",
            "tool_use_id": "t-1",
            "task_id": "a-1",
            "last_tool_name": "Bash",
            "usage": {"tool_uses": 2}
        })));
        let live = tracker.publish().unwrap();
        assert_eq!(live.roots[0].label, "Explore: Check state machine");
        assert_eq!(
            live.roots[0]
                .activity
                .as_ref()
                .and_then(|a| a.current_tool.as_deref()),
            Some("Bash")
        );
        assert!(tracker.on_frame(&json!({
            "type": "system",
            "subtype": "task_notification",
            "tool_use_id": "t-1",
            "task_id": "a-1",
            "status": "completed",
            "summary": "all green"
        })));
        let done = tracker.publish().unwrap();
        assert_eq!(done.roots[0].state, SubagentState::Complete);
        assert_eq!(
            done.roots[0]
                .activity
                .as_ref()
                .and_then(|a| a.current_tool.as_deref()),
            None
        );
    }

    #[test]
    fn running_child_inspection_hydrates_linear_history_without_pinning_leaf_or_dropping_partial_tail()
    {
        let root = tempfile::tempdir().expect("root");
        let dir = child_fixture(root.path(), "agent-live");
        std::fs::write(
            dir.subagents().join("agent-agent-live.meta.json"),
            json!({
                "agentType": "Explore",
                "isBuiltIn": true,
                "description": "live probe",
                "toolUseId": "call_live",
                "spawnDepth": 1,
                "finished": false
            })
            .to_string(),
        )
        .expect("meta");
        let entries = [
            json!({"type":"user","uuid":"u1","parentUuid":null,"isSidechain":true,"message":{"role":"user","content":"Audit"}}),
            json!({"type":"assistant","uuid":"t1","parentUuid":"u1","isSidechain":true,"message":{"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"ls"}}]}}),
            json!({"type":"assistant","uuid":"t2","parentUuid":"t1","isSidechain":true,"message":{"role":"assistant","content":[{"type":"tool_use","id":"c2","name":"Read","input":{"file_path":"a.rs"}}]}}),
            json!({"type":"user","uuid":"r1","parentUuid":"t1","isSidechain":true,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","is_error":false,"content":"a.rs"}]}}),
            json!({"type":"user","uuid":"r2","parentUuid":"t2","isSidechain":true,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"c2","is_error":false,"content":"ok"}]}}),
        ];
        let mut text: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
        // Append an incomplete trailing line simulating an in-flight write.
        text.push_str(r#"{"type":"assistant","uuid":"partial""#);
        std::fs::write(dir.transcript("agent-live"), text).expect("transcript");

        let inspection = inspect(
            &request("agent-live", 100),
            &dir,
            "session-1",
            "claude:session-1:3",
            4,
            None,
        );
        assert_eq!(inspection.reply.status, Some(SubagentState::Running));
        let child_history = inspection.reply.history.as_ref().expect("child history");
        assert_eq!(child_history.leaf_id.as_deref(), Some("r2"));
        assert_eq!(
            child_history.execution_leaf_id, None,
            "running child must not pin execution_leaf_id"
        );
        assert_eq!(child_history.truncated.malformed_records, 0);
        let batch = inspection.history.expect("hydrated batch");
        assert_eq!(batch.leaf_id.as_deref(), Some("r2"));
        let ancestry = batch.child_ancestry().expect("linear ancestry");
        assert_eq!(ancestry.entries.len(), 5);
        for entry in &ancestry.entries {
            if let morino_domain::session::history::SessionEntryKind::Message(msg) = &entry.kind {
                assert!(!msg.annotation);
            }
        }
    }
}

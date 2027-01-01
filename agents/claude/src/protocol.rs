//! Claude Code wire normalization.
//!
//! One long-lived child process emits JSONL frames: system notices, assistant
//! messages, streamed message deltas, tool results and one `result` per turn.
//! The product sends prompts as `user` frames and administers the session with
//! `control_request` frames. Everything in this module is adapter-private.
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use morino_agent_protocol::{
    AgentDiagnostic, AgentEvent, AvailableModel, ModelCapabilities, ModelCatalog, ModelDefaults,
    ResponsePayload, SessionOperation, SessionSelection, SessionSettingsFacts,
    SubagentCapabilities, ThinkingLevel,
    response::{AgentCommand, AgentResponse, CommandInventory, SelectionMetadata},
};
use morino_domain::session::{
    PromptImage,
    activity::ActivityState,
    event::SessionEvent,
    message::{ContentBlock, MessageDelta, MessageRole, MessageVisibility, NormalizedMessage},
    settings::{SessionOption, SessionOptionChoice},
    tool::ToolPresentation,
    usage::{TokenUsage, UsageObservation, UsageSnapshot},
};
use serde_json::{Map, Value, json};

pub(crate) const MAX_FRAME: usize = 4 * 1024 * 1024;
pub(crate) const MODEL_PROVIDER: &str = "claude";

/// One complete JSONL frame the agent wrote.
pub(crate) fn decode_line(line: &str) -> Result<Value, String> {
    if line.len() > MAX_FRAME {
        return Err("Claude Code frame exceeds the adapter bound".into());
    }
    let value: Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    if !value.is_object() || !value["type"].as_str().is_some_and(|kind| !kind.is_empty()) {
        return Err("Claude Code frame has no usable type".into());
    }
    Ok(value)
}

pub(crate) fn turn_interrupted(result: &Value) -> bool {
    result["subtype"].as_str() == Some("error_during_execution")
        && result["is_error"].as_bool() == Some(true)
        && result["result"]
            .as_str()
            .is_some_and(|message| message.to_ascii_lowercase().contains("interrupted"))
}

pub(crate) fn turn_failed(result: &Value) -> bool {
    result["is_error"].as_bool() == Some(true) && !turn_interrupted(result)
}

fn frame(kind: &str, body: Value) -> Value {
    let mut object = Map::new();
    object.insert("type".into(), json!(kind));
    if let Value::Object(fields) = body {
        object.extend(fields);
    }
    Value::Object(object)
}

/// Correlation id of the adapter's own handshake request.
pub(crate) const INITIALIZE_ID: &str = "morino-initialize";
/// Second handshake that registers the host's steering callback.
pub(crate) const HOOKS_ID: &str = "morino-hooks";
/// Callback id named by that registration.
pub(crate) const STEER_CALLBACK_ID: &str = "morino-steer";

/// The session handshake. Answering it publishes commands and models.
pub(crate) fn initialize_frame() -> Value {
    frame(
        "control_request",
        json!({"request_id": INITIALIZE_ID, "request": {"subtype": "initialize"}}),
    )
}

/// Registers one host callback for every tool boundary. The agent then asks this
/// adapter before running a tool, which is the only host-to-child channel the
/// stream-json protocol exposes.
pub(crate) fn hooks_frame() -> Value {
    frame(
        "control_request",
        json!({
            "request_id": HOOKS_ID,
            "request": {
                "subtype": "initialize",
                "hooks": {
                    "PreToolUse": [{
                        "matcher": "*",
                        "hookCallbackIds": [STEER_CALLBACK_ID],
                    }]
                }
            }
        }),
    )
}

/// Answer to one `hook_callback`. Steering text becomes model-visible context
/// for that exact child, at that tool boundary.
pub(crate) fn hook_response(request_id: &str, steer: Option<&str>) -> Value {
    let response = match steer {
        Some(text) => json!({
            "continue": true,
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": text,
            }
        }),
        None => json!({"continue": true}),
    };
    frame(
        "control_response",
        json!({
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": response,
            }
        }),
    )
}

/// One delegated tool boundary.
pub(crate) struct HookCallback {
    pub(crate) request_id: String,
    pub(crate) agent_id: Option<String>,
    pub(crate) agent_type: Option<String>,
    pub(crate) tool_name: Option<String>,
    pub(crate) tool_use_id: Option<String>,
}

pub(crate) fn interrupt_frame(request_id: &str) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {"subtype": "interrupt"}}),
    )
}

pub(crate) fn rename_frame(request_id: &str, title: &str) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {"subtype": "rename_session", "title": title}}),
    )
}

pub(crate) fn set_model_frame(request_id: &str, model: &str) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {"subtype": "set_model", "model": model}}),
    )
}

pub(crate) fn settings_frame(request_id: &str) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {"subtype": "get_settings"}}),
    )
}

pub(crate) fn effort_frame(request_id: &str, level: &ThinkingLevel) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {
            "subtype": "apply_flag_settings", "settings": {"effortLevel": level.as_str()}
        }}),
    )
}

pub(crate) const MODE_OPTION: &str = "permissionMode";
pub(crate) const MODES: &[(&str, &str)] = &[
    ("default", "Default"),
    ("manual", "Manual"),
    ("acceptEdits", "Accept Edits"),
    ("auto", "Auto"),
    ("plan", "Plan"),
    ("dontAsk", "Deny Unapproved Tools"),
    ("bypassPermissions", "Bypass Permissions"),
];

fn mode_choice(id: &str, label: &str) -> SessionOptionChoice {
    let choice = SessionOptionChoice::new(id, label);
    if id == "bypassPermissions" {
        choice.with_details(Some("Skip all permission prompts".into()), None)
    } else {
        choice
    }
}

pub(crate) fn offline_permission_mode_option(current: Option<&str>) -> SessionOption {
    let manual_mode = current == Some("manual");
    let auto_mode = current == Some("auto");
    let current = current
        .filter(|value| MODES.iter().any(|(id, _)| id == value))
        .unwrap_or("default");
    SessionOption::new(
        MODE_OPTION,
        "Permission Mode",
        current,
        MODES
            .iter()
            .filter(|(id, _)| match *id {
                "manual" => manual_mode,
                "default" => !manual_mode,
                "auto" => auto_mode,
                _ => true,
            })
            .map(|(id, label)| mode_choice(id, label))
            .collect(),
    )
    .with_details(None, Some("mode".into()))
}

pub(crate) fn known_mode(value: &str) -> bool {
    MODES.iter().any(|(id, _)| *id == value)
}

pub(crate) fn mode_frame(request_id: &str, mode: &str) -> Value {
    frame(
        "control_request",
        json!({"request_id": request_id, "request": {
            "subtype": "set_permission_mode", "mode": mode
        }}),
    )
}

/// One prompt, in the agent's own user-frame shape. Images are forwarded as
/// base64 content blocks; admission bounds live in the host, not here.
pub(crate) fn prompt_frame(text: &str, images: &[PromptImage], session: &str) -> Value {
    let mut content = vec![json!({"type": "text", "text": text})];
    content.extend(images.iter().map(|image| {
        json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": image.mime_type,
                "data": image.data,
            }
        })
    }));
    frame(
        "user",
        json!({
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": Value::Null,
            "session_id": session,
        }),
    )
}

/// Host answer to one agent-initiated `can_use_tool` request.
pub(crate) fn permission_response(
    request_id: &str,
    allow: bool,
    message: &str,
    input: Value,
) -> Value {
    let response = if allow {
        json!({"behavior": "allow", "updatedInput": input})
    } else {
        json!({"behavior": "deny", "message": message})
    };
    frame(
        "control_response",
        json!({
            "response": {
                "subtype": "success",
                "request_id": request_id,
                "response": response,
            }
        }),
    )
}

/// Refusal for an agent request this adapter does not serve. Answering keeps the
/// agent from waiting on a request nobody owns.
pub(crate) fn unsupported_response(request_id: &str, subtype: &str) -> Value {
    frame(
        "control_response",
        json!({
            "response": {
                "subtype": "error",
                "request_id": request_id,
                "error": format!("Unsupported control request subtype: {subtype}"),
                "error_code": "unsupported_request",
            }
        }),
    )
}

/// One answer to a request this adapter sent.
pub(crate) struct ControlReply {
    pub(crate) request_id: String,
    pub(crate) response: Result<Value, String>,
}

/// One permission decision the agent delegated to its host.
pub(crate) struct WirePermission {
    pub(crate) request_id: String,
    pub(crate) tool_name: String,
    pub(crate) input: Value,
    pub(crate) description: Option<String>,
}

pub(crate) struct Decoded {
    pub(crate) events: Vec<AgentEvent>,
    /// Replies this adapter owes the agent immediately.
    pub(crate) replies: Vec<Value>,
    pub(crate) control: Option<ControlReply>,
    pub(crate) permission: Option<WirePermission>,
    pub(crate) hook: Option<HookCallback>,
}

impl Decoded {
    fn empty() -> Self {
        Self {
            events: Vec::new(),
            replies: Vec::new(),
            control: None,
            permission: None,
            hook: None,
        }
    }
}

fn token(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|text| !text.is_empty() && text.len() <= 512 && !text.chars().any(char::is_control))
}

fn strip_context_suffix(id: &str) -> &str {
    match id.rsplit_once('[') {
        Some((base, suffix)) if !base.is_empty() && suffix.ends_with(']') => base,
        _ => id,
    }
}

pub(crate) fn model_from_wire(value: &Value) -> Option<AvailableModel> {
    let id = token(&value["value"])?;
    let mut metadata = value.as_object().cloned().unwrap_or_default();
    metadata.insert("isDefault".into(), json!(id == "default"));
    Some(AvailableModel {
        provider: MODEL_PROVIDER.into(),
        id: id.into(),
        name: value["displayName"].as_str().unwrap_or(id).into(),
        reasoning: value["supportsEffort"].as_bool().unwrap_or(false),
        metadata,
    })
}

pub(crate) fn is_effort(level: &ThinkingLevel) -> bool {
    matches!(
        level,
        ThinkingLevel::Low
            | ThinkingLevel::Medium
            | ThinkingLevel::High
            | ThinkingLevel::Xhigh
            | ThinkingLevel::Max
    )
}

fn model_efforts(model: &AvailableModel) -> Vec<ThinkingLevel> {
    let mut levels = Vec::new();
    for value in model
        .metadata
        .get("supportedEffortLevels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(level) = token(value).map(ThinkingLevel::from).filter(is_effort)
            && !levels.contains(&level)
        {
            levels.push(level);
        }
    }
    levels
}

fn applied_effort(settings: &Value) -> Option<ThinkingLevel> {
    token(&settings["applied"]["effort"])
        .map(ThinkingLevel::from)
        .filter(is_effort)
}

fn default_effort(
    levels: &[ThinkingLevel],
    applied: Option<&ThinkingLevel>,
) -> Option<ThinkingLevel> {
    if levels.is_empty() {
        return None;
    }
    applied
        .filter(|level| levels.contains(level))
        .cloned()
        .or_else(|| {
            levels
                .contains(&ThinkingLevel::Medium)
                .then_some(ThinkingLevel::Medium)
        })
        .or_else(|| levels.first().cloned())
}

pub(crate) fn catalog_from_models(models: Vec<AvailableModel>, settings: &Value) -> ModelCatalog {
    let default = models.iter().find(|model| model.id == "default");
    let applied_effort = applied_effort(settings);
    // The offline catalog's contract requires a default for each list. When
    // get_settings does not report an explicit effort, fall back to the model's
    // default effort so thinking levels remain configurable offline.
    let default_capability = default.and_then(|model| {
        let levels = model_efforts(model);
        let applied_matches = token(&settings["applied"]["model"]).is_some_and(|applied| {
            applied == model.id
                || model.metadata.get("resolvedModel").and_then(token) == Some(applied)
        });
        let level = default_effort(
            &levels,
            applied_matches.then_some(applied_effort.as_ref()).flatten(),
        )?;
        Some(ModelCapabilities {
            model: model.identity(),
            levels,
            default_thinking: level.clone(),
            continuation_thinking: level,
            virtual_model: true,
        })
    });
    let mut capabilities: Vec<ModelCapabilities> = default_capability.iter().cloned().collect();
    for model in &models {
        if model.id == "default" {
            continue;
        }
        let levels = model_efforts(model);
        if let Some(default_thinking) = default_effort(&levels, applied_effort.as_ref()) {
            capabilities.push(ModelCapabilities {
                model: model.identity(),
                levels,
                default_thinking: default_thinking.clone(),
                continuation_thinking: default_thinking,
                virtual_model: false,
            });
        } else if !model.reasoning {
            capabilities.push(ModelCapabilities {
                model: model.identity(),
                levels: vec![ThinkingLevel::Off],
                default_thinking: ThinkingLevel::Off,
                continuation_thinking: ThinkingLevel::Off,
                virtual_model: false,
            });
        }
    }
    let permission_mode = token(&settings["applied"]["permissionMode"])
        .or_else(|| token(&settings["permissionMode"]))
        .or_else(|| token(&settings["current_permission_mode"]));
    ModelCatalog {
        default: ModelDefaults {
            model: default.map(AvailableModel::identity),
            thinking: default_capability
                .as_ref()
                .map(|cap| cap.default_thinking.clone()),
        },
        capabilities,
        models,
        session_options: vec![offline_permission_mode_option(permission_mode)],
    }
}

#[cfg(test)]
mod catalog_option_tests {
    use super::*;

    #[test]
    fn catalog_advertises_permission_modes_before_a_live_session() {
        let catalog = catalog_from_models(Vec::new(), &Value::Null);
        let option = catalog
            .session_options
            .iter()
            .find(|option| option.id == MODE_OPTION)
            .expect("offline permission modes");
        assert_eq!(option.current, "default");
        assert_eq!(option.choices.len(), 5);
        assert!(
            option
                .choices
                .iter()
                .any(|choice| choice.value == "default")
        );
        assert!(!option.choices.iter().any(|choice| choice.value == "manual"));
        assert!(!option.choices.iter().any(|choice| choice.value == "auto"));
        assert!(
            option
                .choices
                .iter()
                .any(|choice| choice.value == "bypassPermissions"
                    && choice.label == "Bypass Permissions")
        );
        assert!(
            option
                .choices
                .iter()
                .any(|choice| choice.value == "plan" && choice.label == "Plan")
        );
        let manual = catalog_from_models(Vec::new(), &json!({"current_permission_mode": "manual"}));
        let manual_option = manual
            .session_options
            .iter()
            .find(|option| option.id == MODE_OPTION)
            .expect("manual offline permission modes");
        assert_eq!(manual_option.current, "manual");
        assert_eq!(manual_option.choices.len(), 5);
        assert!(
            manual_option
                .choices
                .iter()
                .any(|choice| choice.value == "manual")
        );
        assert!(
            !manual_option
                .choices
                .iter()
                .any(|choice| choice.value == "default")
        );
        let auto = catalog_from_models(Vec::new(), &json!({"current_permission_mode": "auto"}));
        let auto_option = auto
            .session_options
            .iter()
            .find(|option| option.id == MODE_OPTION)
            .expect("auto offline permission modes");
        assert_eq!(auto_option.current, "auto");
        assert_eq!(auto_option.choices.len(), 6);
        assert!(
            auto_option
                .choices
                .iter()
                .any(|choice| choice.value == "auto")
        );
        let bypass = catalog_from_models(
            Vec::new(),
            &json!({"current_permission_mode": "bypassPermissions"}),
        );
        let bypass_option = bypass
            .session_options
            .iter()
            .find(|option| option.id == MODE_OPTION)
            .expect("bypass offline permission modes");
        assert_eq!(bypass_option.current, "bypassPermissions");
        assert!(known_mode("acceptEdits"));
        assert!(known_mode("auto"));
        assert!(known_mode("bypassPermissions"));
        assert!(!known_mode("invented"));
    }
}

fn block(value: &Value) -> ContentBlock {
    match value["type"].as_str() {
        Some("text") => ContentBlock::Text(value["text"].as_str().unwrap_or_default().to_owned()),
        Some("thinking") => {
            ContentBlock::Thinking(value["thinking"].as_str().unwrap_or_default().to_owned())
        }
        Some("tool_use") => ContentBlock::ToolCall {
            id: value["id"].as_str().unwrap_or_default().to_owned(),
            name: value["name"].as_str().unwrap_or_default().to_owned(),
            arguments: value["input"].clone().into(),
            argument_buffer: String::new(),
        },
        Some("image") => ContentBlock::Image {
            mime_type: value["source"]["media_type"].as_str().map(str::to_owned),
            data: value["source"]["data"].as_str().map(str::to_owned),
        },
        _ => ContentBlock::Unknown(value.clone().into()),
    }
}

fn blocks(content: &Value) -> Vec<ContentBlock> {
    match content {
        Value::Array(items) => items.iter().map(block).collect(),
        Value::String(text) => vec![ContentBlock::Text(text.clone())],
        Value::Null => Vec::new(),
        other => vec![ContentBlock::Unknown(other.clone().into())],
    }
}

fn tool_results(frame: &Value) -> Vec<(String, bool, Vec<ContentBlock>, String)> {
    let Some(content) = frame["message"]["content"].as_array() else {
        return Vec::new();
    };
    content
        .iter()
        .filter(|item| item["type"] == "tool_result")
        .filter_map(|item| {
            let id = item["tool_use_id"].as_str()?.to_owned();
            Some((
                id,
                item["is_error"].as_bool().unwrap_or(false),
                crate::tools::result_blocks(&item["content"]),
                crate::tools::result_text(&item["content"]),
            ))
        })
        .collect()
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

fn counter(usage: &Value, key: &str) -> u64 {
    usage[key].as_u64().unwrap_or(0)
}

/// Absolute usage facts from one `result` frame. Per-model totals are explicit
/// source facts; this adapter never derives a total by adding a breakdown.
fn usage_snapshot(result: &Value, model: Option<&str>) -> Option<UsageSnapshot> {
    let usage = &result["usage"];
    if !usage.is_object() {
        return None;
    }
    let mut last = TokenUsage::default();
    last.input = counter(usage, "input_tokens");
    last.cached_input = counter(usage, "cache_read_input_tokens");
    last.cache_write_input = counter(usage, "cache_creation_input_tokens");
    last.output = counter(usage, "output_tokens");
    let mut total = TokenUsage::default();
    if let Some(models) = result["modelUsage"].as_object() {
        for entry in models.values() {
            total.input = total.input.saturating_add(
                counter(entry, "input_tokens")
                    .saturating_add(counter(entry, "cache_read_input_tokens")),
            );
            total.cached_input = total
                .cached_input
                .saturating_add(counter(entry, "cache_read_input_tokens"));
            total.cache_write_input = total
                .cache_write_input
                .saturating_add(counter(entry, "cache_creation_input_tokens"));
            total.output = total.output.saturating_add(counter(entry, "output_tokens"));
            total.total = total.total.saturating_add(
                counter(entry, "input_tokens")
                    .saturating_add(counter(entry, "cache_read_input_tokens"))
                    .saturating_add(counter(entry, "cache_creation_input_tokens"))
                    .saturating_add(counter(entry, "output_tokens")),
            );
        }
    }
    let mut snapshot = UsageSnapshot::default();
    snapshot.counters_available = Some(true);
    snapshot.last = last;
    snapshot.total = total;
    snapshot.context_tokens = context_tokens(usage);
    snapshot.provider = Some(MODEL_PROVIDER.into());
    snapshot.model = model.map(str::to_owned);
    snapshot.raw = usage.clone();
    Some(snapshot)
}

/// One native block maps to one neutral draft. The wire index is only for
/// correlation: a per-block assistant receipt always starts at local slot 0.
struct StreamBlock {
    message_id: String,
    index: u64,
    kind: StreamBlockKind,
    drafted: bool,
    stopped: bool,
}

enum StreamBlockKind {
    Text,
    Thinking,
    Tool(String, String),
}

impl StreamBlockKind {
    fn matches(&self, block: &ContentBlock) -> bool {
        match (self, block) {
            (Self::Text, ContentBlock::Text(_)) | (Self::Thinking, ContentBlock::Thinking(_)) => {
                true
            }
            (
                Self::Tool(id, name),
                ContentBlock::ToolCall {
                    id: call,
                    name: tool,
                    ..
                },
            ) => id == call && name == tool,
            _ => false,
        }
    }

    fn initial_delta(&self, content: &Value) -> Option<MessageDelta> {
        match self {
            Self::Text => Self::text_delta(&content["text"], false),
            Self::Thinking => Self::text_delta(&content["thinking"], true),
            Self::Tool(id, name) => Some(MessageDelta::ToolStart {
                index: 0,
                id: id.clone(),
                name: name.clone(),
            }),
        }
    }

    fn delta(&self, delta: &Value) -> Option<MessageDelta> {
        match (self, delta["type"].as_str()) {
            (Self::Text, Some("text_delta")) => Self::text_delta(&delta["text"], false),
            (Self::Thinking, Some("thinking_delta")) => Self::text_delta(&delta["thinking"], true),
            (Self::Tool(..), Some("input_json_delta")) => Some(MessageDelta::ToolArguments {
                index: 0,
                delta: delta["partial_json"].as_str()?.to_owned(),
            }),
            _ => None,
        }
    }

    fn text_delta(value: &Value, thinking: bool) -> Option<MessageDelta> {
        let delta = value.as_str()?.to_owned();
        if delta.is_empty() {
            return None;
        }
        Some(if thinking {
            MessageDelta::Thinking { index: 0, delta }
        } else {
            MessageDelta::Text { index: 0, delta }
        })
    }
}

/// Live session projection. Confirmed facts only; unknown frames stay evidence.
pub(crate) struct Projection {
    session: String,
    model: Option<String>,
    observed_message_model: Option<String>,
    permission_mode: Option<String>,
    manual_mode: bool,
    auto_mode: bool,
    effort: Option<ThinkingLevel>,
    settings_observed: bool,
    settings_revision: u64,
    commands: CommandInventory,
    command_revision: u64,
    models: Vec<AvailableModel>,
    turn_active: bool,
    streaming: bool,
    compacting: bool,
    aborted: bool,
    sequence: u64,
    usage_sequence: u64,
    stream_message_id: Option<String>,
    stream_block: Option<StreamBlock>,
    tools: HashMap<String, (String, ToolPresentation)>,
    announced_tools: HashSet<String>,
    pending_permissions: HashMap<String, String>,
    session_name: Option<String>,
    session_file: Option<PathBuf>,
    dropped: u64,
}

impl Projection {
    /// The adapter always knows the native session id before startup completes:
    /// it either minted one or was given an exact resume locator.
    pub(crate) fn new(session: String) -> Self {
        Self {
            session,
            model: None,
            observed_message_model: None,
            permission_mode: None,
            manual_mode: false,
            auto_mode: false,
            effort: None,
            settings_observed: false,
            settings_revision: 0,
            commands: CommandInventory::default(),
            command_revision: 0,
            models: Vec::new(),
            turn_active: false,
            streaming: false,
            compacting: false,
            aborted: false,
            sequence: 0,
            usage_sequence: 0,
            stream_message_id: None,
            stream_block: None,
            tools: HashMap::new(),
            announced_tools: HashSet::new(),
            pending_permissions: HashMap::new(),
            session_name: None,
            session_file: None,
            dropped: 0,
        }
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }

    pub(crate) fn models(&self) -> &[AvailableModel] {
        &self.models
    }

    pub(crate) fn commands(&self) -> &CommandInventory {
        &self.commands
    }

    pub(crate) fn set_session_file(&mut self, path: Option<PathBuf>) {
        self.session_file = path;
    }

    /// Abort evidence applies to the turn that was actually streaming. An abort
    /// while idle must not relabel a later terminal failure.
    pub(crate) fn set_aborted(&mut self) {
        if self.streaming {
            self.aborted = true;
        }
    }

    pub(crate) fn turn_active(&self) -> bool {
        self.turn_active
    }

    pub(crate) fn prompt_accepted(&mut self, frame: &Value) -> Vec<AgentEvent> {
        self.turn_active = true;
        self.streaming = true;
        // The CLI does not echo ordinary user prompts on the output stream.
        // Publish only after the input frame has been written successfully.
        let mut message = self.message(MessageRole::User, &frame["message"]["content"], frame);
        message.state = Some(ActivityState::Succeeded);
        vec![
            AgentEvent::Session(SessionEvent::AgentStart),
            AgentEvent::Session(SessionEvent::TurnStart),
            AgentEvent::Session(SessionEvent::MessageEnd { message }),
        ]
    }

    pub(crate) fn steer_accepted(&mut self, frame: &Value) -> Vec<AgentEvent> {
        // Mid-turn steering injects a user frame into the running turn without
        // starting a new turn or emitting a duplicate AgentStart/TurnStart.
        let mut message = self.message(MessageRole::User, &frame["message"]["content"], frame);
        message.state = Some(ActivityState::Succeeded);
        vec![AgentEvent::Session(SessionEvent::MessageEnd { message })]
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.sequence
    }

    fn message(&mut self, role: MessageRole, content: &Value, raw: &Value) -> NormalizedMessage {
        let content_blocks = blocks(content);
        let presentations = crate::tools::presentations_for_blocks(&content_blocks);
        let mut message = NormalizedMessage::new(role, content_blocks, raw.clone());
        message.producer_message_id = token(&raw["message"]["id"]).map(str::to_owned);
        message.observation_sequence = Some(self.next_sequence());
        message.model_identity = token(&raw["message"]["model"])
            .or(self.model.as_deref())
            .map(|model| (MODEL_PROVIDER.to_owned(), Some(model.to_owned())));
        message.context_tokens = context_tokens(&raw["message"]["usage"]);
        message.stop_reason = token(&raw["message"]["stop_reason"]).map(str::to_owned);
        message.tool_presentations = presentations;
        message
    }

    fn start_draft(message: &NormalizedMessage, events: &mut Vec<AgentEvent>) {
        let mut message = message.clone();
        message.blocks.clear();
        message.state = Some(ActivityState::Running);
        events.push(AgentEvent::Session(SessionEvent::MessageStart { message }));
    }

    fn stream_event(&mut self, raw: &Value, events: &mut Vec<AgentEvent>) {
        if token(&raw["parent_tool_use_id"]).is_some() {
            return;
        }
        let event = &raw["event"];
        let wire_id = token(&raw["api_message_id"]);
        if event["type"] == "message_start" {
            self.stream_block = None;
            self.stream_message_id = wire_id
                .or_else(|| token(&event["message"]["id"]))
                .map(str::to_owned);
            if let Some(model) = token(&event["message"]["model"]) {
                self.observed_message_model = Some(model.to_owned());
                if self.model.is_none() {
                    self.model = Some(model.to_owned());
                }
            }
            return;
        }
        let Some(id) = wire_id.or(self.stream_message_id.as_deref()) else {
            return;
        };
        if event["type"] == "message_stop" {
            if self
                .stream_block
                .as_ref()
                .is_some_and(|block| block.message_id == id)
            {
                self.stream_block = None;
            }
            if self.stream_message_id.as_deref() == Some(id) {
                self.stream_message_id = None;
            }
            return;
        }
        let Some(index) = event["index"].as_u64() else {
            return;
        };
        let delta = match event["type"].as_str() {
            Some("content_block_start") => {
                // If an older or interrupted producer has not confirmed the
                // previous block, keep its preview intact. The eventual
                // assistant receipt can still supply all consolidated blocks.
                if self.stream_block.as_ref().is_some_and(|active| {
                    active.message_id == id && (active.index == index || active.drafted)
                }) {
                    return;
                }
                let content = &event["content_block"];
                let kind = match content["type"].as_str() {
                    Some("text") => StreamBlockKind::Text,
                    Some("thinking") => StreamBlockKind::Thinking,
                    Some("tool_use") => {
                        let (Some(id), Some(name)) =
                            (token(&content["id"]), token(&content["name"]))
                        else {
                            return;
                        };
                        StreamBlockKind::Tool(id.to_owned(), name.to_owned())
                    }
                    _ => return,
                };
                let delta = kind.initial_delta(content);
                self.stream_block = Some(StreamBlock {
                    message_id: id.to_owned(),
                    index,
                    kind,
                    drafted: false,
                    stopped: false,
                });
                delta
            }
            Some("content_block_delta" | "content_block_stop") => {
                let Some(active) = self.stream_block.as_mut().filter(|block| {
                    block.message_id == id && block.index == index && !block.stopped
                }) else {
                    // A stop after its confirmed assistant block is expected.
                    return;
                };
                if event["type"] == "content_block_stop" {
                    active.stopped = true;
                    return;
                }
                active.kind.delta(&event["delta"])
            }
            _ => None,
        };
        if let Some(delta) = delta {
            let active = self.stream_block.as_mut().expect("delta for active block");
            if !active.drafted {
                active.drafted = true;
                let mut message =
                    NormalizedMessage::new(MessageRole::Assistant, vec![], raw.clone());
                message.producer_message_id = Some(active.message_id.clone());
                message.observation_sequence = Some(self.next_sequence());
                message.model_identity = self
                    .model
                    .as_ref()
                    .map(|model| (MODEL_PROVIDER.to_owned(), Some(model.clone())));
                Self::start_draft(&message, events);
            }
            events.push(AgentEvent::Session(SessionEvent::MessageUpdate { delta }));
        }
    }

    fn assistant(&mut self, raw: &Value, events: &mut Vec<AgentEvent>) {
        if token(&raw["parent_tool_use_id"]).is_some() || raw["message"]["role"] != "assistant" {
            return;
        }
        if let Some(model) = token(&raw["message"]["model"]) {
            self.observed_message_model = Some(model.to_owned());
            if self.model.is_none() {
                self.model = Some(model.to_owned());
            }
        }
        let mut message = self.message(MessageRole::Assistant, &raw["message"]["content"], raw);
        message.source_entry_id = token(&raw["uuid"]).map(str::to_owned);
        message.state = Some(ActivityState::Succeeded);
        let matches_active = self.stream_block.as_ref().is_some_and(|active| {
            message.producer_message_id.as_deref() == Some(active.message_id.as_str())
                && message
                    .content_blocks()
                    .first()
                    .is_some_and(|block| active.kind.matches(block))
        });
        let drafted = matches_active
            && self
                .stream_block
                .take()
                .is_some_and(|active| active.drafted);
        if !drafted && message.producer_message_id.is_some() {
            Self::start_draft(&message, events);
        }
        for block in message.content_blocks() {
            if let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
            {
                let presentation = message
                    .tool_presentations
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| crate::tools::presentation(name, &arguments.value()));
                self.tools
                    .insert(id.clone(), (name.clone(), presentation.clone()));
                // The assistant receipt owns complete input; partial JSON is only a preview.
                if self.announced_tools.insert(id.clone()) {
                    events.push(AgentEvent::Session(SessionEvent::ToolStart {
                        tool_call_id: id.clone(),
                        tool_name: name.clone(),
                        args: arguments.value().into_owned(),
                    }));
                    if !presentation.preview.is_empty() || presentation.target.is_some() {
                        events.push(AgentEvent::Session(SessionEvent::ToolPresentationUpdated {
                            tool_call_id: id.clone(),
                            tool_name: name.clone(),
                            presentation,
                        }));
                    }
                }
            }
        }
        events.push(AgentEvent::Session(SessionEvent::MessageEnd { message }));
    }

    fn user(&mut self, raw: &Value, events: &mut Vec<AgentEvent>) {
        if token(&raw["parent_tool_use_id"]).is_some() {
            return;
        }
        let results = tool_results(raw);
        if !results.is_empty() {
            let uuid = token(&raw["uuid"]).map(str::to_owned);
            for (idx, (id, is_error, blocks, text)) in results.into_iter().enumerate() {
                let state = if is_error {
                    ActivityState::Failed
                } else {
                    ActivityState::Succeeded
                };
                let known = self.tools.get(&id).cloned();
                let name = known
                    .as_ref()
                    .map_or_else(|| "tool".to_owned(), |(name, _)| name.clone());
                events.push(AgentEvent::Session(SessionEvent::ToolEnd {
                    state,
                    tool_call_id: id.clone(),
                    tool_name: name.clone(),
                    result: json!({"content": [{"type": "text", "text": text}]}),
                    is_error,
                    execution_duration: None,
                    projection: None,
                }));
                let mut message =
                    NormalizedMessage::new(MessageRole::ToolResult, blocks, raw.clone());
                message.source_entry_id = uuid.as_ref().map(|uuid| {
                    if idx == 0 {
                        uuid.clone()
                    } else {
                        format!("{uuid}#tool_result:{idx}")
                    }
                });
                message.observation_sequence = Some(self.next_sequence());
                message.tool_call_id = Some(id);
                message.tool_name = Some(name);
                message.is_error = is_error;
                message.state = Some(state);
                message.result_presentation = known.map(|(_, mut presentation)| {
                    presentation.state = Some(state);
                    presentation
                });
                events.push(AgentEvent::Session(SessionEvent::MessageEnd { message }));
            }
            return;
        }
        // Agent-originated user content is product context (slash-command output,
        // injected notices), never the prompt this client already displayed.
        let message = self.message(MessageRole::User, &raw["message"]["content"], raw);
        if message.blocks.is_empty() {
            return;
        }
        let mut message = message;
        if crate::history::is_synthetic_user_record(raw, &message.blocks) {
            message.visibility = MessageVisibility::Hidden;
        }
        message.annotation = true;
        message.title_eligible = false;
        message.state = Some(ActivityState::Succeeded);
        events.push(AgentEvent::Session(SessionEvent::MessageEnd { message }));
    }

    fn result(&mut self, raw: &Value, events: &mut Vec<AgentEvent>) {
        self.stream_message_id = None;
        self.stream_block = None;
        self.turn_active = false;
        self.streaming = false;
        self.compacting = false;
        if let Some(snapshot) = usage_snapshot(raw, self.model.as_deref()) {
            self.usage_sequence = self.usage_sequence.saturating_add(1);
            let mut snapshot = snapshot;
            snapshot.observation = Some(UsageObservation::new(
                format!("claude:{}", self.session),
                self.usage_sequence,
            ));
            events.push(AgentEvent::Session(SessionEvent::UsageUpdated(snapshot)));
        }
        if turn_failed(raw) && !self.aborted {
            let message = raw["result"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    token(&raw["subtype"])
                        .map(|subtype| format!("Claude Code turn ended: {subtype}"))
                })
                .unwrap_or_else(|| "Claude Code turn failed".into());
            events.push(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                code: "turn_failed".into(),
                detail: message,
            }));
        }
        self.aborted = false;
        events.push(AgentEvent::Session(SessionEvent::TurnEnd {
            raw: raw.clone(),
        }));
        events.push(AgentEvent::Session(SessionEvent::AgentEnd {
            will_retry: false,
        }));
        events.push(AgentEvent::Session(SessionEvent::AgentSettled));
    }

    fn init(&mut self, raw: &Value) -> Vec<AgentEvent> {
        if let Some(session) = token(&raw["session_id"])
            && session != self.session
        {
            if self.session.is_empty() {
                self.session = session.to_owned();
            } else {
                return vec![AgentEvent::ForeignSession];
            }
        }
        if let Some(model) = token(&raw["model"]) {
            let keep_existing = self
                .model
                .as_deref()
                .is_some_and(|existing| self.resolve_catalog_model(existing).is_some())
                && self.resolve_catalog_model(model).is_none();
            if !keep_existing {
                self.model = Some(model.to_owned());
            }
        }
        self.observe_mode(&raw["permissionMode"]);
        Vec::new()
    }

    fn status(&mut self, raw: &Value) {
        match raw["status"].as_str() {
            Some("requesting" | "streaming" | "thinking") => {
                self.streaming = true;
                self.compacting = false;
            }
            Some("compacting") => {
                self.compacting = true;
                self.streaming = true;
            }
            Some("idle") => {
                self.streaming = false;
                self.compacting = false;
            }
            _ => {}
        }
    }

    pub(crate) fn observe_mode(&mut self, mode: &Value) -> bool {
        if let Some(mode) = token(mode)
            && self.permission_mode.as_deref() != Some(mode)
        {
            // CLI generations call the interactive mode "manual" or "default".
            // Remember observed spellings across plan and edit mode changes.
            if matches!(mode, "manual" | "default") {
                self.manual_mode = mode == "manual";
            } else if mode == "auto" {
                self.auto_mode = true;
            }
            self.permission_mode = Some(mode.to_owned());
            self.settings_revision = self.settings_revision.saturating_add(1);
            return true;
        }
        false
    }

    pub(crate) fn observe_settings(&mut self, settings: &Value) -> bool {
        let model = token(&settings["applied"]["model"]);
        let effort = applied_effort(settings);
        let changed = model != self.model.as_deref() || effort != self.effort;
        if let Some(model) = model {
            self.model = Some(model.to_owned());
        }
        self.effort = effort;
        let was_observed = self.settings_observed;
        self.settings_observed = true;
        if changed {
            self.settings_revision = self.settings_revision.saturating_add(1);
        }
        changed || !was_observed
    }

    /// Observe a model confirmation without discarding the session's current
    /// effort when a control response does not carry an `applied` settings block.
    pub(crate) fn observe_model(&mut self, model: &str) -> bool {
        if self.model.as_deref() == Some(model) {
            return false;
        }
        self.model = Some(model.to_owned());
        self.settings_revision = self.settings_revision.saturating_add(1);
        true
    }

    /// Whether the observed model satisfies the requested model identifier.
    pub(crate) fn model_matches(&self, requested: &str) -> bool {
        if self.model.as_deref() == Some(requested) {
            return true;
        }
        if self
            .model
            .as_deref()
            .is_some_and(|current| strip_context_suffix(current) == strip_context_suffix(requested))
        {
            return true;
        }
        if let Some(current) = self.model.as_deref()
            && self
                .models
                .iter()
                .find(|model| model.id == requested)
                .is_some_and(|req_model| {
                    req_model
                        .metadata
                        .get("resolvedModel")
                        .and_then(token)
                        .is_some_and(|resolved| {
                            resolved == current
                                || strip_context_suffix(resolved) == strip_context_suffix(current)
                        })
                })
        {
            return true;
        }
        self.selected_model().is_some_and(|selected| {
            selected.id == requested
                || selected.metadata.get("resolvedModel").and_then(token) == Some(requested)
                || self
                    .resolve_catalog_model(requested)
                    .is_some_and(|req_model| req_model.id == selected.id)
        })
    }

    pub(crate) fn initialize(&mut self, response: &Value, steer: bool) -> Vec<AgentEvent> {
        if let Some(commands) = response["commands"].as_array() {
            let mut inventory = CommandInventory::default();
            for command in commands {
                let Some(name) = token(&command["name"]) else {
                    continue;
                };
                inventory.commands.push(AgentCommand {
                    name: name.to_owned(),
                    description: command["description"].as_str().map(str::to_owned),
                    input_hint: None,
                    source: "claude-code".into(),
                });
                if inventory.commands.len() > 4096 {
                    break;
                }
            }
            // Refresh and inspection read the agent's own files; steering is not
            // a native host channel, so it stays refused.
            inventory.subagents = SubagentCapabilities {
                refresh: true,
                inspect: true,
                steer,
            };
            self.command_revision = self.command_revision.saturating_add(1);
            inventory.revision = Some(self.command_revision);
            self.commands = inventory.normalized().unwrap_or_default();
        }
        if let Some(models) = response["models"].as_array() {
            self.models = models.iter().filter_map(model_from_wire).collect();
        }
        self.observe_mode(&response["current_permission_mode"]);
        let mut events = vec![AgentEvent::CommandsChanged(self.commands.clone())];
        if !self.models.is_empty() {
            events.push(AgentEvent::SelectionChanged(Box::new(self.selection())));
        }
        events
    }

    fn control_request(&mut self, raw: &Value, decoded: &mut Decoded) {
        let Some(request_id) = token(&raw["request_id"]) else {
            return;
        };
        let request = &raw["request"];
        let subtype = request["subtype"].as_str().unwrap_or_default();
        if subtype == "hook_callback" {
            decoded.hook = Some(HookCallback {
                request_id: request_id.to_owned(),
                agent_id: token(&request["input"]["agent_id"]).map(str::to_owned),
                agent_type: token(&request["input"]["agent_type"]).map(str::to_owned),
                tool_name: token(&request["input"]["tool_name"]).map(str::to_owned),
                tool_use_id: token(&request["tool_use_id"])
                    .or_else(|| token(&request["input"]["tool_use_id"]))
                    .map(str::to_owned),
            });
            return;
        }
        if subtype != "can_use_tool" {
            decoded
                .replies
                .push(unsupported_response(request_id, subtype));
            return;
        }
        let Some(tool_use_id) = token(&request["tool_use_id"]) else {
            decoded
                .replies
                .push(unsupported_response(request_id, subtype));
            return;
        };
        let tool_name = token(&request["tool_name"])
            .or_else(|| token(&request["display_name"]))
            .unwrap_or("tool")
            .to_owned();
        self.pending_permissions
            .insert(tool_use_id.to_owned(), request_id.to_owned());
        decoded.permission = Some(WirePermission {
            request_id: request_id.to_owned(),
            tool_name,
            input: request["input"].clone(),
            description: request["description"].as_str().map(str::to_owned),
        });
    }

    fn control_response(&mut self, raw: &Value, decoded: &mut Decoded) {
        let response = &raw["response"];
        let Some(request_id) = token(&response["request_id"]) else {
            return;
        };
        let result = if response["subtype"] == "success" {
            Ok(response["response"].clone())
        } else {
            Err(token(&response["error"])
                .unwrap_or("Claude Code rejected the request")
                .to_owned())
        };
        decoded.control = Some(ControlReply {
            request_id: request_id.to_owned(),
            response: result,
        });
    }

    pub(crate) fn raw_effort(&self) -> Option<&ThinkingLevel> {
        self.effort.as_ref()
    }

    fn resolve_catalog_model(&self, id: &str) -> Option<&AvailableModel> {
        let stripped = strip_context_suffix(id);
        let family = ["sonnet", "opus", "haiku"]
            .into_iter()
            .find(|alias| id.contains(&format!("-{alias}-")) || id.ends_with(&format!("-{alias}")));
        self.models
            .iter()
            .find(|model| model.id == id)
            .or_else(|| {
                self.models
                    .iter()
                    .find(|model| model.metadata.get("resolvedModel").and_then(token) == Some(id))
            })
            .or_else(|| {
                self.models
                    .iter()
                    .find(|model| strip_context_suffix(&model.id) == stripped)
            })
            .or_else(|| {
                self.models.iter().find(|model| {
                    model
                        .metadata
                        .get("resolvedModel")
                        .and_then(token)
                        .is_some_and(|resolved| strip_context_suffix(resolved) == stripped)
                })
            })
            .or_else(|| family.and_then(|alias| self.models.iter().find(|model| model.id == alias)))
    }

    pub(crate) fn selected_model(&self) -> Option<AvailableModel> {
        let id = self.model.as_deref()?;
        self.resolve_catalog_model(id)
            .cloned()
            .or_else(|| model_from_wire(&json!({"value": id})))
    }

    pub(crate) fn thinking_levels(&self) -> Vec<ThinkingLevel> {
        self.selected_model()
            .as_ref()
            .map(model_efforts)
            .unwrap_or_default()
    }

    fn mode_option(&self) -> Option<SessionOption> {
        let current = self.permission_mode.as_deref()?;
        // Report the actual mode, but only offer the supported setters.
        let choices = MODES
            .iter()
            .filter(|(id, _)| self.can_set_mode(id))
            .map(|(id, label)| mode_choice(id, label))
            .collect();
        Some(
            SessionOption::new(MODE_OPTION, "Permission Mode", current, choices)
                .with_details(None, Some("mode".into())),
        )
    }

    pub(crate) fn can_set_mode(&self, mode: &str) -> bool {
        self.permission_mode.is_some()
            && match mode {
                "manual" => self.manual_mode,
                "default" => !self.manual_mode,
                "auto" => self.auto_mode,
                _ => MODES.iter().any(|(id, _)| *id == mode),
            }
    }

    pub(crate) fn selection(&self) -> SessionSelection {
        let levels = self.thinking_levels();
        let model = self.selected_model();
        let effort = self.effort.clone().or_else(|| {
            self.settings_observed
                .then(|| default_effort(&levels, None))
                .flatten()
        });
        let settings = SessionSettingsFacts::discovered(
            self.settings_revision,
            self.models.clone(),
            model.is_some(),
            !levels.is_empty() && effort.is_some(),
        )
        .with_thinking_levels(levels)
        .with_options(self.mode_option().into_iter().collect());
        SessionSelection {
            session_id: self.session.clone(),
            model,
            thinking_level: effort,
            session_name: self.session_name.clone(),
            session_file: self
                .session_file
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            is_streaming: Some(self.streaming),
            is_compacting: Some(self.compacting),
            settings: Some(settings),
        }
    }

    pub(crate) fn forget_permission(&mut self, request: &str) {
        self.pending_permissions.retain(|_, id| id != request);
    }

    /// Permission settlement observed from the agent side, before any host answer.
    pub(crate) fn permission_settled(&mut self, raw: &Value) -> Option<AgentEvent> {
        let tool_use_id = token(&raw["tool_use_id"])?;
        // The product request id is the agent's own request id, not the tool call.
        let request = self.pending_permissions.remove(tool_use_id)?;
        Some(AgentEvent::PermissionSettled {
            request,
            timed_out: false,
        })
    }

    /// One frame in, product events out.
    pub(crate) fn frame(&mut self, raw: Value) -> Decoded {
        let mut decoded = Decoded::empty();
        match raw["type"].as_str() {
            Some("system") => match raw["subtype"].as_str() {
                Some("init") => decoded.events = self.init(&raw),
                Some("status") => {
                    self.status(&raw);
                    if self.observe_mode(&raw["permissionMode"]) {
                        decoded
                            .events
                            .push(AgentEvent::SelectionChanged(Box::new(self.selection())));
                    }
                }
                // CLI telemetry, not a thinking block or a lifecycle boundary.
                Some("thinking_tokens") => {}
                Some("permission_denied") => {
                    if let Some(event) = self.permission_settled(&raw) {
                        decoded.events.push(event);
                    }
                }
                Some("compact_boundary") => {
                    decoded
                        .events
                        .push(AgentEvent::Session(SessionEvent::CompactionObserved {
                            source_id: token(&raw["uuid"]).unwrap_or("claude-compaction").into(),
                            state: ActivityState::Succeeded,
                            raw: raw.clone(),
                        }))
                }
                _ => decoded.events.push(AgentEvent::Unknown {
                    origin: raw["subtype"]
                        .as_str()
                        .map(|subtype| format!("claude:system:{subtype}"))
                        .unwrap_or_else(|| "claude:system".into()),
                    raw,
                }),
            },
            Some("stream_event") => self.stream_event(&raw, &mut decoded.events),
            Some("assistant") => self.assistant(&raw, &mut decoded.events),
            Some("user") => self.user(&raw, &mut decoded.events),
            Some("result") => self.result(&raw, &mut decoded.events),
            Some("control_request") => self.control_request(&raw, &mut decoded),
            Some("control_response") => self.control_response(&raw, &mut decoded),
            Some(other) => decoded.events.push(AgentEvent::Unknown {
                origin: format!("claude:{other}"),
                raw,
            }),
            None => decoded.events.push(AgentEvent::Unknown {
                origin: "claude".into(),
                raw,
            }),
        }
        decoded
    }

    pub(crate) fn note_dropped(&mut self) {
        self.dropped = self.dropped.saturating_add(1);
    }

    /// Replace coalesced loss evidence with one bounded diagnostic.
    pub(crate) fn dropped_diagnostic(&mut self) -> Option<AgentEvent> {
        if self.dropped == 0 {
            return None;
        }
        let count = std::mem::take(&mut self.dropped);
        Some(AgentEvent::Diagnostic(AgentDiagnostic::DroppedOutput {
            count,
        }))
    }
}

/// Decoded response payloads for the operations this adapter serves.
pub(crate) fn response_for(operation: &SessionOperation, value: Value) -> AgentResponse {
    let payload = match operation {
        SessionOperation::SetModel => match model_from_wire(&json!({
            "value": value["model"],
            "displayName": value["model"],
        })) {
            Some(model) => ResponsePayload::Model(Ok(model)),
            None => ResponsePayload::Other,
        },
        _ => ResponsePayload::Ack,
    };
    AgentResponse {
        id: None,
        command: Some(operation.clone()),
        success: true,
        error: None,
        payload,
        selection_metadata: None,
        output: Some(value),
    }
}

pub(crate) fn invalid_response(operation: SessionOperation, error: String) -> AgentResponse {
    AgentResponse {
        id: None,
        command: Some(operation),
        success: false,
        error: Some(error),
        payload: ResponsePayload::Other,
        selection_metadata: None,
        output: None,
    }
}

pub(crate) fn selection_metadata(selection: &SessionSelection) -> SelectionMetadata {
    SelectionMetadata {
        session_id: Some(selection.session_id.clone()),
        name: Some(selection.session_name.clone()),
        file: selection.session_file.as_ref().map(PathBuf::from),
    }
}

#[cfg(test)]
mod tests {
    //! Wire normalization tests: real frame vocabulary, no network, no model.
    use morino_agent_protocol::{AgentEvent, ModelIdentity};
    use morino_domain::session::{
        PromptImage, activity::ActivityState, projection::ConversationState, tool::ToolCategory,
    };

    use super::*;

    fn frame(kind: &str, body: Value) -> Value {
        let mut base = json!({"type": kind});
        if let (Some(base), Value::Object(fields)) = (base.as_object_mut(), body) {
            base.extend(fields);
        }
        base
    }

    fn init(projection: &mut Projection) {
        let decoded = projection.frame(frame(
            "system",
            json!({
                "subtype": "init",
                "session_id": "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
                "model": "claude-sonnet-4-5",
                "permissionMode": "manual",
            }),
        ));
        assert!(decoded.events.is_empty());
    }

    fn initialize(projection: &mut Projection) -> Vec<AgentEvent> {
        let decoded = projection.frame(frame(
            "control_response",
            json!({
                "response": {
                    "subtype": "success",
                    "request_id": INITIALIZE_ID,
                    "response": {
                        "commands": [
                            {"name": "review", "description": "Review the diff"},
                            {"name": "review", "description": "Review the diff"}
                        ],
                        "models": [
                            {"value": "default", "displayName": "Default", "supportsEffort": true},
                            {"value": "sonnet", "displayName": "Sonnet"}
                        ]
                    }
                }
            }),
        ));
        assert_eq!(
            decoded.control.expect("initialize reply").request_id,
            INITIALIZE_ID
        );
        projection.initialize(
            &json!({
                "commands": [{"name": "review", "description": "Review the diff"}],
                "models": [
                    {"value": "default", "displayName": "Default", "supportsEffort": true},
                    {"value": "sonnet", "displayName": "Sonnet"}
                ]
            }),
            false,
        )
    }

    #[test]
    fn initialize_publishes_commands_and_models_once() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        assert_eq!(projection.session(), "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b");
        let events = initialize(&mut projection);
        assert!(matches!(
            &events[0],
            AgentEvent::CommandsChanged(inventory)
                if inventory.commands.len() == 1
                    && inventory.revision == Some(1)
                    && inventory.subagents.inspect
                    && inventory.subagents.refresh
                    && !inventory.subagents.steer
        ));
        // A registered steering callback is the only source of this capability.
        let mut steering = Projection::new("session".into());
        steering.initialize(&json!({}), true);
        let mut inventory = steering.commands().clone();
        inventory.subagents.steer = true;
        assert!(inventory.subagents.steer);
        assert!(matches!(
            &events[1],
            AgentEvent::SelectionChanged(selection)
                if selection.session_id == "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b"
        ));
        assert_eq!(projection.models().len(), 2);
        let catalog = catalog_from_models(projection.models().to_vec(), &Value::Null);
        assert_eq!(catalog.default.model.expect("default").id, "default");
    }

    #[test]
    fn assistant_frames_announce_a_draft_before_the_committed_message() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        let decoded = projection.frame(frame(
            "assistant",
            json!({
                "parent_tool_use_id": null,
                "message": {
                    "id": "msg_1",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "hello"}],
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 11, "output_tokens": 7, "cache_read_input_tokens": 3}
                }
            }),
        ));
        assert!(matches!(
            &decoded.events[0],
            AgentEvent::Session(SessionEvent::MessageStart { message })
                if message.producer_message_id.as_deref() == Some("msg_1")
                && message.blocks.is_empty()
        ));
        assert!(matches!(
            &decoded.events[1],
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.context_tokens == Some(14)
                && message.stop_reason.as_deref() == Some("end_turn")
        ));
        // A different assistant receipt may reuse the API message ID.
        let again = projection.frame(frame(
            "assistant",
            json!({
                "parent_tool_use_id": null,
                "message": {"id": "msg_1", "role": "assistant", "content": [{"type": "text", "text": "again"}]}
            }),
        ));
        assert_eq!(again.events.len(), 2);
    }

    #[test]
    fn a_block_stop_does_not_confirm_a_message_or_execute_a_tool() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        let stream = |event: Value| {
            frame(
                "stream_event",
                json!({"parent_tool_use_id": null, "api_message_id": "msg_2", "event": event}),
            )
        };
        let started = projection.frame(stream(
            json!({"type": "message_start", "message": {"id": "msg_2", "role": "assistant"}}),
        ));
        assert!(started.events.is_empty());
        projection.frame(stream(
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        ));
        let delta = projection.frame(stream(
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi"}}),
        ));
        assert!(matches!(
            &delta.events[1],
            AgentEvent::Session(SessionEvent::MessageUpdate {
                delta: MessageDelta::Text { delta, .. }
            }) if delta == "hi"
        ));
        let stopped = projection.frame(stream(json!({"type": "content_block_stop", "index": 0})));
        assert!(stopped.events.is_empty());
        projection.frame(frame(
            "assistant",
            json!({"message": {
                "id": "msg_2", "role": "assistant", "content": [{"type": "text", "text": "hi"}]
            }}),
        ));

        let tool = projection.frame(stream(json!({
            "type": "content_block_start",
            "index": 1,
            "content_block": {"type": "tool_use", "id": "call_1", "name": "Bash", "input": {}}
        })));
        assert!(matches!(
            &tool.events[1],
            AgentEvent::Session(SessionEvent::MessageUpdate {
                delta: MessageDelta::ToolStart { index: 0, .. }
            })
        ));
        projection.frame(stream(
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"command\":\"echo hi\"}"}}),
        ));
        assert!(
            projection
                .frame(stream(json!({"type": "content_block_stop", "index": 1})))
                .events
                .is_empty()
        );
        let end = projection.frame(frame(
            "assistant",
            json!({"message": {
                "id": "msg_2", "role": "assistant", "content": [{"type": "tool_use", "id": "call_1",
                    "name": "Bash", "input": {"command": "echo hi"}}]
            }}),
        ));
        assert!(matches!(
            &end.events[0],
            AgentEvent::Session(SessionEvent::ToolStart { tool_call_id, tool_name, args })
                if tool_call_id == "call_1" && tool_name == "Bash" && args["command"] == "echo hi"
        ));
        assert!(matches!(
            &end.events[1],
            AgentEvent::Session(SessionEvent::ToolPresentationUpdated { presentation, .. })
                if presentation.category == ToolCategory::Execute
        ));
        assert!(matches!(
            &end.events[2],
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if matches!(message.content_blocks(), [ContentBlock::ToolCall { id, .. }] if id == "call_1")
        ));

        let result = projection.frame(frame(
            "user",
            json!({
                "parent_tool_use_id": null,
                "message": {
                    "role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": "call_1", "is_error": false, "content": "hi"}]
                }
            }),
        ));
        assert!(matches!(
            &result.events[0],
            AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, tool_name, state, is_error, .. })
                if tool_call_id == "call_1"
                    && tool_name == "Bash"
                    && *state == ActivityState::Succeeded
                    && !*is_error
        ));
        assert!(matches!(
            &result.events[1],
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.role == MessageRole::ToolResult
                    && message.tool_call_id.as_deref() == Some("call_1")
                    && message.tool_name.as_deref() == Some("Bash")
                    && !message.is_error
                    && message.result_presentation.as_ref().is_some_and(|p| {
                        p.category == ToolCategory::Execute
                            && p.state == Some(ActivityState::Succeeded)
                    })
        ));
    }

    #[test]
    fn native_per_block_assistant_frames_keep_thinking_text_and_tool_in_order() {
        let mut projection = Projection::new("session".into());
        projection.prompt_accepted(&prompt_frame("hello", &[], "session"));
        let stream = |event: Value| {
            frame(
                "stream_event",
                json!({"api_message_id": "msg", "event": event}),
            )
        };
        let start = |index, content_block: Value| {
            stream(
                json!({"type": "content_block_start", "index": index, "content_block": content_block}),
            )
        };
        let stop = |index| stream(json!({"type": "content_block_stop", "index": index}));
        let assistant = |uuid, content: Value| {
            frame(
                "assistant",
                json!({"uuid": uuid, "message": {
                    "id": "msg", "role": "assistant", "content": [content], "stop_reason": null
                }}),
            )
        };
        let events: Vec<_> = [
            stream(json!({"type": "message_start", "message": {"id": "msg", "role": "assistant"}})),
            frame("system", json!({"subtype": "thinking_tokens", "tokens": 9})),
            start(0, json!({"type": "thinking", "thinking": ""})),
            stream(json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": "checking"}})),
            assistant(
                "thinking",
                json!({"type": "thinking", "thinking": "checking facts"}),
            ),
            stop(0),
            start(1, json!({"type": "text", "text": ""})),
            stream(json!({"type": "content_block_delta", "index": 1,
                "delta": {"type": "text_delta", "text": "Reading"}})),
            assistant("text", json!({"type": "text", "text": "Reading"})),
            stop(1),
            start(
                2,
                json!({"type": "tool_use", "id": "call", "name": "Read", "input": {}}),
            ),
            stream(json!({"type": "content_block_delta", "index": 2,
                "delta": {"type": "input_json_delta", "partial_json": "{\"file_path\":"}})),
            assistant(
                "tool",
                json!({"type": "tool_use", "id": "call", "name": "Read",
                "input": {"file_path": "README.md"}}),
            ),
            stop(2),
            stream(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}})),
            stream(json!({"type": "message_stop"})),
            frame(
                "user",
                json!({"message": {"role": "user", "content": [{
                    "type": "tool_result", "tool_use_id": "call", "content": "ok"
                }]}}),
            ),
            frame("result", json!({"subtype": "success", "is_error": false})),
        ]
        .into_iter()
        .flat_map(|raw| projection.frame(raw).events)
        .collect();
        // The neutral draft has one unkeyed update stream. Each native assistant
        // receipt settles its own slot-0 draft before the next block begins.
        let mut conversation = ConversationState::default();
        let mut step = Vec::new();
        for event in &events {
            if let AgentEvent::Session(event) = event {
                conversation.apply(event.clone());
            }
            match event {
                AgentEvent::Session(SessionEvent::MessageStart { .. }) => step.push("draft"),
                AgentEvent::Session(SessionEvent::MessageUpdate {
                    delta: MessageDelta::Thinking { index: 0, .. },
                }) => step.push("thinking delta"),
                AgentEvent::Session(SessionEvent::MessageUpdate {
                    delta: MessageDelta::Text { index: 0, .. },
                }) => step.push("text delta"),
                AgentEvent::Session(SessionEvent::MessageEnd { message }) => {
                    if message.role == MessageRole::ToolResult {
                        assert_eq!(message.tool_call_id.as_deref(), Some("call"));
                        assert_eq!(message.tool_name.as_deref(), Some("Read"));
                        step.push("tool result message");
                    } else {
                        assert_eq!(message.producer_message_id.as_deref(), Some("msg"));
                        step.push(match message.content_blocks() {
                            [ContentBlock::Thinking(text)] if text == "checking facts" => {
                                "thinking receipt"
                            }
                            [ContentBlock::Text(text)] if text == "Reading" => "text receipt",
                            [ContentBlock::ToolCall { id, .. }] if id == "call" => "tool receipt",
                            other => panic!("unexpected assistant blocks: {other:?}"),
                        });
                    }
                }
                AgentEvent::Session(SessionEvent::ToolStart { args, .. }) => {
                    assert_eq!(args["file_path"], "README.md");
                    step.push("tool start");
                }
                AgentEvent::Session(SessionEvent::ToolEnd { tool_call_id, .. }) => {
                    assert_eq!(tool_call_id, "call");
                    step.push("tool result");
                }
                AgentEvent::Session(SessionEvent::TurnEnd { .. }) => step.push("turn end"),
                AgentEvent::Unknown { origin, .. } => panic!("unexpected unknown frame: {origin}"),
                _ => {}
            }
        }
        assert!(conversation.streaming.is_none());
        assert!(conversation.suspended_streams.is_empty());
        assert_eq!(
            step,
            [
                "draft",
                "thinking delta",
                "thinking receipt",
                "draft",
                "text delta",
                "text receipt",
                "draft",
                "tool start",
                "tool receipt",
                "tool result",
                "tool result message",
                "turn end"
            ]
        );
    }

    #[test]
    fn a_turn_result_carries_absolute_usage_and_terminal_events() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        let first = projection.frame(frame(
            "result",
            json!({
                "subtype": "success",
                "is_error": false,
                "session_id": "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b",
                "usage": {"input_tokens": 5, "output_tokens": 2, "cache_read_input_tokens": 0},
                "modelUsage": {"claude-sonnet-4-5": {"input_tokens": 5, "output_tokens": 2}}
            }),
        ));
        assert!(matches!(
            &first.events[0],
            AgentEvent::Session(SessionEvent::UsageUpdated(snapshot))
                if snapshot.last.input == 5 && snapshot.counters_available == Some(true)
        ));
        assert!(matches!(
            &first.events[1],
            AgentEvent::Session(SessionEvent::TurnEnd { .. })
        ));
        assert!(matches!(
            &first.events[2],
            AgentEvent::Session(SessionEvent::AgentEnd { will_retry: false })
        ));
        assert!(matches!(
            &first.events[3],
            AgentEvent::Session(SessionEvent::AgentSettled)
        ));
        assert!(!projection.selection().is_streaming.unwrap_or(true));
    }

    #[test]
    fn an_interrupted_turn_is_not_reported_as_a_failure() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        projection.prompt_accepted(&prompt_frame("hello", &[], "session"));
        projection.set_aborted();
        let decoded = projection.frame(frame(
            "result",
            json!({"subtype": "error_during_execution", "is_error": true, "result": "interrupted"}),
        ));
        assert!(
            !decoded
                .events
                .iter()
                .any(|event| matches!(event, AgentEvent::Diagnostic(_)))
        );
        assert!(
            decoded
                .events
                .iter()
                .any(|event| matches!(event, AgentEvent::Session(SessionEvent::TurnEnd { .. })))
        );
    }

    #[test]
    fn permission_requests_are_delegated_and_unknown_requests_are_refused() {
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        init(&mut projection);
        let decoded = projection.frame(frame(
            "control_request",
            json!({
                "request_id": "req-1",
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": "Write",
                    "input": {"file_path": "/tmp/x"},
                    "description": "/tmp/x",
                    "tool_use_id": "call_9"
                }
            }),
        ));
        let permission = decoded.permission.expect("delegated decision");
        assert_eq!(permission.request_id, "req-1");
        assert_eq!(permission.tool_name, "Write");

        let denied = projection.frame(frame(
            "system",
            json!({"subtype": "permission_denied", "tool_use_id": "call_9", "tool_name": "Write"}),
        ));
        assert!(matches!(
            &denied.events[0],
            AgentEvent::PermissionSettled { request, timed_out: false } if request == "req-1"
        ));

        let unsupported = projection.frame(frame(
            "control_request",
            json!({"request_id": "req-2", "request": {"subtype": "mcp_message"}}),
        ));
        assert!(unsupported.permission.is_none());
        assert_eq!(unsupported.replies.len(), 1);
        assert_eq!(
            unsupported.replies[0]["response"]["error_code"],
            "unsupported_request"
        );
    }

    #[test]
    fn tool_boundaries_are_delegated_with_their_child_identity() {
        let mut projection = Projection::new("session".into());
        let decoded = projection.frame(frame(
            "control_request",
            json!({
                "request_id": "hook-1",
                "request": {
                    "subtype": "hook_callback",
                    "callback_id": STEER_CALLBACK_ID,
                    "input": {
                        "agent_id": "child-1",
                        "agent_type": "Explore",
                        "hook_event_name": "PreToolUse",
                        "tool_name": "Bash",
                        "tool_use_id": "call_child"
                    },
                    "tool_use_id": "call_child"
                }
            }),
        ));
        let hook = decoded.hook.expect("delegated boundary");
        assert_eq!(hook.request_id, "hook-1");
        assert_eq!(hook.agent_id.as_deref(), Some("child-1"));
        assert_eq!(hook.agent_type.as_deref(), Some("Explore"));
        assert_eq!(hook.tool_use_id.as_deref(), Some("call_child"));
        // No immediate reply: the worker decides using its steering queue.
        assert!(decoded.replies.is_empty());

        let answer = hook_response("hook-1", Some("User steer from Morino: more"));
        assert_eq!(
            answer["response"]["response"]["hookSpecificOutput"]["additionalContext"],
            "User steer from Morino: more"
        );
        let keep = hook_response("hook-1", None);
        assert!(
            keep["response"]["response"]
                .get("hookSpecificOutput")
                .is_none()
        );
        let register = hooks_frame();
        assert_eq!(
            register["request"]["hooks"]["PreToolUse"][0]["matcher"],
            "*"
        );
        assert_eq!(
            register["request"]["hooks"]["PreToolUse"][0]["hookCallbackIds"][0],
            STEER_CALLBACK_ID
        );
    }

    #[test]
    fn malformed_and_unknown_frames_stay_evidence() {
        assert!(decode_line("not json").is_err());
        assert!(decode_line("[]").is_err());
        assert!(decode_line("{\"type\":\"\"}").is_err());
        let mut projection = Projection::new("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into());
        let decoded = projection.frame(default_frame());
        assert!(matches!(
            &decoded.events[0],
            AgentEvent::Unknown { origin, .. } if origin == "claude:mystery"
        ));
        let hook = projection.frame(frame(
            "system",
            json!({"subtype": "hook_started", "hook_name": "SessionStart"}),
        ));
        assert!(matches!(
            &hook.events[0],
            AgentEvent::Unknown { origin, .. } if origin == "claude:system:hook_started"
        ));
    }

    fn default_frame() -> Value {
        json!({"type": "mystery", "payload": 1})
    }

    #[test]
    fn prompts_follow_the_agent_user_frame_shape() {
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: "AAAA".into(),
            display_name: None,
        };
        let frame = prompt_frame("hello", std::slice::from_ref(&image), "session-1");
        assert_eq!(frame["type"], "user");
        assert_eq!(frame["session_id"], "session-1");
        let content = frame["message"]["content"]
            .as_array()
            .expect("content array");
        assert_eq!(content[0]["text"], "hello");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "AAAA");
    }

    #[test]
    fn tool_result_text_prefers_text_blocks() {
        assert_eq!(crate::tools::result_text(&json!("plain")), "plain");
        assert_eq!(
            crate::tools::result_text(
                &json!([{"type": "text", "text": "a"}, {"type": "text", "text": "b"}])
            ),
            "a\nb"
        );
        assert_eq!(crate::tools::result_text(&json!(null)), "");
    }

    #[test]
    fn catalog_builds_capabilities_for_non_default_models_with_efforts_or_without_reasoning() {
        let models = [
            json!({
                "value": "default",
                "displayName": "Default",
                "supportsEffort": true,
                "supportedEffortLevels": ["low", "medium", "high"],
                "resolvedModel": "claude-sonnet-4-5"
            }),
            json!({
                "value": "opus",
                "displayName": "Opus",
                "supportsEffort": true,
                "supportedEffortLevels": ["low", "medium", "high", "max"]
            }),
            json!({
                "value": "haiku",
                "displayName": "Haiku",
                "supportsEffort": false
            }),
        ]
        .iter()
        .filter_map(model_from_wire)
        .collect();
        let settings = json!({
            "applied": { "model": "claude-sonnet-4-5", "effort": "high" }
        });
        let catalog = catalog_from_models(models, &settings);
        assert_eq!(catalog.capabilities.len(), 3);
        let opus = catalog
            .capabilities_of(&ModelIdentity::new("claude", "opus"))
            .expect("opus capability");
        assert_eq!(
            opus.levels,
            [
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ]
        );
        assert_eq!(opus.default_thinking, ThinkingLevel::High);
        let haiku = catalog
            .capabilities_of(&ModelIdentity::new("claude", "haiku"))
            .expect("haiku capability");
        assert_eq!(haiku.levels, [ThinkingLevel::Off]);
        assert_eq!(haiku.default_thinking, ThinkingLevel::Off);
    }

    #[test]
    fn effort_defaults_when_get_settings_omits_applied_effort_and_matches_family_alias() {
        let models = [
            json!({
                "value": "default",
                "displayName": "Default",
                "supportsEffort": true,
                "supportedEffortLevels": ["low", "medium", "high"]
            }),
            json!({
                "value": "sonnet",
                "displayName": "Sonnet",
                "supportsEffort": true,
                "supportedEffortLevels": ["low", "medium", "high"]
            }),
        ]
        .iter()
        .filter_map(model_from_wire)
        .collect();
        let catalog = catalog_from_models(models, &json!({"applied": {"model": "default"}}));
        assert_eq!(catalog.default.thinking, Some(ThinkingLevel::Medium));

        let mut projection = Projection::new("session".into());
        projection.initialize(
            &json!({
                "models": [
                    {
                        "value": "default",
                        "displayName": "Default",
                        "supportsEffort": true,
                        "supportedEffortLevels": ["low", "medium", "high"]
                    },
                    {
                        "value": "sonnet",
                        "displayName": "Sonnet",
                        "supportsEffort": true,
                        "supportedEffortLevels": ["low", "medium", "high"]
                    }
                ]
            }),
            false,
        );
        projection.observe_settings(&json!({"applied": {"model": "claude-sonnet-4-5"}}));
        let selected = projection.selection();
        assert_eq!(
            selected.model.as_ref().map(|m| m.id.as_str()),
            Some("sonnet")
        );
        assert_eq!(selected.thinking_level, Some(ThinkingLevel::Medium));
        assert!(selected.settings.unwrap().thinking_available);
    }

    #[test]
    fn routed_message_model_and_init_never_clobber_resolved_catalog_model() {
        let mut projection = Projection::new("session".into());
        projection.initialize(
            &json!({
                "current_permission_mode": "auto",
                "models": [
                    {
                        "value": "default",
                        "resolvedModel": "auto/deepseek-v4.1-flash[1m]",
                        "displayName": "Default",
                        "supportsEffort": true,
                        "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                    },
                    {
                        "value": "auto/deepseek-v4.1-flash[1m]",
                        "resolvedModel": "auto/deepseek-v4.1-flash[1m]",
                        "displayName": "DeepSeek V4.1 Flash",
                        "supportsEffort": true,
                        "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                    }
                ]
            }),
            false,
        );
        projection.observe_settings(&json!({
            "applied": { "model": "auto/deepseek-v4.1-flash[1m]", "effort": "high" }
        }));
        assert!(projection.model_matches("default"));
        assert!(projection.model_matches("auto/deepseek-v4.1-flash"));
        assert!(projection.can_set_mode("auto"));
        assert!(projection.can_set_mode("bypassPermissions"));

        // Upstream router rewrites message.model in init, stream_event, and assistant.
        projection.frame(frame(
            "system",
            json!({
                "subtype": "init",
                "session_id": "session",
                "model": "group/auto-deepseek-v4-1-flash",
                "permissionMode": "acceptEdits"
            }),
        ));
        projection.frame(frame(
            "stream_event",
            json!({
                "api_message_id": "msg_routed",
                "event": {
                    "type": "message_start",
                    "message": {
                        "id": "msg_routed",
                        "role": "assistant",
                        "model": "group/auto-deepseek-v4-1-flash"
                    }
                }
            }),
        ));
        let assistant = projection.frame(frame(
            "assistant",
            json!({
                "uuid": "a-routed",
                "message": {
                    "id": "msg_routed",
                    "role": "assistant",
                    "model": "group/auto-deepseek-v4-1-flash",
                    "content": [{"type": "text", "text": "ok"}],
                    "stop_reason": "end_turn"
                }
            }),
        ));
        assert!(assistant.events.iter().any(|ev| matches!(
            ev,
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.state == Some(ActivityState::Succeeded)
        )));
        assert_eq!(
            projection.thinking_levels(),
            [
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::Xhigh,
                ThinkingLevel::Max,
            ]
        );
        assert!(projection.selection().settings.unwrap().thinking_available);
    }

    #[test]
    fn live_synthetic_user_frames_are_hidden_while_real_prompts_stay_visible() {
        let mut projection = Projection::new("session".into());
        let interrupted = projection.frame(frame(
            "user",
            json!({
                "interruptedByCancel": true,
                "rowSource": "harness",
                "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}
            }),
        ));
        assert!(matches!(
            interrupted.events.as_slice(),
            [AgentEvent::Session(SessionEvent::MessageEnd { message })]
                if message.visibility == MessageVisibility::Hidden && !message.title_eligible
        ));

        let meta_img = projection.frame(frame(
            "user",
            json!({
                "isMeta": true,
                "message": {"role": "user", "content": [{"type": "text", "text": "[Image: source: /tmp/a.png]"}]}
            }),
        ));
        assert!(matches!(
            meta_img.events.as_slice(),
            [AgentEvent::Session(SessionEvent::MessageEnd { message })]
                if message.visibility == MessageVisibility::Hidden
        ));

        let accepted = projection.prompt_accepted(&prompt_frame("real question", &[], "session"));
        assert!(accepted.iter().any(|ev| matches!(
            ev,
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.role == MessageRole::User && message.visibility == MessageVisibility::Visible
        )));
    }

    #[test]
    fn formal_bfs_claude_multiturn_live_and_history_reconcile_without_duplication() {
        use morino_agent_protocol::verify::{StateModel, UiDeliveryOracle, explore_bfs};
        use morino_domain::session::conversation::HistoryApplyMode;

        const CANONICAL: [&str; 5] = [
            "first-q",
            "Thinking: think-1",
            "reply-1",
            "second-q",
            "reply-2",
        ];

        let disk_lines = [
            json!({"type":"user","uuid":"u1","parentUuid":null,"cwd":"/ws","sessionId":"s","timestamp":"2027-01-01T00:00:00Z","message":{"role":"user","content":[{"type":"text","text":"first-q"}]}}),
            json!({"type":"user","uuid":"meta1","parentUuid":"u1","cwd":"/ws","sessionId":"s","isMeta":true,"turnCompanion":true,"timestamp":"2027-01-01T00:00:00Z","message":{"role":"user","content":[{"type":"text","text":"[Image: source: /tmp/a.png]"}]}}),
            json!({"type":"assistant","uuid":"a1-th","parentUuid":"meta1","cwd":"/ws","sessionId":"s","version":"2.1.358","message":{"id":"m1","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"thinking","thinking":"think-1"}],"stop_reason":null}}),
            json!({"type":"assistant","uuid":"a1-tx","parentUuid":"a1-th","cwd":"/ws","sessionId":"s","version":"2.1.358","message":{"id":"m1","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"text","text":"reply-1"}],"stop_reason":"end_turn"}}),
            json!({"type":"system","subtype":"stop_hook_summary","uuid":"sys1","parentUuid":"a1-tx","cwd":"/ws","sessionId":"s","timestamp":"2027-01-01T00:00:01Z"}),
            json!({"type":"user","uuid":"int1","parentUuid":"sys1","cwd":"/ws","sessionId":"s","interruptedByCancel":true,"rowSource":"harness","timestamp":"2027-01-01T00:00:01Z","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}),
            json!({"type":"user","uuid":"u2","parentUuid":"int1","cwd":"/ws","sessionId":"s","timestamp":"2027-01-01T00:00:02Z","message":{"role":"user","content":[{"type":"text","text":"second-q"}]}}),
            json!({"type":"assistant","uuid":"a2-tx","parentUuid":"u2","cwd":"/ws","sessionId":"s","version":"2.1.358","message":{"id":"m2","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"text","text":"reply-2"}],"stop_reason":"end_turn"}}),
        ];

        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        struct State {
            live: u8,
            disk: u8,
            cursor: u8,
            reads: Vec<(bool, u8, u8)>,
        }

        #[derive(Clone, Debug)]
        enum Action {
            LiveNext,
            PersistNext,
            ReadIncremental,
            ReadFull,
        }

        let live_events_for = |proj: &mut Projection, idx: u8| -> Vec<AgentEvent> {
            match idx {
                0 => proj.prompt_accepted(&prompt_frame("first-q", &[], "s")),
                1 => proj
                    .frame(frame(
                        "assistant",
                        json!({"uuid":"a1-th","parent_tool_use_id":null,"message":{"id":"m1","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"thinking","thinking":"think-1"}],"stop_reason":null}}),
                    ))
                    .events,
                2 => proj
                    .frame(frame(
                        "assistant",
                        json!({"uuid":"a1-tx","parent_tool_use_id":null,"message":{"id":"m1","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"text","text":"reply-1"}],"stop_reason":null}}),
                    ))
                    .events,
                3 => proj.prompt_accepted(&prompt_frame("second-q", &[], "s")),
                4 => proj
                    .frame(frame(
                        "assistant",
                        json!({"uuid":"a2-tx","parent_tool_use_id":null,"message":{"id":"m2","role":"assistant","model":"group/auto-deepseek-v4-1-flash","content":[{"type":"text","text":"reply-2"}],"stop_reason":"end_turn"}}),
                    ))
                    .events,
                _ => unreachable!(),
            }
        };

        let disk_count = |live: u8| match live {
            0 => 0,
            1 => 2, // includes isMeta companion
            2 => 3,
            3 => 6, // includes stop_hook_summary and interruptedByCancel harness user record
            4 => 7,
            _ => 8,
        };

        let replay = |state: &State| -> Result<UiDeliveryOracle, String> {
            let mut proj = Projection::new("s".into());
            let mut oracle = UiDeliveryOracle::new();
            for step in 0..state.live {
                for ev in live_events_for(&mut proj, step) {
                    if let AgentEvent::Session(session_event) = ev {
                        oracle
                            .record_session_event(&session_event)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
            for &(is_full, start, end) in &state.reads {
                let raw = disk_lines[start as usize..end as usize]
                    .iter()
                    .map(|v| format!("{v}\n"))
                    .collect::<String>();
                let batch =
                    crate::history::decode(raw.as_bytes(), None).map_err(|e| e.to_string())?;
                oracle
                    .record_history_batch(
                        batch,
                        if is_full {
                            HistoryApplyMode::Full
                        } else {
                            HistoryApplyMode::Incremental
                        },
                    )
                    .map_err(|e| e.to_string())?;
                oracle
                    .assert_chronological_subsequence(&CANONICAL)
                    .map_err(|e| e.to_string())?;
            }
            oracle
                .assert_chronological_subsequence(&CANONICAL)
                .map_err(|e| e.to_string())?;
            Ok(oracle)
        };

        struct ClaudeModel<'a> {
            replay: &'a dyn Fn(&State) -> Result<UiDeliveryOracle, String>,
            disk_count: &'a dyn Fn(u8) -> u8,
        }

        impl StateModel for ClaudeModel<'_> {
            type State = State;
            type Action = Action;

            fn init_states(&self) -> Vec<Self::State> {
                vec![State {
                    live: 0,
                    disk: 0,
                    cursor: 0,
                    reads: Vec::new(),
                }]
            }

            fn actions(&self, s: &Self::State) -> Vec<Self::Action> {
                let mut actions = Vec::new();
                if s.live < 5 {
                    actions.push(Action::LiveNext);
                }
                if s.disk < (self.disk_count)(s.live) {
                    actions.push(Action::PersistNext);
                }
                if s.cursor < s.disk && s.reads.len() < 2 {
                    actions.push(Action::ReadIncremental);
                    if s.live == 5 && s.disk == 8 {
                        actions.push(Action::ReadFull);
                    }
                }
                actions
            }

            fn step(&self, s: &Self::State, action: &Self::Action) -> Self::State {
                let mut next = s.clone();
                match action {
                    Action::LiveNext => next.live += 1,
                    Action::PersistNext => next.disk += 1,
                    Action::ReadIncremental => {
                        next.reads.push((false, next.cursor, next.disk));
                        next.cursor = next.disk;
                    }
                    Action::ReadFull => {
                        next.reads.push((true, 0, next.disk));
                        next.cursor = next.disk;
                    }
                }
                next
            }

            fn check_invariants(&self, state: &Self::State) -> Result<(), String> {
                let _ = (self.replay)(state)?;
                Ok(())
            }
        }

        let model = ClaudeModel {
            replay: &replay,
            disk_count: &disk_count,
        };
        let report = explore_bfs(&model, 10_000)
            .expect("Claude multi-turn live/history interleavings converge cleanly");
        assert!(report.states_explored > 50);
    }

    #[test]
    fn formal_stateful_claude_ui_delivery_settings_and_timeline() {
        use morino_agent_protocol::{
            SessionIntent,
            verify::{UiDeliveryOracle, run_stateful_model},
        };
        use morino_domain::session::{
            conversation::HistoryApplyMode, settings::SessionOptionChange,
        };

        #[derive(Clone, Debug)]
        enum Op {
            Prompt,
            StreamRoutedAssistant,
            ReadHistory { full: bool },
            SetThinking(ThinkingLevel),
            SetMode(&'static str),
        }

        let executed = run_stateful_model(
            0..48,
            24,
            |rng, _| match rng.gen_range(5) {
                0 => Op::Prompt,
                1 => Op::StreamRoutedAssistant,
                2 => Op::ReadHistory {
                    full: rng.gen_bool(),
                },
                3 => Op::SetThinking(match rng.gen_range(3) {
                    0 => ThinkingLevel::Low,
                    1 => ThinkingLevel::High,
                    _ => ThinkingLevel::Off,
                }),
                _ => Op::SetMode(match rng.gen_range(4) {
                    0 => "default",
                    1 => "plan",
                    2 => "bypassPermissions",
                    _ => "auto",
                }),
            },
            |ops| {
                let mut proj = Projection::new("s".into());
                proj.initialize(
                    &json!({
                        "current_permission_mode": "auto",
                        "models": [{
                            "value": "default",
                            "resolvedModel": "auto/deepseek-v4.1-flash[1m]",
                            "displayName": "Default",
                            "supportsEffort": true,
                            "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"]
                        }]
                    }),
                    false,
                );
                proj.observe_settings(&json!({
                    "applied": { "model": "auto/deepseek-v4.1-flash[1m]", "effort": "high" }
                }));
                let mut oracle = UiDeliveryOracle::new();
                oracle
                    .record_selection(&proj.selection())
                    .map_err(|e| e.to_string())?;
                let mut transcript = Vec::<Value>::new();
                let mut turn = 0usize;
                for op in ops {
                    match op {
                        Op::Prompt => {
                            turn += 1;
                            let text = format!("prompt-{turn}");
                            let frame = prompt_frame(&text, &[], "s");
                            for ev in proj.prompt_accepted(&frame) {
                                if let AgentEvent::Session(session_event) = ev {
                                    oracle
                                        .record_session_event(&session_event)
                                        .map_err(|e| e.to_string())?;
                                }
                            }
                            transcript.push(json!({
                                "type": "user",
                                "uuid": format!("u-{turn}"),
                                "parentUuid": Value::Null,
                                "message": {"role": "user", "content": [{"type": "text", "text": text}]}
                            }));
                        }
                        Op::StreamRoutedAssistant => {
                            turn += 1;
                            let uuid = format!("a-{turn}");
                            let text = format!("reply-{turn}");
                            let msg_id = format!("msg-{turn}");
                            let start = proj.frame(frame(
                                "stream_event",
                                json!({
                                    "api_message_id": msg_id,
                                    "event": {
                                        "type": "message_start",
                                        "message": {"id": msg_id, "role": "assistant", "model": "group/auto-deepseek-v4-1-flash"}
                                    }
                                }),
                            ));
                            let end = proj.frame(frame(
                                "assistant",
                                json!({
                                    "uuid": uuid,
                                    "message": {
                                        "id": msg_id,
                                        "role": "assistant",
                                        "model": "group/auto-deepseek-v4-1-flash",
                                        "content": [{"type": "text", "text": text}],
                                        "stop_reason": "end_turn"
                                    }
                                }),
                            ));
                            for ev in start.events.into_iter().chain(end.events) {
                                if let AgentEvent::Session(session_event) = ev {
                                    oracle
                                        .record_session_event(&session_event)
                                        .map_err(|e| e.to_string())?;
                                }
                            }
                            oracle
                                .record_selection(&proj.selection())
                                .map_err(|e| e.to_string())?;
                            transcript.push(json!({
                                "type": "assistant",
                                "uuid": uuid,
                                "parentUuid": Value::Null,
                                "version": "2.1.358",
                                "message": {
                                    "id": msg_id,
                                    "role": "assistant",
                                    "model": "group/auto-deepseek-v4-1-flash",
                                    "content": [{"type": "text", "text": text}],
                                    "stop_reason": "end_turn"
                                }
                            }));
                        }
                        Op::ReadHistory { full } => {
                            let raw = transcript
                                .iter()
                                .map(|v| format!("{v}\n"))
                                .collect::<String>();
                            let batch = crate::history::decode(raw.as_bytes(), None)
                                .map_err(|e| e.to_string())?;
                            oracle
                                .record_history_batch(
                                    batch,
                                    if *full {
                                        HistoryApplyMode::Full
                                    } else {
                                        HistoryApplyMode::Incremental
                                    },
                                )
                                .map_err(|e| e.to_string())?;
                        }
                        Op::SetThinking(level) => {
                            let ok = proj.thinking_levels().contains(level);
                            if ok {
                                proj.observe_settings(&json!({
                                    "applied": {
                                        "model": "auto/deepseek-v4.1-flash[1m]",
                                        "effort": level.as_str()
                                    }
                                }));
                            }
                            oracle
                                .record_setting_intent_outcome(
                                    &SessionIntent::SetThinking {
                                        level: level.clone(),
                                    },
                                    ok,
                                )
                                .map_err(|e| e.to_string())?;
                            oracle
                                .record_selection(&proj.selection())
                                .map_err(|e| e.to_string())?;
                        }
                        Op::SetMode(mode) => {
                            let ok = proj.can_set_mode(mode);
                            if ok {
                                proj.observe_mode(&json!(mode));
                            }
                            oracle
                                .record_setting_intent_outcome(
                                    &SessionIntent::SetOption(SessionOptionChange::new(
                                        MODE_OPTION,
                                        *mode,
                                    )),
                                    ok,
                                )
                                .map_err(|e| e.to_string())?;
                            oracle
                                .record_selection(&proj.selection())
                                .map_err(|e| e.to_string())?;
                        }
                    }
                }
                Ok(())
            },
        )
        .expect("stateful Claude UI delivery properties hold");
        assert_eq!(executed, 48);
    }

    #[test]
    fn mid_turn_steer_emits_no_duplicate_turn_start_and_reconciles_ui() {
        use morino_agent_protocol::verify::UiDeliveryOracle;
        use morino_domain::session::conversation::HistoryApplyMode;

        let mut proj = Projection::new("s".into());
        proj.initialize(&json!({ "models": [] }), false);
        assert!(!proj.turn_active());

        let mut oracle = UiDeliveryOracle::new();

        // Turn 1 starts.
        let p1 = prompt_frame("first", &[], "s");
        let p1_events = proj.prompt_accepted(&p1);
        assert!(proj.turn_active());
        assert_eq!(
            p1_events
                .iter()
                .filter(|ev| matches!(
                    ev,
                    AgentEvent::Session(SessionEvent::AgentStart | SessionEvent::TurnStart)
                ))
                .count(),
            2
        );
        for ev in p1_events {
            if let AgentEvent::Session(session_event) = ev {
                oracle
                    .record_session_event(&session_event)
                    .expect("prompt event satisfies UI oracle");
            }
        }

        // Mid-turn status: idle before `result` must NOT clear `turn_active`.
        let _ = proj.frame(frame("system", json!({ "subtype": "status", "status": "idle" })));
        assert!(proj.turn_active());

        // Mid-turn steer emits only MessageEnd(User) — no duplicate AgentStart/TurnStart.
        let steer = prompt_frame("redirect now", &[], "s");
        let steer_events = proj.steer_accepted(&steer);
        assert_eq!(steer_events.len(), 1);
        assert!(matches!(
            &steer_events[0],
            AgentEvent::Session(SessionEvent::MessageEnd { message })
                if message.role == MessageRole::User && message.plain_text() == "redirect now"
        ));
        for ev in steer_events {
            if let AgentEvent::Session(session_event) = ev {
                oracle
                    .record_session_event(&session_event)
                    .expect("steer event satisfies UI oracle");
            }
        }

        // Assistant responds to steered prompt and single result settles the turn.
        let reply = proj.frame(frame(
            "assistant",
            json!({
                "uuid": "a-steer",
                "message": {
                    "id": "msg-steer",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [
                        { "type": "thinking", "thinking": "switching focus" },
                        { "type": "text", "text": "redirected reply" }
                    ],
                    "stop_reason": "end_turn"
                }
            }),
        ));
        for ev in reply.events {
            if let AgentEvent::Session(session_event) = ev {
                oracle
                    .record_session_event(&session_event)
                    .expect("assistant event satisfies UI oracle");
            }
        }
        let settled = proj.frame(frame(
            "result",
            json!({
                "subtype": "success",
                "is_error": false,
                "result": "redirected reply",
                "usage": { "input_tokens": 5, "output_tokens": 3 }
            }),
        ));
        assert!(!proj.turn_active());
        assert_eq!(
            settled
                .events
                .iter()
                .filter(|ev| matches!(ev, AgentEvent::Session(SessionEvent::AgentSettled)))
                .count(),
            1
        );
        for ev in settled.events {
            if let AgentEvent::Session(session_event) = ev {
                oracle
                    .record_session_event(&session_event)
                    .expect("settled event satisfies UI oracle");
            }
        }

        let transcript = [
            json!({
                "type": "user",
                "uuid": "u-1",
                "parentUuid": Value::Null,
                "message": { "role": "user", "content": [{ "type": "text", "text": "first" }] }
            }),
            json!({
                "type": "user",
                "uuid": "u-steer",
                "parentUuid": "u-1",
                "message": { "role": "user", "content": [{ "type": "text", "text": "redirect now" }] }
            }),
            json!({
                "type": "assistant",
                "uuid": "a-steer",
                "parentUuid": "u-steer",
                "message": {
                    "id": "msg-steer",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [
                        { "type": "thinking", "thinking": "switching focus" },
                        { "type": "text", "text": "redirected reply" }
                    ],
                    "stop_reason": "end_turn"
                }
            }),
        ]
        .iter()
        .map(|entry| format!("{entry}\n"))
        .collect::<String>();
        let batch = crate::history::decode(transcript.as_bytes(), None).expect("decoded history");
        oracle
            .record_history_batch(batch, HistoryApplyMode::Full)
            .expect("full history reconciles steered turn cleanly");
        oracle
            .assert_chronological_subsequence(&[
                "first",
                "redirect now",
                "Thinking: switching focus",
                "redirected reply",
            ])
            .expect("steered turn stays strictly ordered without duplicate bodies");
    }
}

//! Agent discovery and session orchestration tools exposed via MCP.
use std::{
    collections::{BTreeSet, HashMap},
    thread,
    time::{Duration, Instant},
};

use morino_api::{
    BackendHandle, Command, CommandResult, ErrorCode, Query, QueryResult, RequestHandle,
    RequestPoll, SessionKey, WorkspaceKey,
    commands::{InitialModel, ModelChoice, PromptMode, SessionInitialState, ThinkingChoice},
};
use morino_domain::{
    SessionId,
    session::{
        conversation::TimelineItem,
        message::{ContentBlock, MessageVisibility},
        settings::SessionOptionChange,
    },
    workspace::ClientFormFactor,
};
use morino_wire::host_agents::{WireAgentPreset, WireAgentProbeStatus, WireSessionAgentConfig};
use serde_json::{Value, json};

use super::{
    ToolError, optional_string, optional_u64, require_string,
    tokens::{MAX_ORCHESTRATION_DEPTH, SessionToolGrant, TokenRegistry},
    workspace_tools::{load_registry, resolve_workspace_key},
};
use crate::backend::state::DaemonState;

const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_MESSAGE_CHARS: usize = 4_000;

fn wait_request<T: Clone>(handle: RequestHandle<T>, deadline: Instant) -> Result<T, ToolError> {
    loop {
        match handle.try_poll() {
            Ok(RequestPoll::Ready(result)) => return result.map_err(Into::into),
            Ok(RequestPoll::Pending) => {}
            Err(error) if error.code == ErrorCode::Busy => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(ToolError::new("timed out waiting for backend request"));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn probe_status_label(status: WireAgentProbeStatus) -> &'static str {
    match status {
        WireAgentProbeStatus::Ready => "ready",
        WireAgentProbeStatus::Unavailable => "unavailable",
        WireAgentProbeStatus::Unknown => "unknown",
    }
}

fn session_agent_usable(agent: &WireSessionAgentConfig) -> bool {
    agent.enabled && agent.probe.status != WireAgentProbeStatus::Unavailable
}

fn resolve_profile<'a>(
    presets: &'a [WireAgentPreset],
    raw: &str,
) -> Result<&'a WireAgentPreset, ToolError> {
    if let Some(exact) = presets.iter().find(|preset| preset.id == raw) {
        return Ok(exact);
    }
    let lowered = raw.to_ascii_lowercase();
    let matches: Vec<_> = presets
        .iter()
        .filter(|preset| preset.name.to_ascii_lowercase() == lowered)
        .collect();
    match matches.as_slice() {
        [single] => Ok(single),
        [] => Err(ToolError::new(format!("unknown agent profile: {raw}"))),
        _ => Err(ToolError::new(format!(
            "agent profile name '{raw}' is ambiguous; pass the profile id"
        ))),
    }
}

fn resolve_session_key_and_workspace(
    state: &DaemonState,
    grant: &SessionToolGrant,
    session_id_raw: &str,
    explicit_workspace: Option<&str>,
) -> Result<(WorkspaceKey, SessionKey), ToolError> {
    let snapshot = load_registry(state)?;
    let session_id = SessionId::new(session_id_raw.to_owned());
    let workspace = if explicit_workspace.is_some() {
        resolve_workspace_key(state, &snapshot, grant, explicit_workspace)?
    } else if let Some(found) = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.session_ids.contains(&session_id))
    {
        WorkspaceKey {
            backend: state.backend_id(),
            workspace: found.id.clone(),
        }
    } else {
        grant.workspace.clone()
    };
    let key = SessionKey {
        workspace: workspace.clone(),
        session: session_id,
    };
    Ok((workspace, key))
}

fn query_session_opening_if_needed(
    handle: &BackendHandle,
    session_key: &SessionKey,
    deadline: Instant,
) -> Result<morino_api::snapshots::SessionSnapshot, ToolError> {
    let first = handle
        .query(Query::Session {
            session: session_key.clone(),
        })
        .map_err(ToolError::from)?;
    match wait_request(first, deadline) {
        Ok(QueryResult::Session(snapshot)) => Ok(*snapshot),
        Ok(other) => Err(ToolError::new(format!(
            "unexpected session query result: {other:?}"
        ))),
        Err(err) if err.message.contains("not open") => {
            let open_handle = handle
                .command(Command::OpenSession {
                    session: session_key.clone(),
                })
                .map_err(ToolError::from)?;
            let _ = wait_request(open_handle, deadline)?;
            let retry = handle
                .query(Query::Session {
                    session: session_key.clone(),
                })
                .map_err(ToolError::from)?;
            match wait_request(retry, deadline)? {
                QueryResult::Session(snapshot) => Ok(*snapshot),
                other => Err(ToolError::new(format!(
                    "unexpected session query result: {other:?}"
                ))),
            }
        }
        Err(err) => Err(err),
    }
}

fn truncate_chars(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let end = text.floor_char_boundary(max_bytes);
    format!("{}...(truncated)", &text[..end])
}

pub(super) fn list_agents(
    state: &DaemonState,
    grant: &SessionToolGrant,
) -> Result<Value, ToolError> {
    let snapshot = state.agents_config.snapshot();
    let agents: Vec<Value> = snapshot
        .session_agents
        .iter()
        .filter(|agent| agent.enabled)
        .map(|agent| {
            json!({
                "id": agent.id,
                "label": agent.label,
                "kind": agent.kind,
                "protocol": agent.protocol,
                "supports_system_prompt": agent.supports_system_prompt,
                "probe_status": probe_status_label(agent.probe.status),
                "probe_version": agent.probe.version,
                "ready": agent.probe.status == WireAgentProbeStatus::Ready,
                "available": session_agent_usable(agent),
            })
        })
        .collect();
    let profiles: Vec<Value> = snapshot
        .presets
        .iter()
        .map(|preset| {
            let agent_available = snapshot
                .session_agents
                .iter()
                .find(|agent| agent.id == preset.agent)
                .is_some_and(session_agent_usable);
            json!({
                "id": preset.id,
                "name": preset.name,
                "agent": preset.agent,
                "model": preset.model,
                "thinking": preset.thinking,
                "mode": preset.mode,
                "when_to_use": preset.when_to_use,
                "has_system_prompt": !preset.system_prompt.trim().is_empty(),
                "is_default": preset.is_default,
                "agent_available": agent_available,
            })
        })
        .collect();
    Ok(json!({
        "agents": agents,
        "profiles": profiles,
        "orchestration": {
            "current_depth": grant.depth,
            "max_depth": MAX_ORCHESTRATION_DEPTH,
            "can_spawn_sessions": grant.depth < MAX_ORCHESTRATION_DEPTH,
        }
    }))
}

pub(super) fn create_session(
    state: &DaemonState,
    tokens: &TokenRegistry,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    if grant.depth >= MAX_ORCHESTRATION_DEPTH {
        return Err(ToolError::new(format!(
            "maximum agent orchestration nesting depth ({MAX_ORCHESTRATION_DEPTH}) reached"
        )));
    }
    let explicit_workspace = optional_string(arguments, "workspace_id")?;
    let explicit_agent = optional_string(arguments, "agent")?;
    let explicit_profile = optional_string(arguments, "profile")?;
    let title = optional_string(arguments, "title")?;
    let explicit_model = optional_string(arguments, "model")?;
    let explicit_thinking = optional_string(arguments, "thinking")?;
    let explicit_mode = optional_string(arguments, "mode")?;
    let prompt = optional_string(arguments, "prompt")?;

    let registry_snapshot = load_registry(state)?;
    let target_workspace = resolve_workspace_key(
        state,
        &registry_snapshot,
        grant,
        explicit_workspace.as_deref(),
    )?;
    let agents_snapshot = state.agents_config.snapshot();

    let matched_profile = match explicit_profile.as_deref() {
        Some(raw) => Some(resolve_profile(&agents_snapshot.presets, raw)?),
        None => None,
    };

    let selected_agent_id = if let Some(agent) = explicit_agent {
        agent
    } else if let Some(profile) = matched_profile {
        profile.agent.clone()
    } else if let Some(default_preset) = agents_snapshot.presets.iter().find(|p| p.is_default)
        && agents_snapshot
            .session_agents
            .iter()
            .any(|agent| agent.id == default_preset.agent && session_agent_usable(agent))
    {
        default_preset.agent.clone()
    } else {
        agents_snapshot
            .session_agents
            .iter()
            .find(|agent| session_agent_usable(agent))
            .map(|agent| agent.id.clone())
            .ok_or_else(|| ToolError::new("no enabled available session agent found"))?
    };

    let Some(agent_cfg) = agents_snapshot
        .session_agents
        .iter()
        .find(|agent| agent.id == selected_agent_id)
    else {
        return Err(ToolError::new(format!(
            "unknown session agent: {selected_agent_id}"
        )));
    };
    if !agent_cfg.enabled {
        return Err(ToolError::new(format!(
            "session agent '{selected_agent_id}' is disabled"
        )));
    }
    if agent_cfg.probe.status == WireAgentProbeStatus::Unavailable {
        return Err(ToolError::new(format!(
            "session agent '{selected_agent_id}' is unavailable"
        )));
    }

    let model = explicit_model.or_else(|| {
        matched_profile
            .map(|preset| preset.model.trim())
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    });
    let thinking = explicit_thinking.or_else(|| {
        matched_profile
            .map(|preset| preset.thinking.trim())
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    });
    let mode = explicit_mode.or_else(|| {
        matched_profile
            .map(|preset| preset.mode.trim())
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    });

    let mut initial = SessionInitialState {
        agent: Some(selected_agent_id.clone()),
        name: title.clone(),
        ..Default::default()
    };
    if let Some(model_raw) = model {
        let (provider, id) = match model_raw.split_once('/') {
            Some((provider, id)) if !provider.is_empty() && !id.is_empty() => {
                (provider.to_owned(), id.to_owned())
            }
            _ => (selected_agent_id.clone(), model_raw.clone()),
        };
        initial.model = Some(InitialModel {
            identity: ModelChoice::new(provider, id.clone()),
            name: id,
            reasoning: false,
        });
    }
    if let Some(thinking_raw) = thinking {
        initial.thinking = Some(ThinkingChoice(thinking_raw));
    }
    if let Some(mode_raw) = mode {
        initial
            .options
            .push(SessionOptionChange::new("mode", mode_raw));
    }

    let handle = state.acquire_internal_handle(&target_workspace, ACQUIRE_TIMEOUT)?;
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let create_handle = handle
        .command(Command::CreateSessionInitialized {
            workspace: target_workspace.clone(),
            initial,
        })
        .map_err(ToolError::from)?;
    let session_key = match wait_request(create_handle, deadline)? {
        CommandResult::SessionCreated(key) => key,
        other => {
            return Err(ToolError::new(format!(
                "unexpected session creation response: {other:?}"
            )));
        }
    };

    let child_depth = grant.depth.saturating_add(1);
    tokens.register_spawned_session(&session_key.workspace, &session_key.session, child_depth);
    state
        .surface
        .on_session_opened(&session_key, title.clone(), false);

    let mut system_prompt_applied = false;
    let mut prompt_dispatched = false;
    let mut request_id: Option<String> = None;
    if let Some(prompt_text) = prompt {
        let effective_prompt = if let Some(profile) = matched_profile
            && !profile.system_prompt.trim().is_empty()
        {
            system_prompt_applied = true;
            format!(
                "[Profile instructions: {}]\n{}\n\n[Task]\n{}",
                profile.name,
                profile.system_prompt.trim(),
                prompt_text
            )
        } else {
            prompt_text
        };
        let prompt_handle = handle
            .command(Command::Prompt {
                session: session_key.clone(),
                text: effective_prompt,
                mode: PromptMode::Prompt,
            })
            .map_err(ToolError::from)?;
        match wait_request(prompt_handle, Instant::now() + REQUEST_TIMEOUT)? {
            CommandResult::Delivered(receipt) => {
                prompt_dispatched = true;
                request_id = Some(format!("{:?}", receipt.request));
            }
            other => {
                return Err(ToolError::new(format!(
                    "unexpected prompt delivery response: {other:?}"
                )));
            }
        }
    }

    Ok(json!({
        "session_id": session_key.session.0,
        "workspace_id": session_key.workspace.workspace.as_str(),
        "agent": selected_agent_id,
        "profile_id": matched_profile.map(|profile| profile.id.as_str()),
        "profile_name": matched_profile.map(|profile| profile.name.as_str()),
        "title": title,
        "depth": child_depth,
        "system_prompt_applied": system_prompt_applied,
        "prompt_dispatched": prompt_dispatched,
        "request_id": request_id,
    }))
}

pub(super) fn list_sessions(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let explicit_workspace = optional_string(arguments, "workspace_id")?;
    let registry_snapshot = load_registry(state)?;
    let target_workspace = resolve_workspace_key(
        state,
        &registry_snapshot,
        grant,
        explicit_workspace.as_deref(),
    )?;
    let definition = registry_snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.id == target_workspace.workspace);
    let surface = state.surface.snapshot(ClientFormFactor::Desktop);
    let open_tabs: BTreeSet<String> = surface
        .workspaces
        .get(&target_workspace.workspace)
        .map(|ws| {
            ws.tabs
                .iter()
                .filter_map(|tab| match &tab.key {
                    morino_domain::workspace::SyncedTabKey::Session { session } => {
                        Some(session.0.clone())
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    let handle = state.acquire_internal_handle(&target_workspace, ACQUIRE_TIMEOUT)?;
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let discover_handle = handle
        .query(Query::DiscoverSessions {
            workspace: target_workspace.clone(),
        })
        .map_err(ToolError::from)?;
    let discovered = match wait_request(discover_handle, deadline)? {
        QueryResult::Sessions(records) => records,
        other => {
            return Err(ToolError::new(format!(
                "unexpected discover sessions result: {other:?}"
            )));
        }
    };

    let mut sessions_by_id: HashMap<String, Value> = HashMap::new();
    for record in discovered {
        let id = record.key.session.0.clone();
        let is_open_tab = open_tabs.contains(&id);
        sessions_by_id.insert(
            id.clone(),
            json!({
                "session_id": id,
                "name": record.summary.name,
                "name_display": record.summary.name_display,
                "first_message": record.summary.first_message,
                "last_activity": record.summary.last_activity,
                "runtime_state": format!("{:?}", record.summary.runtime_state),
                "open_in_surface": is_open_tab,
            }),
        );
    }

    if let Some(workspace_def) = definition {
        for session_id in &workspace_def.session_ids {
            if sessions_by_id.contains_key(&session_id.0) {
                continue;
            }
            let session_key = SessionKey {
                workspace: target_workspace.clone(),
                session: session_id.clone(),
            };
            let Ok(query_handle) = handle.query(Query::Session {
                session: session_key,
            }) else {
                continue;
            };
            let Ok(QueryResult::Session(snapshot)) =
                wait_request(query_handle, Instant::now() + Duration::from_secs(2))
            else {
                continue;
            };
            let id = session_id.0.clone();
            sessions_by_id.insert(
                id.clone(),
                json!({
                    "session_id": id,
                    "name": snapshot.summary.name,
                    "name_display": snapshot.summary.name_display,
                    "first_message": snapshot.summary.first_message,
                    "last_activity": snapshot.summary.last_activity,
                    "runtime_state": format!("{:?}", snapshot.runtime),
                    "agent": snapshot.settings.agent,
                    "streaming": snapshot.conversation.streaming,
                    "open_in_surface": open_tabs.contains(&id),
                }),
            );
        }
    }

    let mut sessions: Vec<Value> = sessions_by_id.into_values().collect();
    sessions.sort_by(|left, right| {
        let la = left["last_activity"].as_u64().unwrap_or(0);
        let ra = right["last_activity"].as_u64().unwrap_or(0);
        ra.cmp(&la).then_with(|| {
            left["session_id"]
                .as_str()
                .cmp(&right["session_id"].as_str())
        })
    });

    Ok(json!({
        "workspace_id": target_workspace.workspace.as_str(),
        "sessions": sessions,
    }))
}

pub(super) fn read_session(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let session_id = require_string(arguments, "session_id")?;
    let explicit_workspace = optional_string(arguments, "workspace_id")?;
    let limit = optional_u64(arguments, "limit")?
        .unwrap_or(20)
        .clamp(1, 100) as usize;
    let (workspace, session_key) = resolve_session_key_and_workspace(
        state,
        grant,
        &session_id,
        explicit_workspace.as_deref(),
    )?;
    let handle = state.acquire_internal_handle(&workspace, ACQUIRE_TIMEOUT)?;
    let snapshot =
        query_session_opening_if_needed(&handle, &session_key, Instant::now() + REQUEST_TIMEOUT)?;

    let visible_messages: Vec<_> = snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message)
                if message.visibility == MessageVisibility::Visible =>
            {
                Some(message)
            }
            _ => None,
        })
        .collect();
    let total_messages = visible_messages.len();
    let start = total_messages.saturating_sub(limit);
    let messages: Vec<Value> = visible_messages[start..]
        .iter()
        .map(|message| {
            let mut text_parts = Vec::new();
            let mut tool_calls = Vec::new();
            for block in &message.blocks {
                match block {
                    ContentBlock::Text(text) => text_parts.push(text.as_str()),
                    ContentBlock::ToolCall { id, name, .. } => {
                        tool_calls.push(json!({ "id": id, "name": name }));
                    }
                    _ => {}
                }
            }
            let text = truncate_chars(&text_parts.join("\n"), MAX_MESSAGE_CHARS);
            json!({
                "role": format!("{:?}", message.role),
                "text": text,
                "tool_calls": tool_calls,
                "tool_name": message.tool_name,
                "is_error": message.is_error,
            })
        })
        .collect();

    Ok(json!({
        "session_id": session_key.session.0,
        "workspace_id": workspace.workspace.as_str(),
        "title": snapshot
            .summary
            .name
            .or_else(|| snapshot.summary.first_message.map(|text| text.to_string())),
        "agent": snapshot.settings.agent,
        "runtime_state": format!("{:?}", snapshot.runtime),
        "phase": format!("{:?}", snapshot.conversation.phase),
        "streaming": snapshot.conversation.streaming,
        "total_messages": total_messages,
        "returned_messages": messages.len(),
        "messages": messages,
    }))
}

pub(super) fn send_prompt(
    state: &DaemonState,
    grant: &SessionToolGrant,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let session_id = require_string(arguments, "session_id")?;
    if session_id == grant.session.0 {
        return Err(ToolError::new(
            "cannot send a prompt to the caller's own session",
        ));
    }
    let prompt = require_string(arguments, "prompt")?;
    let explicit_workspace = optional_string(arguments, "workspace_id")?;
    let mode_raw = optional_string(arguments, "mode")?;
    let mode = match mode_raw.as_deref() {
        None | Some("prompt") => PromptMode::Prompt,
        Some("steer") => PromptMode::Steer,
        Some("follow_up") => PromptMode::FollowUp,
        Some(other) => {
            return Err(ToolError::new(format!(
                "invalid prompt mode '{other}'; expected prompt, steer, or follow_up"
            )));
        }
    };
    let (workspace, session_key) = resolve_session_key_and_workspace(
        state,
        grant,
        &session_id,
        explicit_workspace.as_deref(),
    )?;
    let handle = state.acquire_internal_handle(&workspace, ACQUIRE_TIMEOUT)?;
    let _ =
        query_session_opening_if_needed(&handle, &session_key, Instant::now() + REQUEST_TIMEOUT)?;
    let prompt_handle = handle
        .command(Command::Prompt {
            session: session_key.clone(),
            text: prompt,
            mode,
        })
        .map_err(ToolError::from)?;
    match wait_request(prompt_handle, Instant::now() + REQUEST_TIMEOUT)? {
        CommandResult::Delivered(receipt) => Ok(json!({
            "session_id": session_key.session.0,
            "workspace_id": workspace.workspace.as_str(),
            "mode": mode_raw.as_deref().unwrap_or("prompt"),
            "delivered": true,
            "request_id": format!("{:?}", receipt.request),
        })),
        other => Err(ToolError::new(format!(
            "unexpected prompt delivery response: {other:?}"
        ))),
    }
}

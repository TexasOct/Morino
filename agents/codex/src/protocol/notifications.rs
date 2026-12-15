//! Known control-plane facts are bounded source evidence, not chat messages.
use std::collections::VecDeque;

use octarium_domain::session::event::{RetryInfo, SessionEvent};
use serde_json::{Value, json};

use super::{
    MAX_FRAME, MAX_HISTORY, MAX_PENDING_TOOL_PROGRESS, PendingToolProgress, Projection, token,
};

/// A known name is not proof of a valid fact. Unrecognized shapes stay Unknown
/// evidence, including newer status variants; status never grants execution authority.
fn control_shape(method: &str, params: &Value) -> bool {
    if !params.is_object() {
        return false;
    }
    let text = |field: &str| params[field].is_string();
    let thread = || token(&params["threadId"]).is_some();
    match method {
        "thread/started" => token(&params["thread"]["id"]).is_some(),
        "thread/status/changed" => {
            thread()
                && match params["status"]["type"].as_str() {
                    Some("idle" | "notLoaded" | "systemError") => true,
                    Some("active") => {
                        params["status"]["activeFlags"]
                            .as_array()
                            .is_some_and(|flags| {
                                flags.iter().all(|flag| {
                                    matches!(
                                        flag.as_str(),
                                        Some("waitingOnApproval" | "waitingOnUserInput")
                                    )
                                })
                            })
                    }
                    _ => false,
                }
        }
        "thread/readState/changed" => thread() && params["readState"]["revision"].is_string(),
        "thread/goal/cleared" => thread() && params.as_object().is_some_and(|p| p.len() == 1),
        "thread/settings/updated" => valid_thread_settings(params),
        "remoteControl/status/changed" => {
            text("installationId")
                && text("serverName")
                && matches!(
                    params["status"].as_str(),
                    Some("disabled" | "connecting" | "connected" | "errored")
                )
                && params
                    .get("environmentId")
                    .is_none_or(|id| id.is_null() || id.is_string())
        }
        "account/updated" => ["authMode", "planType"].iter().all(|field| {
            params
                .get(field)
                .is_none_or(|v| v.is_null() || v.is_string())
        }),
        "account/rateLimits/updated" => params["rateLimits"].is_object(),
        "mcpServer/startupStatus/updated" => {
            text("name")
                && matches!(
                    params["status"].as_str(),
                    Some("starting" | "ready" | "failed" | "cancelled")
                )
        }
        "turn/diff/updated" => thread() && token(&params["turnId"]).is_some() && text("diff"),
        "thread/attachment/updated" => {
            thread()
                && text("attachmentId")
                && text("attachmentType")
                && text("identityKey")
                && matches!(params["operation"].as_str(), Some("created" | "deleted"))
        }
        _ => false,
    }
}

/// Pinned 0.165 experimental settings snapshot. Malformed/future forms remain
/// opaque evidence, never confirmation of a requested selection.
pub(crate) fn valid_thread_settings(params: &Value) -> bool {
    let settings = &params["threadSettings"];
    token(&params["threadId"]).is_some()
        && token(&settings["model"]).is_some()
        && token(&settings["modelProvider"]).is_some()
        && settings["cwd"]
            .as_str()
            .is_some_and(|cwd| std::path::Path::new(cwd).is_absolute())
        && settings
            .get("effort")
            .is_some_and(|effort| effort.is_null() || token(effort).is_some())
        && matches!(
            settings["approvalsReviewer"].as_str(),
            Some("user" | "auto_review" | "guardian_subagent")
        )
        && (matches!(
            settings["approvalPolicy"].as_str(),
            Some("never" | "untrusted" | "on-request" | "on-failure")
        ) || settings["approvalPolicy"]
            .get("granular")
            .is_some_and(Value::is_object))
        && matches!(
            settings["sandboxPolicy"]["type"].as_str(),
            Some("readOnly" | "workspaceWrite" | "dangerFullAccess" | "externalSandbox")
        )
        && matches!(
            settings["collaborationMode"]["mode"].as_str(),
            Some("default" | "plan")
        )
        && token(&settings["collaborationMode"]["settings"]["model"]).is_some()
}

impl Projection {
    pub(super) fn control_notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<bool, String> {
        let known = control_shape(method, params);
        if method == "thread/started" && params["thread"]["id"].as_str() != Some(&self.thread) {
            return Err("foreign or missing started Codex thread".into());
        }
        if !known {
            return Ok(false);
        }
        let bytes = serde_json::to_vec(params)
            .map_err(|error| error.to_string())?
            .len();
        if bytes > 64 * 1024 {
            return Err("Codex control notification exceeds bound".into());
        }
        // One value per allowlisted method; no unbounded event/turn log.
        self.control.insert(method.into(), params.clone());
        Ok(true)
    }

    pub(super) fn native_error(
        &mut self,
        params: &Value,
        events: &mut Vec<SessionEvent>,
    ) -> Result<(), String> {
        if params["threadId"].as_str() != Some(&self.thread) {
            return Err("foreign or missing Codex error thread".into());
        }
        let turn = token(&params["turnId"]).ok_or("missing Codex error turn")?;
        let error = &params["error"];
        let message = error["message"]
            .as_str()
            .ok_or("invalid Codex error message")?;
        let will_retry = params["willRetry"]
            .as_bool()
            .ok_or("invalid Codex error retry status")?;
        if serde_json::to_vec(error)
            .map_err(|error| error.to_string())?
            .len()
            > 64 * 1024
        {
            return Err("Codex error evidence exceeds bound".into());
        }
        if self.completed_turns.contains(turn) {
            events.push(SessionEvent::Diagnostic {
                message: message.into(),
                origin: octarium_domain::DiagnosticOrigin::Unspecified,
            });
            return Ok(());
        }
        self.start_turn(turn, events)?;
        self.turn_error = Some(error.clone());
        events.push(SessionEvent::Diagnostic {
            message: message.into(),
            origin: octarium_domain::DiagnosticOrigin::Unspecified,
        });
        if will_retry && !self.retrying {
            self.retrying = true;
            // Native API provides no attempt count, retry cap or delay.
            events.push(SessionEvent::RetryStart {
                retry: RetryInfo::default(),
                raw: params.clone(),
            });
        }
        Ok(())
    }

    pub(super) fn tool_progress_notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<Vec<SessionEvent>, String> {
        let (key, bytes) = self.validate_tool_progress(method, params)?;
        if self.committed.contains(&key) {
            return Ok(vec![]);
        }
        if let Some(item) = self.items.get(&key) {
            let expected = tool_progress_kind(method)?;
            if item["type"] != expected {
                return Err("tool progress kind does not match its item".into());
            }
            // Items remain in `self.items` only for the active turn or
            // retained background commands that outlive a completed turn.
            let update = self.apply_tool_progress(method, params, &key)?;
            return Ok(tool_progress_events(update));
        }
        // A completed turn no longer owns this item. Its late progress must not
        // reopen the turn, touch a newer assistant stream or bind by item ID.
        if self.completed_turns.contains(&key.0) {
            return Ok(vec![]);
        }
        if (self.turn.is_some() && self.turn.as_deref() != Some(key.0.as_str()))
            || (self.turn.is_none() && !self.completed_turns.is_empty())
        {
            return Err("stale tool update".into());
        }
        self.queue_tool_progress(method, params, key, bytes)?;
        Ok(vec![])
    }

    fn validate_tool_progress(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<((String, String), usize), String> {
        tool_progress_kind(method)?;
        if params["threadId"].as_str() != Some(&self.thread) {
            return Err("foreign or missing tool thread".into());
        }
        let turn = token(&params["turnId"]).ok_or("missing tool turn")?;
        let id = token(&params["itemId"]).ok_or("missing tool item")?;
        let bytes = serialized_len(params)?;
        if bytes > MAX_FRAME {
            return Err("Codex tool progress frame exceeds bound".into());
        }
        match method {
            "item/commandExecution/outputDelta" => {
                params["delta"]
                    .as_str()
                    .ok_or("invalid command output delta")?;
            }
            "item/fileChange/outputDelta" => {
                params["delta"]
                    .as_str()
                    .ok_or("invalid file output delta")?;
            }
            "item/fileChange/patchUpdated" => {
                params["changes"].as_array().ok_or("invalid patch update")?;
            }
            "item/mcpToolCall/progress" => {
                params["message"]
                    .as_str()
                    .ok_or("invalid tool progress text")?;
            }
            _ => return Err("unknown tool progress method".into()),
        }
        Ok(((turn.into(), id.into()), bytes))
    }

    fn queue_tool_progress(
        &mut self,
        method: &str,
        params: &Value,
        key: (String, String),
        bytes: usize,
    ) -> Result<(), String> {
        if self.pending_tool_progress_count >= MAX_PENDING_TOOL_PROGRESS
            || self.active_bytes.saturating_add(bytes) > MAX_HISTORY
        {
            return Err("Codex pending tool progress capacity exceeded".into());
        }
        self.pending_tool_progress
            .entry(key)
            .or_default()
            .push_back(PendingToolProgress {
                method: method.into(),
                params: params.clone(),
                bytes,
            });
        self.pending_tool_progress_count += 1;
        self.active_bytes += bytes;
        Ok(())
    }

    pub(super) fn validate_pending_tool_progress_for_start(
        &self,
        key: &(String, String),
        item: &Value,
    ) -> Result<(), String> {
        let Some(frames) = self.pending_tool_progress.get(key) else {
            return Ok(());
        };
        self.validate_pending_tool_progress_kind(key, item)?;
        crate::tools::facts(item).ok_or("unrecognized tool progress item")?;
        let start_bytes = serialized_len(item)?;
        let pending_bytes: usize = frames.iter().map(|frame| frame.bytes).sum();
        let base_active = self.active_bytes.saturating_sub(pending_bytes);
        let initial = base_active.saturating_add(start_bytes.saturating_mul(2));
        if initial > MAX_HISTORY {
            return Err("Codex active item byte capacity exceeded".into());
        }
        match item["type"].as_str() {
            Some("commandExecution") => {
                let mut next = item.clone();
                for frame in frames {
                    let delta = frame.params["delta"]
                        .as_str()
                        .ok_or("invalid command output delta")?;
                    next = command_next_item(&next, delta)?;
                    let bytes = serialized_len(&next)?;
                    if bytes > MAX_FRAME
                        || base_active
                            .saturating_add(start_bytes)
                            .saturating_add(bytes)
                            > MAX_HISTORY
                    {
                        return Err("Codex active tool byte capacity exceeded".into());
                    }
                }
            }
            Some("fileChange") => {
                let mut progress = self.tool_progress.get(key).cloned();
                for frame in frames {
                    progress = Some(file_progress(
                        progress.as_ref(),
                        &frame.method,
                        &frame.params,
                    )?);
                    let bytes = serialized_len(progress.as_ref().expect("file progress value"))?;
                    if bytes > MAX_FRAME || initial.saturating_add(bytes) > MAX_HISTORY {
                        return Err("Codex active tool progress exceeds bound".into());
                    }
                }
            }
            Some("mcpToolCall") => {
                for frame in frames {
                    let progress = mcp_progress(&frame.params)?;
                    let bytes = serialized_len(&progress)?;
                    if bytes > MAX_FRAME || initial.saturating_add(bytes) > MAX_HISTORY {
                        return Err("Codex active tool progress exceeds bound".into());
                    }
                }
            }
            _ => return Err("tool progress kind does not match its item".into()),
        }
        Ok(())
    }

    pub(super) fn validate_pending_tool_progress_kind(
        &self,
        key: &(String, String),
        item: &Value,
    ) -> Result<(), String> {
        let Some(frames) = self.pending_tool_progress.get(key) else {
            return Ok(());
        };
        let item_type = item["type"]
            .as_str()
            .ok_or("unrecognized tool progress item")?;
        for frame in frames {
            if tool_progress_kind(&frame.method)? != item_type {
                return Err("tool progress kind does not match its item".into());
            }
        }
        Ok(())
    }

    pub(super) fn pending_tool_progress_bytes(&self, key: &(String, String)) -> usize {
        self.pending_tool_progress
            .get(key)
            .map(|frames| frames.iter().map(|frame| frame.bytes).sum())
            .unwrap_or(0)
    }

    pub(super) fn take_pending_tool_progress(
        &mut self,
        key: &(String, String),
    ) -> VecDeque<PendingToolProgress> {
        let Some(frames) = self.pending_tool_progress.remove(key) else {
            return VecDeque::new();
        };
        let bytes: usize = frames.iter().map(|frame| frame.bytes).sum();
        self.pending_tool_progress_count = self
            .pending_tool_progress_count
            .saturating_sub(frames.len());
        self.active_bytes = self.active_bytes.saturating_sub(bytes);
        frames
    }

    pub(super) fn replay_pending_tool_progress(
        &mut self,
        key: &(String, String),
        events: &mut Vec<SessionEvent>,
    ) -> Result<(), String> {
        for pending in self.take_pending_tool_progress(key) {
            let progress = self.apply_tool_progress(&pending.method, &pending.params, key)?;
            events.extend(tool_progress_events(progress));
        }
        Ok(())
    }

    pub(super) fn retain_pending_tool_progress(&mut self, turn: &str) {
        let mut dropped = 0usize;
        let mut bytes = 0usize;
        self.pending_tool_progress.retain(|(owner, _), frames| {
            if owner == turn {
                true
            } else {
                dropped += frames.len();
                bytes += frames.iter().map(|frame| frame.bytes).sum::<usize>();
                false
            }
        });
        self.pending_tool_progress_count = self.pending_tool_progress_count.saturating_sub(dropped);
        self.active_bytes = self.active_bytes.saturating_sub(bytes);
    }

    pub(super) fn retain_pending_tool_progress_for_items(&mut self) {
        let items = &self.items;
        let mut dropped = 0usize;
        let mut bytes = 0usize;
        self.pending_tool_progress.retain(|key, frames| {
            if items.contains_key(key) {
                true
            } else {
                dropped += frames.len();
                bytes += frames.iter().map(|frame| frame.bytes).sum::<usize>();
                false
            }
        });
        self.pending_tool_progress_count = self.pending_tool_progress_count.saturating_sub(dropped);
        self.active_bytes = self.active_bytes.saturating_sub(bytes);
    }

    pub(super) fn recompute_active_bytes(&mut self) -> Result<(), String> {
        let mut bytes = 0usize;
        for value in self
            .items
            .values()
            .chain(self.tool_progress.values())
            .chain(self.terminals.values())
            .chain(self.item_starts.iter().map(|(_, item)| item))
        {
            bytes = bytes.saturating_add(serialized_len(value)?);
        }
        for frames in self.pending_tool_progress.values() {
            for frame in frames {
                bytes = bytes.saturating_add(frame.bytes);
            }
        }
        self.active_bytes = bytes;
        Ok(())
    }

    pub(super) fn file_observed_output(&self, key: &(String, String)) -> Option<String> {
        let mut output = self
            .tool_progress
            .get(key)
            .and_then(|progress| progress["output"].as_str())
            .map(str::to_owned);
        if let Some(frames) = self.pending_tool_progress.get(key) {
            for frame in frames {
                if frame.method == "item/fileChange/outputDelta"
                    && let Some(delta) = frame.params["delta"].as_str()
                {
                    output.get_or_insert_with(String::new).push_str(delta);
                }
            }
        }
        output
    }

    fn apply_tool_progress(
        &mut self,
        method: &str,
        params: &Value,
        key: &(String, String),
    ) -> Result<SessionEvent, String> {
        let expected = tool_progress_kind(method)?;
        let item = self
            .items
            .get(key)
            .ok_or("tool update without matching item start")?;
        if item["type"] != expected {
            return Err("tool progress kind does not match its item".into());
        }
        let (tool_name, _, _, _) =
            crate::tools::facts(item).ok_or("unrecognized tool progress item")?;
        let partial_result = if expected == "commandExecution" {
            let delta = params["delta"]
                .as_str()
                .ok_or("invalid command output delta")?;
            let old_bytes = serialized_len(item)?;
            let next = command_next_item(item, delta)?;
            let new_bytes = serialized_len(&next)?;
            let active_bytes = self
                .active_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            if new_bytes > MAX_FRAME || active_bytes > MAX_HISTORY {
                return Err("Codex active tool byte capacity exceeded".into());
            }
            let result = crate::tools::facts(&next)
                .ok_or("invalid command progress")?
                .2;
            self.items.insert(key.clone(), next);
            self.active_bytes = active_bytes;
            result
        } else {
            let partial_result = if expected == "fileChange" {
                file_progress(self.tool_progress.get(key), method, params)?
            } else {
                mcp_progress(params)?
            };
            let old_bytes = self
                .tool_progress
                .get(key)
                .map(serialized_len)
                .transpose()?
                .unwrap_or(0);
            let new_bytes = serialized_len(&partial_result)?;
            let active_bytes = self
                .active_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            if new_bytes > MAX_FRAME || active_bytes > MAX_HISTORY {
                return Err("Codex active tool progress exceeds bound".into());
            }
            self.tool_progress
                .insert(key.clone(), partial_result.clone());
            self.active_bytes = active_bytes;
            partial_result
        };
        Ok(SessionEvent::ToolUpdate {
            tool_call_id: crate::tools::key(&self.thread, &key.0, &key.1),
            tool_name,
            partial_result,
        })
    }
}

fn tool_progress_kind(method: &str) -> Result<&'static str, String> {
    match method {
        "item/commandExecution/outputDelta" => Ok("commandExecution"),
        "item/fileChange/outputDelta" | "item/fileChange/patchUpdated" => Ok("fileChange"),
        "item/mcpToolCall/progress" => Ok("mcpToolCall"),
        _ => Err("unknown tool progress method".into()),
    }
}

fn serialized_len(value: &Value) -> Result<usize, String> {
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|error| error.to_string())
}

fn command_next_item(item: &Value, delta: &str) -> Result<Value, String> {
    let previous = match &item["aggregatedOutput"] {
        Value::Null => "",
        Value::String(text) => text,
        _ => return Err("invalid accumulated command output".into()),
    };
    if previous.len().saturating_add(delta.len()) > MAX_FRAME {
        return Err("Codex accumulated command output exceeds bound".into());
    }
    let mut next = item.clone();
    next["aggregatedOutput"] = json!(format!("{previous}{delta}"));
    Ok(next)
}

fn file_progress(previous: Option<&Value>, method: &str, params: &Value) -> Result<Value, String> {
    // Text is incremental; patches are absolute snapshots. Keep both channels
    // so an interleaved patch never erases observed output.
    let mut progress = previous.cloned().unwrap_or_else(|| json!({}));
    if method == "item/fileChange/patchUpdated" {
        let changes = params["changes"].as_array().ok_or("invalid patch update")?;
        progress["changes"] = json!(changes);
    } else {
        let delta = params["delta"]
            .as_str()
            .ok_or("invalid file output delta")?;
        let output = progress["output"].as_str().unwrap_or_default();
        if output.len().saturating_add(delta.len()) > MAX_FRAME {
            return Err("Codex accumulated file output exceeds bound".into());
        }
        progress["output"] = json!(format!("{output}{delta}"));
    }
    let mut content = Vec::new();
    if let Some(output) = progress["output"].as_str() {
        content.push(json!({"type":"text","text":output}));
    }
    if let Some(changes) = progress["changes"].as_array() {
        content.push(json!({"type":"text","text":changes.iter().filter_map(|change| change["diff"].as_str()).collect::<Vec<_>>().join("\n")}));
    }
    progress["content"] = json!(content);
    Ok(progress)
}

fn mcp_progress(params: &Value) -> Result<Value, String> {
    let text = params["message"]
        .as_str()
        .ok_or("invalid tool progress text")?;
    Ok(json!({"content":[{"type":"text","text":text}]}))
}

pub(super) fn tool_progress_events(progress: SessionEvent) -> Vec<SessionEvent> {
    let SessionEvent::ToolUpdate {
        tool_call_id,
        tool_name,
        partial_result,
    } = &progress
    else {
        return vec![progress];
    };
    let output = SessionEvent::ToolOutputUpdated {
        tool_call_id: tool_call_id.clone(),
        tool_name: tool_name.clone(),
        blocks: crate::tools::output(partial_result),
        final_output: false,
    };
    vec![progress, output]
}

//! Known control-plane facts are bounded source evidence, not chat messages.
use octarium_domain::session::event::RetryInfo;

use super::*;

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

    pub(super) fn tool_progress(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<SessionEvent, String> {
        if params["threadId"].as_str() != Some(&self.thread) {
            return Err("foreign or missing tool thread".into());
        }
        let turn = token(&params["turnId"]).ok_or("missing tool turn")?;
        let id = token(&params["itemId"]).ok_or("missing tool item")?;
        let item = self
            .items
            .get(&(turn.into(), id.into()))
            .ok_or("tool update without matching item start")?;
        if self.turn.as_deref() != Some(turn)
            && !(self.completed_turns.contains(turn) && item["type"] == "commandExecution")
        {
            return Err("stale tool update".into());
        }
        let expected = match method {
            "item/commandExecution/outputDelta" => "commandExecution",
            "item/mcpToolCall/progress" => "mcpToolCall",
            _ => "fileChange",
        };
        if item["type"] != expected {
            return Err("tool progress kind does not match its item".into());
        }
        let (tool_name, _, _, _) =
            crate::tools::facts(item).ok_or("unrecognized tool progress item")?;
        let partial_result = if method == "item/commandExecution/outputDelta" {
            let delta = params["delta"]
                .as_str()
                .ok_or("invalid command output delta")?;
            let previous = match &item["aggregatedOutput"] {
                Value::Null => "",
                Value::String(text) => text,
                _ => return Err("invalid accumulated command output".into()),
            };
            if previous.len().saturating_add(delta.len()) > MAX_FRAME {
                return Err("Codex accumulated command output exceeds bound".into());
            }
            let old_bytes = serde_json::to_vec(item)
                .map_err(|error| error.to_string())?
                .len();
            let mut next = item.clone();
            next["aggregatedOutput"] = json!(format!("{previous}{delta}"));
            let new_bytes = serde_json::to_vec(&next)
                .map_err(|error| error.to_string())?
                .len();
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
            self.items.insert((turn.into(), id.into()), next);
            self.active_bytes = active_bytes;
            result
        } else if expected == "fileChange" {
            // Text is incremental; patches are absolute snapshots. Keep both
            // channels so an interleaved patch never erases observed output.
            let mut progress = self
                .tool_progress
                .get(&(turn.into(), id.into()))
                .cloned()
                .unwrap_or_else(|| json!({}));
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
            progress
        } else {
            let field = if method == "item/mcpToolCall/progress" {
                "message"
            } else {
                "delta"
            };
            let text = params[field].as_str().ok_or("invalid tool progress text")?;
            json!({"content":[{"type":"text","text":text}]})
        };
        if method != "item/commandExecution/outputDelta" {
            let key = (turn.into(), id.into());
            let old_bytes = self
                .tool_progress
                .get(&key)
                .map(serde_json::to_vec)
                .transpose()
                .map_err(|error| error.to_string())?
                .map_or(0, |bytes| bytes.len());
            let new_bytes = serde_json::to_vec(&partial_result)
                .map_err(|error| error.to_string())?
                .len();
            let active_bytes = self
                .active_bytes
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes);
            if new_bytes > MAX_FRAME || active_bytes > MAX_HISTORY {
                return Err("Codex active tool progress exceeds bound".into());
            }
            self.tool_progress.insert(key, partial_result.clone());
            self.active_bytes = active_bytes;
        }
        Ok(SessionEvent::ToolUpdate {
            tool_call_id: crate::tools::key(&self.thread, turn, id),
            tool_name,
            partial_result,
        })
    }
}

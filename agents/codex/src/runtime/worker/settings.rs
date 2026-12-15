//! Live settings mutation: submission acknowledgement plus fresh native facts.
//! No resume, hidden turn, or local requested-value success is permitted.
use octarium_agent_protocol::{
    AgentEvent, AvailableModel, ResponsePayload, SessionIntent, SessionOperation,
    SessionSettingsFacts, ThinkingLevel,
};
use serde_json::{Value, json};

use super::{Pending, Worker, policy};
use crate::protocol;

fn effective(settings: &Value) -> Value {
    json!({
        "model": settings["model"],
        "effort": settings["reasoningEffort"]
            .as_str()
            .or_else(|| settings["effort"].as_str())
    })
}

impl Worker {
    pub(super) fn settings_response(
        &mut self,
        id: &str,
        mut pending: Pending,
        frame: &Value,
    ) -> Result<(), String> {
        if let Some(error) = frame.get("error") {
            self.response(
                pending,
                Err(error["message"]
                    .as_str()
                    .unwrap_or("Codex settings refused")
                    .into()),
            );
        } else if pending.settings_acked && pending.settings_readback.is_some() {
            let thread = &frame["result"]["thread"];
            let current = self
                .projection
                .as_ref()
                .ok_or("no Codex thread for settings read")?;
            let baseline = self
                .settings_baseline
                .as_ref()
                .ok_or("missing Codex authority")?;
            let canonical =
                |value: &Value| value.as_str().and_then(|p| std::fs::canonicalize(p).ok());
            if thread["id"].as_str() != Some(&current.thread)
                || thread["modelProvider"] != baseline["modelProvider"]
                || canonical(&thread["cwd"]).is_none()
                || canonical(&thread["cwd"]) != canonical(&baseline["cwd"])
                || thread["ephemeral"] != false
            {
                return Err("Codex settings read changed native authority".into());
            }
            if pending.settings_readback.as_ref() != Some(&effective(thread)) {
                self.response(
                    pending,
                    Err("Codex did not confirm the requested effective selection".into()),
                );
                return Ok(());
            }
            pending.effective_settings = Some(effective(thread));
            self.finish_settings(pending)?;
        } else {
            if pending.settings_acked || !frame["result"].is_object() {
                return Err("invalid or duplicate Codex settings acknowledgement".into());
            }
            pending.settings_acked = true;
            if pending.effective_settings.is_some() && pending.settings_readback.is_none() {
                self.finish_settings(pending)?;
            } else {
                // Same-value changes may emit no event. Only a post-ack public
                // live read can certify the pair; cached selection is not proof.
                if pending.settings_readback.is_some() {
                    self.queue(json!({"id":id,"method":"thread/read","params":{
                        "threadId":self.projection.as_ref().ok_or("no Codex thread")?.thread,"includeTurns":false}}))?;
                }
                self.pending.insert(id.into(), pending);
            }
        }
        Ok(())
    }

    pub(super) fn observe_settings(&mut self, params: &Value) -> Result<(), String> {
        let settings = &params["threadSettings"];
        let baseline = self
            .settings_baseline
            .as_ref()
            .ok_or("missing Codex settings authority")?;
        if settings["modelProvider"] != baseline["modelProvider"] {
            return Err("Codex settings changed native authority: modelProvider".into());
        }
        if !self.workspace_write {
            for field in [
                "approvalPolicy",
                "approvalsReviewer",
                "sandboxPolicy",
                "activePermissionProfile",
            ] {
                if settings[field] != baseline[field] {
                    return Err(format!("Codex settings changed native authority: {field}"));
                }
            }
        }
        let canonical = |value: &Value| {
            value
                .as_str()
                .and_then(|path| std::fs::canonicalize(path).ok())
        };
        if canonical(&settings["cwd"]).is_none()
            || canonical(&settings["cwd"]) != canonical(&baseline["cwd"])
        {
            return Err("Codex settings changed working directory".into());
        }
        // Notifications carry no mutation ID. Admit one mutation at a time,
        // require its correlated acknowledgement, and never use cached evidence.
        let pending_id = self.pending.iter().find_map(|(id, pending)| {
            matches!(
                pending.completion.operation,
                SessionOperation::SetModel
                    | SessionOperation::SetThinking
                    | SessionOperation::SetOption
            )
            .then(|| id.clone())
        });
        if let Some(id) = pending_id {
            let mut pending = self.pending.remove(&id).unwrap();
            pending.effective_settings = Some(settings.clone());
            if pending.settings_acked && pending.settings_readback.is_none() {
                self.finish_settings(pending)?;
            } else {
                self.pending.insert(id, pending);
            }
        }
        Ok(())
    }

    fn apply_effective_selection(&mut self, settings: &Value) -> Result<bool, String> {
        let id = protocol::token(&settings["model"]).ok_or("missing effective Codex model")?;
        if !settings
            .get("effort")
            .is_some_and(|value| value.is_null() || protocol::token(value).is_some())
        {
            return Err("missing effective Codex reasoning effort".into());
        }
        let projection = self.projection.as_mut().ok_or("missing Codex thread")?;
        let previous_model = projection
            .selection
            .model
            .as_ref()
            .map(AvailableModel::identity);
        let previous_effort = projection.selection.thinking_level.clone();
        let model = projection
            .selection
            .settings
            .as_ref()
            .and_then(|facts| {
                facts
                    .models
                    .iter()
                    .find(|model| model.provider == "codex" && model.id == id)
                    .cloned()
            })
            .or_else(|| projection.selection.model.clone())
            .filter(|model| model.id == id)
            .unwrap_or_else(|| AvailableModel {
                provider: "codex".into(),
                id: id.into(),
                name: id.into(),
                reasoning: false,
                metadata: Default::default(),
            });
        projection.selection.model = Some(model);
        projection.selection.thinking_level = settings["effort"].as_str().map(Into::into);
        Ok(previous_model
            != projection
                .selection
                .model
                .as_ref()
                .map(AvailableModel::identity)
            || previous_effort != projection.selection.thinking_level)
    }

    fn finish_settings(&mut self, pending: Pending) -> Result<(), String> {
        let settings = pending
            .effective_settings
            .as_ref()
            .ok_or("missing effective Codex settings")?
            .clone();
        let matches = protocol::token(&settings["model"]).is_some()
            && match pending.requested.as_ref() {
                Some(SessionIntent::SetModel { model }) => {
                    model.provider == "codex" && settings["model"].as_str() == Some(&model.id)
                }
                Some(SessionIntent::SetOption(change)) => policy::mode(&settings) == change.value,
                Some(SessionIntent::SetThinking { level }) => {
                    settings["effort"].as_str() == Some(level.as_str())
                        && settings["model"].as_str() == pending.settings_model.as_deref()
                }
                _ => false,
            };
        let result = if !matches {
            Err("Codex did not confirm the requested effective selection".into())
        } else {
            let selected_changed = self.apply_effective_selection(&settings)?;
            if let Some(baseline_before) = pending.settings_baseline_before.clone()
                && self.workspace_write
            {
                let mut baseline = baseline_before;
                for field in [
                    "approvalPolicy",
                    "approvalsReviewer",
                    "sandboxPolicy",
                    "activePermissionProfile",
                ] {
                    if let Some(value) = settings.get(field) {
                        baseline[field] = value.clone();
                    }
                }
                self.settings_baseline = Some(baseline);
            }
            let revision_changed = self.update_options(None, selected_changed)?;
            if revision_changed {
                let selection = self
                    .projection
                    .as_ref()
                    .ok_or("missing Codex thread")?
                    .selection
                    .clone();
                if !self
                    .emitter
                    .event(AgentEvent::SelectionChanged(Box::new(selection)))
                {
                    return Err("Codex event capacity exceeded".into());
                }
            }
            if pending.completion.operation == SessionOperation::SetModel {
                Ok(ResponsePayload::Model(Ok(self
                    .projection
                    .as_ref()
                    .and_then(|p| p.selection.model.clone())
                    .ok_or("missing effective Codex model")?)))
            } else {
                Ok(ResponsePayload::Ack)
            }
        };
        self.response(pending, result);
        Ok(())
    }
}

impl Worker {
    pub(super) fn update_options(
        &mut self,
        catalog: Option<Vec<AvailableModel>>,
        changed: bool,
    ) -> Result<bool, String> {
        let Some(projection) = self.projection.as_mut() else {
            return Ok(false);
        };
        let selection = &mut projection.selection;
        let previous = selection.settings.take();
        if previous.is_none() && catalog.is_none() {
            return Ok(false);
        }
        let options: Vec<_> = self
            .settings_baseline
            .as_ref()
            .filter(|_| self.workspace_write)
            .map(policy::option)
            .into_iter()
            .collect();
        let mode_changed = previous
            .as_ref()
            .and_then(|facts| facts.options.first())
            .zip(options.first())
            .is_some_and(|(before, after)| before.current != after.current);
        let revision_changed = changed || mode_changed;
        let revision = match previous.as_ref() {
            Some(facts) if revision_changed => facts.revision.saturating_add(1),
            Some(facts) => facts.revision,
            None => 1,
        };
        let models = catalog
            .clone()
            .or_else(|| previous.as_ref().map(|facts| facts.models.clone()))
            .unwrap_or_default();
        let levels: Vec<_> = models
            .iter()
            .find(|model| {
                selection
                    .model
                    .as_ref()
                    .is_some_and(|current| current.id == model.id)
            })
            .and_then(|model| model.metadata.get("supportedReasoningEfforts"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| protocol::token(&item["reasoningEffort"]).map(ThinkingLevel::from))
            .collect();
        let prior_catalog = previous
            .as_ref()
            .map(|facts| facts.models.clone())
            .unwrap_or_default();
        let mirrored_models = if catalog.is_some() {
            models
        } else {
            prior_catalog
        };
        selection.settings = Some(
            SessionSettingsFacts::discovered(revision, mirrored_models, true, !levels.is_empty())
                .with_thinking_levels(levels)
                .with_options(options),
        );
        Ok(revision_changed)
    }
}

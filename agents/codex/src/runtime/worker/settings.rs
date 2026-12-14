//! Live settings mutation: submission acknowledgement plus fresh native facts.
//! No resume, hidden turn, or local requested-value success is permitted.
use super::*;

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
            let effective = json!({"model":thread["model"],"effort":thread["reasoningEffort"]});
            self.apply_effective_selection(&effective)?;
            if pending.settings_readback.as_ref() != Some(&effective) {
                self.response(
                    pending,
                    Err("Codex did not confirm the requested effective selection".into()),
                );
            } else {
                pending.effective_settings = Some(effective);
                self.finish_settings(pending)?;
            }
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
        if self.workspace_write
            && let Some(baseline) = self.settings_baseline.as_mut()
        {
            for field in [
                "approvalPolicy",
                "approvalsReviewer",
                "sandboxPolicy",
                "activePermissionProfile",
            ] {
                baseline[field] = settings[field].clone();
            }
        }
        // Notifications carry no mutation ID. Admit one mutation at a time,
        // require its correlated acknowledgement, and never use cached evidence.
        let pending_id = self.pending.iter().find_map(|(id, pending)| {
            matches!(
                pending.completion.operation,
                SessionOperation::SetModel | SessionOperation::SetThinking
            )
            .then(|| id.clone())
        });
        self.apply_effective_selection(settings)?;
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

    fn apply_effective_selection(&mut self, settings: &Value) -> Result<(), String> {
        let id = protocol::token(&settings["model"]).ok_or("missing effective Codex model")?;
        if !settings
            .get("effort")
            .is_some_and(|value| value.is_null() || protocol::token(value).is_some())
        {
            return Err("missing effective Codex reasoning effort".into());
        }
        let projection = self.projection.as_mut().ok_or("missing Codex thread")?;
        projection.selection.model = Some(AvailableModel {
            provider: "codex".into(),
            id: id.into(),
            name: id.into(),
            reasoning: false,
            metadata: Default::default(),
        });
        projection.selection.thinking_level = settings["effort"].as_str().map(Into::into);
        Ok(())
    }

    fn finish_settings(&mut self, pending: Pending) -> Result<(), String> {
        let settings = pending
            .effective_settings
            .as_ref()
            .ok_or("missing effective Codex settings")?;
        let matches = protocol::token(&settings["model"]).is_some()
            && match pending.requested.as_ref() {
                Some(SessionIntent::SetModel { model }) => {
                    model.provider == "codex" && settings["model"].as_str() == Some(&model.id)
                }
                Some(SessionIntent::SetThinking { level }) => {
                    settings["effort"].as_str() == Some(level.as_str())
                        && settings["model"].as_str() == pending.settings_model.as_deref()
                }
                _ => false,
            };
        let result = if !matches {
            Err("Codex did not confirm the requested effective selection".into())
        } else if pending.completion.operation == SessionOperation::SetModel {
            Ok(ResponsePayload::Model(Ok(self
                .projection
                .as_ref()
                .and_then(|p| p.selection.model.clone())
                .ok_or("missing effective Codex model")?)))
        } else {
            Ok(ResponsePayload::Ack)
        };
        self.response(pending, result);
        Ok(())
    }
}

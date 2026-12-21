//! Public history admission and startup-notification overlap, without guessed
//! completion or execution identity from thread status.
use serde_json::Value;

use super::{
    MAX_FRAME, OBSERVED_COMMAND_PROCESS, OBSERVED_FILE_OUTPUT, OBSERVED_TERMINAL, Projection, token,
};

fn public_record(record: &Value) -> Value {
    let mut record = record.clone();
    if let Some(object) = record.as_object_mut() {
        object.remove(OBSERVED_FILE_OUTPUT);
        object.remove(OBSERVED_TERMINAL);
        object.remove(OBSERVED_COMMAND_PROCESS);
    }
    record
}

impl Projection {
    pub(crate) fn hydrate_terminal_turn(&mut self, turn: &Value) -> Result<(), String> {
        let id = token(&turn["id"]).ok_or("missing hydrated turn identity")?;
        if !matches!(
            turn["status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        ) {
            // Live rejoin requires an authoritative active-turn/item snapshot.
            // Until that is implemented, fail rather than commit its partials or
            // acknowledge Abort against an idle local projection.
            return Err("Codex resume found an active or unrecognized native turn; live rejoin is not supported".into());
        }
        if self.completed_turns.len() >= 4096 && !self.completed_turns.contains(id) {
            return Err("Codex completed-turn capacity exceeded".into());
        }
        // The public turn list is requested in ascending order. This records
        // observation freshness only; it never starts/rejoins execution.
        self.last_turn = Some(id.into());
        self.completed_turns.insert(id.into());
        Ok(())
    }

    pub(crate) fn hydrate_record(&mut self, record: &Value) -> Result<(), String> {
        let turn = token(&record["turnId"]).ok_or("missing hydrated item turn")?;
        if !self.completed_turns.contains(turn) {
            return Err("Codex history item has no confirmed terminal turn".into());
        }
        self.commit_completed_record(record)
    }

    // Pages are read-only observations of individually completed items. They
    // do not certify a terminal turn or establish authority to resume it.
    fn commit_completed_record(&mut self, record: &Value) -> Result<(), String> {
        let item = &record["item"];
        if !matches!(item["type"].as_str(), Some("userMessage"))
            && !matches!(
                item["status"].as_str(),
                Some("completed" | "failed" | "declined" | "interrupted")
            )
            && record["completedAtMs"].as_u64().is_none()
        {
            // Status-less items (including prose and web search) can be present
            // in a failed/interrupted turn without having completed themselves.
            crate::tools::validate_terminal(item)?;
            return Err("Codex history item has no recorded completion evidence".into());
        }
        self.commit(record)?;
        Ok(())
    }

    /// Public native history cannot supply Morino-only live observations.
    /// Strip reserved fields before native completion/identity admission.
    pub(crate) fn hydrate_saved_record(
        &mut self,
        record: &Value,
        _saved: Option<&Value>,
    ) -> Result<(), String> {
        self.hydrate_record(&public_record(record))
    }

    pub(crate) fn hydrate_page_record(&mut self, record: &Value) -> Result<(), String> {
        self.commit_completed_record(&public_record(record))
    }

    pub(super) fn observed_file_output<'a>(
        &self,
        record: &'a Value,
    ) -> Result<Option<&'a str>, String> {
        let Some(value) = record.get(OBSERVED_FILE_OUTPUT) else {
            return Ok(None);
        };
        let text = value["text"]
            .as_str()
            .ok_or("invalid Codex observed file output")?;
        if record["item"]["type"] != "fileChange"
            || value["threadId"].as_str() != Some(&self.thread)
            || text.len() > MAX_FRAME
            || serde_json::to_vec(value)
                .map_err(|error| error.to_string())?
                .len()
                > MAX_FRAME
        {
            return Err("invalid or oversized Codex observed file output".into());
        }
        Ok(Some(text))
    }

    pub(crate) fn hydration_covers(&self, notification: &Value) -> bool {
        let params = &notification["params"];
        if params["threadId"].as_str() != Some(&self.thread) {
            return false;
        }
        match notification["method"].as_str() {
            Some("turn/started" | "turn/completed") => {
                token(&params["turn"]["id"]).is_some_and(|id| self.completed_turns.contains(id))
            }
            Some("item/started" | "item/completed") => self.committed.contains(&(
                params["turnId"].as_str().unwrap_or_default().into(),
                params["item"]["id"].as_str().unwrap_or_default().into(),
            )),
            Some(
                "item/agentMessage/delta"
                | "item/plan/delta"
                | "item/reasoning/summaryPartAdded"
                | "item/reasoning/summaryTextDelta"
                | "item/reasoning/textDelta"
                | "item/commandExecution/outputDelta"
                | "item/fileChange/outputDelta"
                | "item/fileChange/patchUpdated"
                | "item/mcpToolCall/progress",
            ) => self.committed.contains(&(
                params["turnId"].as_str().unwrap_or_default().into(),
                params["itemId"].as_str().unwrap_or_default().into(),
            )),
            _ => false,
        }
    }
}

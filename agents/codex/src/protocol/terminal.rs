//! Exact command interactions are observations, never output or new calls.
use octarium_domain::session::{event::SessionEvent, tool::ToolPresentation};
use serde_json::Value;

use super::{MAX_HISTORY, OBSERVED_COMMAND_PROCESS, OBSERVED_TERMINAL, Projection, token};

impl Projection {
    pub(super) fn validate_terminal_observation(
        &self,
        turn: &str,
        id: &str,
        params: &Value,
    ) -> Result<(), String> {
        if params["threadId"].as_str() != Some(&self.thread)
            || params["turnId"].as_str() != Some(turn)
            || params["itemId"].as_str() != Some(id)
            || token(&params["processId"]).is_none()
            || !params["stdin"].is_string()
            || serde_json::to_vec(params)
                .map_err(|error| error.to_string())?
                .len()
                > 64 * 1024
        {
            return Err("invalid Codex terminal interaction".into());
        }
        Ok(())
    }

    pub(super) fn enrich_terminal(facts: &mut ToolPresentation, params: &Value) {
        let terminal = facts.terminal.get_or_insert_with(Default::default);
        terminal.process_id = params["processId"].as_str().map(Into::into);
        terminal.last_input = params["stdin"].as_str().map(Into::into);
    }

    pub(super) fn terminal_process<'a>(
        &'a self,
        key: &(String, String),
        item: &'a Value,
    ) -> Option<&'a str> {
        item["processId"].as_str().or_else(|| {
            self.terminals
                .get(key)
                .and_then(|previous| previous["processId"].as_str())
        })
    }

    pub(super) fn terminal_interaction(
        &mut self,
        params: &Value,
    ) -> Result<Option<SessionEvent>, String> {
        let turn = token(&params["turnId"]).ok_or("missing terminal turn")?;
        let id = token(&params["itemId"]).ok_or("missing terminal item")?;
        self.validate_terminal_observation(turn, id, params)?;
        if self.turn.as_deref() != Some(turn) && !self.completed_turns.contains(turn) {
            return Err("terminal interaction does not match its command".into());
        }
        let incoming_key = (turn.to_owned(), id.to_owned());
        // Exact same-turn observations may establish the first process handle.
        // Cross-turn write_stdin uses the polling turn but the original exec's
        // item/process IDs (Codex 0.165). Require both bound identities and one
        // owner; never join by command text or attach stdin as a new invocation.
        let process = params["processId"].as_str();
        let mut owners = self
            .items
            .iter()
            .filter(|(key, item)| {
                key.1 == id
                    && item["type"] == "commandExecution"
                    && self.terminal_process(key, item) == process
            })
            .map(|(key, _)| key.clone())
            .chain(self.records.iter().filter_map(|record| {
                let item = &record["item"];
                let key = (record["turnId"].as_str()?.to_owned(), id.to_owned());
                (item["id"] == id
                    && item["type"] == "commandExecution"
                    && item["processId"]
                        .as_str()
                        .or_else(|| record[OBSERVED_TERMINAL]["processId"].as_str())
                        .or_else(|| record[OBSERVED_COMMAND_PROCESS].as_str())
                        == process)
                    .then_some(key)
            }));
        let owner = owners.next();
        // The incoming turn can be the poller, not the command owner. Even an
        // exact incoming key cannot disambiguate duplicate item/process pairs.
        if owners.next().is_some() {
            return Err("ambiguous Codex terminal interaction owner".into());
        }
        let key = match owner {
            Some(owner) => owner,
            None if self.items.contains_key(&incoming_key)
                || self.committed.contains(&incoming_key) =>
            {
                incoming_key
            }
            None => return Err("terminal interaction without matching command".into()),
        };
        // A terminal receipt may win the race with its final input notification.
        // Never reopen an already committed command, including cross-turn input.
        if self.committed.contains(&key) {
            return Ok(None);
        }
        let item = self
            .items
            .get(&key)
            .ok_or("terminal interaction without matching command")?;
        if item["type"] != "commandExecution"
            || self
                .terminal_process(&key, item)
                .is_some_and(|process| Some(process) != params["processId"].as_str())
        {
            return Err("terminal interaction does not match its command".into());
        }
        let old = self
            .terminals
            .get(&key)
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|error| error.to_string())?
            .map_or(0, |bytes| bytes.len());
        let bytes = serde_json::to_vec(params)
            .map_err(|error| error.to_string())?
            .len();
        let active_bytes = self.active_bytes.saturating_sub(old).saturating_add(bytes);
        if active_bytes > MAX_HISTORY {
            return Err("Codex active terminal capacity exceeded".into());
        }
        let mut presentation = crate::tools::presentation(item);
        presentation.state = Some(if self.returned_commands.contains(&key) {
            octarium_domain::ActivityState::Succeeded
        } else {
            octarium_domain::ActivityState::Running
        });
        Self::enrich_terminal(&mut presentation, params);
        let tool_call_id = crate::tools::key(&self.thread, &key.0, &key.1);
        self.terminals.insert(key, params.clone());
        self.active_bytes = active_bytes;
        Ok(Some(SessionEvent::ToolPresentationUpdated {
            tool_call_id,
            tool_name: "shell".into(),
            presentation,
        }))
    }
}

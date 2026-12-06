//! Thread-bound delivery of captured Sessions close intents.
use octarium_ui_sessions::controller::closing::CloseIntent;

use crate::runtime::*;

impl Connection {
    pub(crate) fn close_session(&self, intent: CloseIntent) -> Result<(), String> {
        self.panes
            .try_send(PaneIntent::new(intent, |queued, worker| {
                queued.dispatch(&mut worker.session_closes)
            }))
            .map_err(|e| format!("Session close not admitted: {e}"))
    }
}

#[cfg(test)]
pub(crate) mod tests;

impl Worker {
    pub(in crate::runtime) fn retire_close_workspace(&mut self, workspace: &WorkspaceKey) {
        self.session_closes.retire_close_workspace(workspace);
    }

    pub(in crate::runtime) fn poll_closes(&mut self) {
        let observation = &mut self.observation;
        self.session_closes.poll(|workspace, service| {
            if let Some(observation) = observation.as_mut() {
                let state = observation.sessions.workspace_observation();
                if state.workspace == workspace && state.service == service {
                    observation.sessions.refresh_workspace_observation();
                    observation.published_cursor = None;
                }
            }
        });
    }
}

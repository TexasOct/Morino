//! Worker-owned original session close requests. Navigation cannot replace them.
use octarium_sync::PoisonExt;
use octarium_ui_sessions::controller::closing::SessionCloseResult;

use crate::runtime::*;

pub(in crate::runtime) struct Queued {
    workspace: WorkspaceKey,
    key: SessionKey,
    incarnation: u64,
    generation: Option<u64>,
    authority: (u64, ServiceId),
    result: SessionCloseResult,
}

impl Queued {
    pub(in crate::runtime) fn dispatch(self, worker: &mut Worker) {
        if let Err(error) = worker.session_closes.begin_close_session(
            self.workspace,
            self.key,
            self.incarnation,
            self.generation,
            self.authority,
            self.result.clone(),
        ) {
            *self.result.lock_or_recover() = Some(Err((error, false)));
        }
    }

    pub(in crate::runtime) fn refuse(self) {
        *self.result.lock_or_recover() = Some(Err((
            "The connection closed before the close command was sent".into(),
            false,
        )));
    }
}

impl Connection {
    pub(crate) fn close_session(
        &self,
        workspace: WorkspaceKey,
        key: SessionKey,
        incarnation: u64,
        generation: Option<u64>,
        authority: (u64, ServiceId),
    ) -> Result<SessionCloseResult, String> {
        let result = Arc::new(Mutex::new(None));
        self.panes
            .try_send(PaneIntent::CloseSession(Queued {
                workspace,
                key,
                incarnation,
                generation,
                authority,
                result: result.clone(),
            }))
            .map_err(|e| format!("Session close not admitted: {e}"))?;
        Ok(result)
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

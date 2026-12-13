//! Session title operations target the current retained session in the daemon.
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::reading::row::SessionRow;
use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey, WorkspaceKey,
};
use octarium_sync::PoisonExt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenamePhase {
    Pending,
    Completed,
    Failed(String),
    Unknown(String),
}

use self::RenamePhase as Phase;

/// Captured from the current observed row, not the currently selected tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCapture {
    pub request: u64,
    pub service: ServiceId,
    pub session: SessionKey,
    pub opening_incarnation: u64,
}
impl SessionCapture {
    pub fn current(
        &self,
        request: u64,
        scope: Option<(&ServiceId, &WorkspaceKey)>,
        sessions: &[SessionRow],
    ) -> bool {
        let mut matching = sessions.iter().filter(|row| row.key == self.session);
        request == self.request
            && scope == Some((&self.service, &self.session.workspace))
            && self.service.backend == self.session.workspace.backend
            && matching
                .next()
                .is_some_and(|row| row.incarnation == Some(self.opening_incarnation))
            && matching.next().is_none()
    }
}

impl SessionCapture {
    pub fn validate_title(name: &str) -> bool {
        crate::window::tab::validate_session_title(name).is_ok()
            && name.len() <= 256
            && !name.chars().any(char::is_control)
    }
    fn rename(self, name: String) -> Result<Command, String> {
        if !Self::validate_title(&name) {
            return Err("Invalid session title".into());
        }
        Ok(Command::SetSessionTitle {
            session: self.session,
            name: Some(name),
        })
    }
}

#[derive(Clone)]
pub struct SessionTicket(Arc<Mutex<State>>);

struct State {
    phase: Phase,
    original: Option<Original>,
}

struct Original {
    handle: RequestHandle<CommandResult>,
    _backend: BackendHandle,
    _workspace: Arc<dyn Send + Sync>,
}

impl Default for SessionTicket {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            phase: Phase::Pending,
            original: None,
        })))
    }
}

impl SessionTicket {
    pub fn phase(&self) -> Phase {
        self.0.lock_or_recover().phase.clone()
    }

    pub fn fail_before_dispatch(&self, error: String) {
        self.0.lock_or_recover().phase = Phase::Failed(error);
    }

    /// Probe only the original handle.
    pub fn check(&self) -> Result<(), String> {
        let mut state = self.0.lock_or_recover();
        if !matches!(state.phase, Phase::Unknown(_)) {
            return Err("The original rename is not available for observation".into());
        }
        let original = state
            .original
            .as_ref()
            .ok_or("No original rename receipt is available")?;
        state.phase = session_phase(original.handle.try_poll());
        Ok(())
    }
}

#[derive(Default)]
pub struct Renames(HashMap<SessionKey, SessionTicket>);

impl Renames {
    pub fn start(
        &mut self,
        runtime: &tokio::runtime::Handle,
        capture: SessionCapture,
        name: String,
        ticket: SessionTicket,
        original: impl FnOnce() -> Option<(BackendHandle, Arc<dyn Send + Sync>)>,
    ) -> Result<(), String> {
        self.0
            .retain(|_, ticket| matches!(ticket.phase(), Phase::Pending | Phase::Unknown(_)));
        let key = capture.session.clone();
        if self.0.contains_key(&key) {
            return Err("An original session rename is still unresolved".into());
        }
        if self.0.len() >= 8 {
            return Err("Too many unresolved session renames".into());
        }
        let (backend, workspace) =
            original().ok_or("The captured acquired workspace is unavailable")?;
        let command = capture.rename(name)?;
        let submitted = ticket.clone();
        runtime.spawn(async move {
            let handle = match backend.command(command) {
                Ok(handle) => handle,
                Err(error) => {
                    submitted.fail_before_dispatch(error.to_string());
                    return;
                }
            };
            submitted.0.lock_or_recover().original = Some(Original {
                handle: handle.clone(),
                _backend: backend,
                _workspace: workspace,
            });
            loop {
                let result = handle.try_poll();
                if matches!(result, Ok(RequestPoll::Pending)) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
                submitted.0.lock_or_recover().phase = session_phase(result);
                break;
            }
        });
        self.0.insert(key, ticket);
        Ok(())
    }
}

fn session_phase(result: Result<RequestPoll<CommandResult>, octarium_api::BackendError>) -> Phase {
    match result {
        Ok(RequestPoll::Pending) => Phase::Pending,
        Ok(RequestPoll::Ready(Ok(CommandResult::Applied { .. }))) => Phase::Completed,
        Ok(RequestPoll::Ready(Ok(_))) => {
            Phase::Unknown("The original reply does not prove this session rename".into())
        }
        Ok(RequestPoll::Ready(Err(error)))
            if matches!(
                error.code,
                ErrorCode::InvalidInput
                    | ErrorCode::Unsupported
                    | ErrorCode::Denied
                    | ErrorCode::NotOpen
                    | ErrorCode::Rejected
                    | ErrorCode::StaleGeneration
                    | ErrorCode::Busy
                    | ErrorCode::QueueFull
            ) =>
        {
            Phase::Failed(error.to_string())
        }
        Ok(RequestPoll::Ready(Err(error))) | Err(error) => Phase::Unknown(error.to_string()),
    }
}

//! Session title operations target the current retained session in the daemon.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use morino_api::{
    BackendError, BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll,
    ServiceId, SessionKey, WorkspaceKey,
};
use morino_sync::PoisonExt;
use tokio::runtime::Handle;

use crate::reading::row::SessionRow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenamePhase {
    Pending,
    Completed,
    Failed(String),
    Unknown(String),
}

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
    phase: RenamePhase,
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
            phase: RenamePhase::Pending,
            original: None,
        })))
    }
}

impl SessionTicket {
    pub fn phase(&self) -> RenamePhase {
        self.0.lock_or_recover().phase.clone()
    }

    pub fn fail_before_dispatch(&self, error: String) {
        self.0.lock_or_recover().phase = RenamePhase::Failed(error);
    }

    /// Probe only the original handle.
    pub fn check(&self) -> Result<(), String> {
        let mut state = self.0.lock_or_recover();
        if !matches!(state.phase, RenamePhase::Unknown(_)) {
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
        runtime: &Handle,
        capture: SessionCapture,
        name: String,
        ticket: SessionTicket,
        original: impl FnOnce() -> Option<(BackendHandle, Arc<dyn Send + Sync>)>,
    ) -> Result<(), String> {
        self.0.retain(|_, ticket| {
            matches!(
                ticket.phase(),
                RenamePhase::Pending | RenamePhase::Unknown(_)
            )
        });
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

fn session_phase(result: Result<RequestPoll<CommandResult>, BackendError>) -> RenamePhase {
    match result {
        Ok(RequestPoll::Pending) => RenamePhase::Pending,
        Ok(RequestPoll::Ready(Ok(CommandResult::Applied { .. }))) => RenamePhase::Completed,
        Ok(RequestPoll::Ready(Ok(_))) => {
            RenamePhase::Unknown("The original reply does not prove this session rename".into())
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
            RenamePhase::Failed(error.to_string())
        }
        Ok(RequestPoll::Ready(Err(error))) | Err(error) => RenamePhase::Unknown(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use morino_api::{BackendError, BackendId};
    use morino_domain::{RuntimeState, SessionId, workspace::WorkspaceId};
    use tokio::runtime::Handle;

    use super::*;
    use crate::reading::row::RowRecord;

    fn capture() -> SessionCapture {
        let backend = BackendId::parse("naming").unwrap();
        SessionCapture {
            request: 1,
            service: ServiceId {
                backend: backend.clone(),
                epoch: 1,
            },
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend,
                    workspace: WorkspaceId::new(),
                },
                session: SessionId::new("first"),
            },
            opening_incarnation: 1,
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pending_or_unknown_session_rename_refuses_only_the_same_session() {
        let capture = capture();
        let runtime = Handle::current();
        for phase in [
            RenamePhase::Pending,
            RenamePhase::Unknown("lost reply".into()),
        ] {
            let original = SessionTicket::default();
            original.0.lock().unwrap().phase = phase;
            let mut renames = Renames::default();
            renames.0.insert(capture.session.clone(), original);
            let result = renames.start(
                &runtime,
                capture.clone(),
                "Name".into(),
                SessionTicket::default(),
                || panic!("duplicate must not resolve a lane"),
            );
            assert_eq!(
                result.unwrap_err(),
                "An original session rename is still unresolved"
            );
            let mut other = capture.clone();
            other.session.session = SessionId::new("different");
            let result = renames.start(
                &runtime,
                other,
                "Name".into(),
                SessionTicket::default(),
                || None,
            );
            assert_eq!(
                result.unwrap_err(),
                "The captured acquired workspace is unavailable"
            );
        }
    }

    #[test]
    fn session_reply_maps_a_registry_applied_receipt_to_completion() {
        assert_eq!(
            session_phase(Ok(RequestPoll::Pending)),
            RenamePhase::Pending
        );
        assert_eq!(
            session_phase(Ok(RequestPoll::Ready(Ok(CommandResult::Applied {
                revision: 9
            })))),
            RenamePhase::Completed
        );
        let ambiguous = [CommandResult::SessionOpened(capture().session)];
        for result in ambiguous {
            assert!(matches!(
                session_phase(Ok(RequestPoll::Ready(Ok(result)))),
                RenamePhase::Unknown(_)
            ));
        }
        for code in [
            ErrorCode::InvalidInput,
            ErrorCode::Unsupported,
            ErrorCode::Denied,
            ErrorCode::NotOpen,
            ErrorCode::StaleGeneration,
            ErrorCode::Busy,
            ErrorCode::QueueFull,
        ] {
            assert!(matches!(
                session_phase(Ok(RequestPoll::Ready(Err(BackendError::new(
                    code, "refused"
                ))))),
                RenamePhase::Failed(_)
            ));
        }
        for result in [
            Ok(RequestPoll::Ready(Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "late",
            )))),
            Err(BackendError::new(ErrorCode::Closed, "gone")),
        ] {
            assert!(matches!(session_phase(result), RenamePhase::Unknown(_)));
        }
    }

    fn session_row(key: SessionKey, incarnation: Option<u64>) -> SessionRow {
        SessionRow::from_record(RowRecord {
            reading_namespace: 0,
            key,
            title: "Session A".into(),
            state: RuntimeState::Running,
            revision: 1,
            generation: Some(1),
            incarnation,
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            pending_local_queue: Vec::new(),
            recovery_status: String::new(),
            permissions: Vec::new(),
            extension: None,
            permission_timeout: None,
            history_error: None,
        })
    }

    #[test]
    fn session_capture_requires_original_observation_but_not_an_agent() {
        let capture = capture();
        let sessions = vec![session_row(
            capture.session.clone(),
            Some(capture.opening_incarnation),
        )];
        let live_scope = Some((&capture.service, &capture.session.workspace));
        assert!(capture.current(capture.request, live_scope, &sessions));

        let mut stale_request = capture.clone();
        stale_request.request += 1;
        assert!(!stale_request.current(capture.request, live_scope, &sessions));

        let mut stale_service = capture.clone();
        stale_service.service.epoch += 1;
        assert!(!stale_service.current(capture.request, live_scope, &sessions));

        let mut stale_incarnation = capture.clone();
        stale_incarnation.opening_incarnation += 1;
        assert!(!stale_incarnation.current(capture.request, live_scope, &sessions));

        let mut wrong_backend = capture.clone();
        wrong_backend.session.workspace.backend = BackendId::parse("other").unwrap();
        assert!(!wrong_backend.current(capture.request, live_scope, &sessions));

        let other_workspace = WorkspaceKey {
            backend: capture.service.backend.clone(),
            workspace: WorkspaceId::parse("other").unwrap(),
        };
        assert!(!capture.current(
            capture.request,
            Some((&capture.service, &other_workspace)),
            &sessions,
        ));
        assert!(!capture.current(capture.request, None, &sessions));

        let duplicate = vec![sessions[0].clone(), sessions[0].clone()];
        assert!(!capture.current(capture.request, live_scope, &duplicate));
    }
}

//! Original session close authority and command custody.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

use octarium_api::{
    BackendHandle, Command, CommandResult, ErrorCode, RequestHandle, RequestPoll, ServiceId,
    SessionKey, WorkspaceKey,
    identity::{PreparationToken, RuntimeLease},
};
use octarium_sync::PoisonExt;
use octarium_ui_surface::frame::close::{CloseJob, CloseProgress};

use crate::reading::row::SessionRow;

pub struct ClosedSession {
    pub key: SessionKey,
    pub incarnation: Option<u64>,
    pub generation: Option<u64>,
    pub request: u64,
    pub service: Option<ServiceId>,
}

impl ClosedSession {
    pub fn confirms(
        &self,
        revision: u64,
        request: u64,
        service: Option<&ServiceId>,
        rows: &[SessionRow],
    ) -> bool {
        self.request == request
            && self.service.as_ref() == service
            && rows.iter().any(|row| {
                row.key == self.key
                    && row.incarnation == self.incarnation
                    && row.generation == self.generation
                    && row.revision == revision
            })
    }

    pub fn clears_selection(
        &self,
        workspace: Option<&WorkspaceKey>,
        request: u64,
        service: Option<&ServiceId>,
        rows: &[SessionRow],
        selected: Option<&SessionKey>,
    ) -> bool {
        selected == Some(&self.key)
            && (workspace != Some(&self.key.workspace)
                || (request == self.request
                    && service == self.service.as_ref()
                    && !rows.iter().any(|row| {
                        row.key == self.key
                            && (row.incarnation != self.incarnation
                                || row.generation != self.generation)
                    })))
    }

    /// The native identity is the session key and incarnation. A replacement
    /// authority can still use that same body.
    pub fn retires_host(
        &self,
        placements: impl IntoIterator<Item = (SessionKey, Option<u64>, bool)>,
    ) -> bool {
        !placements
            .into_iter()
            .any(|(key, incarnation, same_owner)| {
                key == self.key && incarnation == self.incarnation && !same_owner
            })
    }
}

pub type SessionCloseResult = Arc<Mutex<Option<Result<(), (String, bool)>>>>;

/// Captured tab authority, queued by the window and consumed by the session owner.
pub struct CloseIntent {
    target: Option<CloseTarget>,
    result: SessionCloseResult,
}

struct CloseTarget {
    workspace: WorkspaceKey,
    key: SessionKey,
    incarnation: u64,
    generation: Option<u64>,
    authority: (u64, ServiceId),
}

impl CloseIntent {
    pub fn capture(
        workspace: WorkspaceKey,
        key: SessionKey,
        incarnation: Option<u64>,
        generation: Option<u64>,
        authority_request: u64,
        service: Option<ServiceId>,
    ) -> Result<(Self, Box<dyn CloseJob>), String> {
        let incarnation = incarnation.ok_or("Session opening is unavailable")?;
        let service = service.ok_or("Session service is unavailable")?;
        let result = Arc::new(Mutex::new(None));
        let handle = Box::new(SessionJob(result.clone()));
        Ok((
            Self {
                target: Some(CloseTarget {
                    workspace,
                    key,
                    incarnation,
                    generation,
                    authority: (authority_request, service),
                }),
                result,
            },
            handle,
        ))
    }

    pub fn dispatch(mut self, closes: &mut Closes) {
        let target = self.target.take().expect("captured close target");
        if let Err(error) = closes.begin_close_session(
            target.workspace,
            target.key,
            target.incarnation,
            target.generation,
            target.authority,
            self.result.clone(),
        ) {
            *self.result.lock_or_recover() = Some(Err((error, false)));
        }
    }
}

impl Drop for CloseIntent {
    fn drop(&mut self) {
        if self.target.is_some() {
            *self.result.lock_or_recover() = Some(Err((
                "The connection closed before the close command was sent".into(),
                false,
            )));
        }
    }
}

struct SessionJob(SessionCloseResult);

impl CloseJob for SessionJob {
    fn poll(&self) -> CloseProgress {
        match self.0.lock_or_recover().as_ref() {
            None => CloseProgress::Pending,
            Some(Ok(())) => CloseProgress::Closed,
            Some(Err((error, _))) => CloseProgress::Failed(error.clone()),
        }
    }

    fn confirm(&self) -> Result<(), String> {
        Ok(())
    }

    fn cancel(&self) -> Result<(), String> {
        Err("An admitted session close cannot be cancelled".into())
    }
}

pub struct CloseAuthority {
    pub workspace: WorkspaceKey,
    pub service: ServiceId,
    pub backend: BackendHandle,
    pub owner: Option<Arc<dyn Send + Sync>>,
}
#[derive(PartialEq)]
enum Phase {
    Preparing,
    Committing,
    /// Proven nonexecution left a preparation owned by this original backend.
    /// Admission contention must not strand it behind a dismissible UI failure.
    Cleanup,
    Cancelling,
    /// A terminal transport receipt cannot become a later success. Keep its
    /// original handle/owner/capture, but never repoll or replay business work.
    Unknown,
}
struct SessionClose {
    backend: BackendHandle,
    _workspace: Option<Arc<dyn Send + Sync>>,
    authority_request: u64,
    service: ServiceId,
    key: SessionKey,
    lease: Option<RuntimeLease>,
    token: Option<PreparationToken>,
    handle: RequestHandle<CommandResult>,
    phase: Phase,
    result: SessionCloseResult,
}

#[cfg(test)]
mod tests;

/// Execution ambiguity is explicit, not inferred merely from a commit phase.
fn ambiguous(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::UnknownOutcome
            | ErrorCode::PartialTeardown
            | ErrorCode::Closed
            | ErrorCode::WorkerFailed
            | ErrorCode::ReadFailed
            | ErrorCode::WriteFailed
            | ErrorCode::SynchronizationFailed
            | ErrorCode::DeadlineExceeded
    )
}
/// A terminal operation receipt is distinct from a failed observation. Preparing
/// cannot have executed teardown. Commit prefers the handle's structured
/// pre-execution settlement proof (`settled_without_effect`) over error detail,
/// falling back to the un-scoped wire refusal only when crossing IPC.
fn terminal_ambiguous(
    phase: &Phase,
    settled_without_effect: bool,
    error: &octarium_api::BackendError,
) -> bool {
    if settled_without_effect
        || (error.code == ErrorCode::DeadlineExceeded
            && (*phase == Phase::Preparing
                || (*phase == Phase::Committing
                    && error.detail == "preparation admission deadline exceeded"
                    && error.resource.is_none())))
    {
        return false;
    }
    ambiguous(error.code)
}
#[derive(Default)]
pub struct Closes {
    close_workspaces: HashMap<u64, CloseAuthority>,
    closing_sessions: Vec<SessionClose>,
}

impl Closes {
    pub fn register(&mut self, request: u64, authority: CloseAuthority) {
        self.close_workspaces.insert(request, authority);
    }

    pub fn revoke_authorities(&mut self) {
        self.close_workspaces.clear();
    }

    pub fn pending_count(&self) -> usize {
        self.closing_sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.closing_sessions.is_empty()
    }

    pub fn retire_close_workspace(&mut self, workspace: &WorkspaceKey) {
        self.close_workspaces
            .retain(|_, owner| &owner.workspace != workspace);
    }
    pub fn begin_close_session(
        &mut self,
        workspace: WorkspaceKey,
        key: SessionKey,
        incarnation: u64,
        generation: Option<u64>,
        authority: (u64, ServiceId),
        result: SessionCloseResult,
    ) -> Result<(), String> {
        // A placement's immutable source request chooses the original authority,
        // never whichever service most recently opened the same workspace key.
        let (authority_request, captured_service) = authority;
        let owner = self
            .close_workspaces
            .get(&authority_request)
            .filter(|owner| {
                owner.workspace == workspace
                    && key.workspace == workspace
                    && owner.service == captured_service
            })
            .ok_or("Session workspace authority is no longer available")?;
        let service = owner.service.clone();
        let lease = generation.map(|generation| RuntimeLease {
            service: service.clone(),
            session: key.clone(),
            generation,
        });
        let backend = owner.backend.clone();
        let handle = backend
            .command(Command::PrepareSessionCloseAtBy {
                session: key.clone(),
                incarnation,
                lease: lease.clone(),
                admission_deadline: Instant::now()
                    + octarium_api::requests::PREPARATION_ADMISSION_BUDGET,
            })
            .map_err(|e| crate::controller::error_copy::user_facing_error_summary(&e))?;
        self.closing_sessions.push(SessionClose {
            backend,
            _workspace: owner.owner.clone(),
            authority_request,
            service,
            key,
            lease,
            token: None,
            handle,
            phase: Phase::Preparing,
            result,
        });
        Ok(())
    }

    pub fn poll(&mut self, refresh: impl FnMut(&WorkspaceKey, &ServiceId)) {
        self.poll_closes_with(|close| close.handle.try_poll(), refresh);
    }
    fn poll_closes_with(
        &mut self,
        mut poll: impl FnMut(
            &SessionClose,
        ) -> Result<RequestPoll<CommandResult>, octarium_api::BackendError>,
        mut refresh: impl FnMut(&WorkspaceKey, &ServiceId),
    ) {
        let authorities = &self.close_workspaces;
        self.closing_sessions.retain_mut(|close| {
            if close.phase == Phase::Unknown {
                return true;
            }
            if close.phase == Phase::Cleanup {
                let token = close.token.as_ref().expect("owned close preparation");
                match close.backend.command(Command::CancelSessionClose {
                    token: token.clone(),
                }) {
                    Ok(handle) => {
                        close.handle = handle;
                        close.phase = Phase::Cancelling;
                    }
                    // Synchronous non-admission never surrenders token custody.
                    Err(error) if !ambiguous(error.code) => {}
                    // Do not retry an ambiguously admitted cancellation either.
                    Err(_) => close.phase = Phase::Unknown,
                }
                return true;
            }
            let outcome = match poll(close) {
                Ok(RequestPoll::Pending) => return true,
                // Observer contention is not an operation result.
                Err(error) if error.code == ErrorCode::Busy => return true,
                Err(error) => Err((
                    crate::controller::error_copy::user_facing_error_summary(&error),
                    true,
                )),
                Ok(RequestPoll::Ready(Err(error))) => Err((
                    crate::controller::error_copy::user_facing_error_summary(&error),
                    terminal_ambiguous(&close.phase, close.handle.settled_without_effect(), &error),
                )),
                Ok(RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared {
                    token,
                    session,
                    lease,
                }))) if close.phase == Phase::Preparing
                    && session == close.key
                    && lease == close.lease
                    && token.service == close.service =>
                {
                    let valid = authorities
                        .get(&close.authority_request)
                        .is_some_and(|owner| {
                            owner.workspace == close.key.workspace
                                && owner.service == close.service
                                && Arc::ptr_eq(&owner.backend, &close.backend)
                        });
                    // Keep custody independent of both commit's moved command
                    // and its receipt. Only a definite nonexecution refusal may
                    // enter cleanup; uncertain destructive work is never cancelled.
                    close.token = Some(token.clone());
                    if !valid {
                        close.phase = Phase::Cleanup;
                        *close.result.lock_or_recover() = Some(Err((
                            "Session close authority was retired before commit".into(),
                            false,
                        )));
                        return true;
                    }
                    close.phase = Phase::Committing;
                    match close.backend.command(Command::CommitSessionClose { token }) {
                        Ok(handle) => {
                            close.handle = handle;
                            return true;
                        }
                        Err(error) => Err((
                            crate::controller::error_copy::user_facing_error_summary(&error),
                            ambiguous(error.code),
                        )),
                    }
                }
                Ok(RequestPoll::Ready(Ok(CommandResult::Applied { revision: 0 })))
                    if close.phase == Phase::Cancelling =>
                {
                    // UI failure may already have been dismissed or retried; it
                    // never owned this worker cleanup or authorizes settlement.
                    return false;
                }
                Ok(RequestPoll::Ready(Ok(CommandResult::Released { lease })))
                    if close.phase == Phase::Committing && close.lease.as_ref() == Some(&lease) =>
                {
                    Ok(())
                }
                Ok(RequestPoll::Ready(Ok(CommandResult::Applied { revision: 0 })))
                    if close.phase == Phase::Committing && close.lease.is_none() =>
                {
                    Ok(())
                }
                Ok(RequestPoll::Ready(Ok(_))) => {
                    Err(("Unexpected session close receipt".into(), true))
                }
            };
            if outcome.is_ok() {
                refresh(&close.key.workspace, &close.service);
            }
            let unknown = matches!(&outcome, Err((_, true)));
            let cleanup = !unknown && outcome.is_err() && close.token.is_some();
            // Cleanup observation cannot rewrite the already-published close
            // failure into success or a new UI lifecycle.
            if close.phase != Phase::Cancelling {
                *close.result.lock_or_recover() = Some(outcome);
            }
            if unknown {
                close.phase = Phase::Unknown;
            } else if cleanup {
                close.phase = Phase::Cleanup;
            }
            unknown || cleanup
        });
    }
}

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

#[cfg(test)]
mod tests {
    //! Pure original-handle fixtures: no daemon, socket, PTY or native window.
    use octarium_api::{
        Backend, BackendError, BackendId, Cancellation, Capabilities, Query, QueryResult,
        RequestId, SnapshotSubscription, Wake,
        identity::{PreparationToken, ResourceKey},
        requests::{Completion, RequestQueue, RequestReceiver},
    };
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn losing_the_close_mailbox_settles_the_unsent_receipt() {
        let backend = BackendId::parse("session-close").unwrap();
        let workspace = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        };
        let (intent, handle) = CloseIntent::capture(
            workspace.clone(),
            SessionKey {
                workspace,
                session: SessionId::new("session"),
            },
            Some(8),
            Some(9),
            7,
            Some(ServiceId { backend, epoch: 1 }),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        assert!(tx.try_send(intent).is_ok());
        assert!(matches!(handle.poll(), CloseProgress::Pending));
        drop(rx);
        assert!(matches!(handle.poll(), CloseProgress::Failed(error)
        if error == "The connection closed before the close command was sent"));
    }

    pub(crate) struct Transport {
        service: ServiceId,
        queue: RequestQueue<Command, CommandResult>,
        receiver: Mutex<RequestReceiver<Command, CommandResult>>,
        pub(crate) commands: Mutex<Vec<Command>>,
        refusal: Mutex<Option<ErrorCode>>,
    }
    impl Transport {
        pub(crate) fn new(epoch: u128) -> Arc<Self> {
            let service = ServiceId {
                backend: BackendId::parse("close-custody").unwrap(),
                epoch,
            };
            let (queue, receiver) = RequestQueue::bounded(service.clone(), 32.try_into().unwrap());
            Arc::new(Self {
                service,
                queue,
                receiver: Mutex::new(receiver),
                commands: Mutex::new(Vec::new()),
                refusal: Mutex::new(None),
            })
        }
        pub(crate) fn next(&self) -> Completion<CommandResult> {
            self.receiver.lock().unwrap().try_recv().unwrap().completion
        }
    }
    impl Backend for Transport {
        fn identity(&self) -> ServiceId {
            self.service.clone()
        }
        fn capabilities(&self) -> Capabilities {
            panic!("no capability lookup needed")
        }
        fn command(&self, command: Command) -> Result<RequestHandle<CommandResult>, BackendError> {
            self.commands.lock().unwrap().push(command.clone());
            if let Some(code) = self.refusal.lock().unwrap().take() {
                return Err(BackendError::new(code, "definitive admission refusal"));
            }
            self.queue.submit(command)
        }
        fn query(&self, _: Query) -> Result<RequestHandle<QueryResult>, BackendError> {
            panic!("close must never query replacement authority")
        }
        fn snapshot_subscribe(
            &self,
            _: Vec<ResourceKey>,
            _: Option<Wake>,
        ) -> Result<SnapshotSubscription, BackendError> {
            panic!("no observation needed")
        }
        fn cancel(&self, _: &RequestId) -> Result<Cancellation, BackendError> {
            panic!("cancel exact preparation token, not generic request")
        }
    }
    pub(crate) fn key() -> SessionKey {
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("close-custody").unwrap(),
                workspace: WorkspaceId::parse("one").unwrap(),
            },
            session: SessionId::new("original"),
        }
    }
    fn worker() -> Closes {
        Closes::default()
    }

    impl Closes {
        fn poll_closes(&mut self) {
            self.poll(|_, _| {});
        }
    }

    struct Harness {
        worker: Closes,
        queued: Option<SessionCloseResult>,
    }

    impl Harness {
        fn new(transport: &Arc<Transport>) -> Self {
            let mut worker = worker();
            worker.register(
                1,
                CloseAuthority {
                    workspace: key().workspace,
                    service: transport.identity(),
                    backend: transport.clone(),
                    owner: None,
                },
            );
            Self {
                worker,
                queued: None,
            }
        }

        fn queue(&mut self) -> SessionCloseResult {
            let result = Arc::new(Mutex::new(None));
            self.queued = Some(result.clone());
            result
        }

        fn pump(&mut self, original: &Transport) {
            if let Some(result) = self.queued.take()
                && let Err(error) = self.worker.begin_close_session(
                    key().workspace,
                    key(),
                    1,
                    None,
                    (1, original.identity()),
                    result.clone(),
                )
            {
                *result.lock().unwrap() = Some(Err((error, false)));
            }
            self.worker.poll_closes();
        }

        fn pending_closes(&self) -> usize {
            self.worker.closing_sessions.len()
        }
    }

    fn pending(
        committing: bool,
    ) -> (
        Closes,
        Arc<Transport>,
        Completion<CommandResult>,
        SessionCloseResult,
    ) {
        let transport = Transport::new(1);
        let handle = transport
            .command(Command::CommitSessionClose {
                token: PreparationToken {
                    service: transport.identity(),
                    sequence: 1,
                    revision: 0,
                },
            })
            .unwrap();
        let completion = transport.next();
        completion.begin_execution().unwrap();
        let result = Arc::new(Mutex::new(None));
        let mut worker = worker();
        worker.close_workspaces.insert(
            1,
            CloseAuthority {
                workspace: key().workspace,
                service: transport.identity(),
                backend: transport.clone(),
                owner: None,
            },
        );
        worker.closing_sessions.push(SessionClose {
            backend: transport.clone(),
            _workspace: None,
            authority_request: 1,
            service: transport.identity(),
            key: key(),
            lease: None,
            token: committing.then(|| PreparationToken {
                service: transport.identity(),
                sequence: 1,
                revision: 0,
            }),
            handle,
            phase: if committing {
                Phase::Committing
            } else {
                Phase::Preparing
            },
            result: result.clone(),
        });
        (worker, transport, completion, result)
    }
    #[test]
    fn ready_busy_commit_is_definitive_failure_not_unknown() {
        let (mut worker, _, completion, result) = pending(true);
        completion
            .complete(Err(BackendError::new(ErrorCode::Busy, "terminal refusal")))
            .unwrap();
        worker.poll_closes();
        assert!(
            !result
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .1
        );
    }
    #[test]
    fn rejected_commit_admission_is_definitive_failure_not_unknown() {
        let (mut worker, transport, completion, result) = pending(false);
        *transport.refusal.lock().unwrap() = Some(ErrorCode::Rejected);
        completion
            .complete(Ok(CommandResult::SessionClosePrepared {
                token: PreparationToken {
                    service: transport.identity(),
                    sequence: 1,
                    revision: 0,
                },
                session: key(),
                lease: None,
            }))
            .unwrap();
        worker.poll_closes();
        assert!(
            !result
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .1
        );
    }
    #[test]
    fn actual_unknown_retains_original_transport_handle_without_replay() {
        let (mut worker, transport, completion, result) = pending(true);
        let original = worker.closing_sessions[0].handle.id().clone();
        completion
            .complete(Err(BackendError::new(
                ErrorCode::UnknownOutcome,
                "lost remote receipt",
            )))
            .unwrap();
        worker.poll_closes();
        assert!(
            result
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .1
        );
        assert_eq!(
            worker.closing_sessions.len(),
            1,
            "unknown must retain original custody"
        );
        for _ in 0..4 {
            worker.poll_closes();
        }
        assert_eq!(worker.closing_sessions[0].handle.id(), &original);
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
    }
    #[test]
    fn prepare_terminal_deadline_is_definite_without_teardown() {
        let (mut worker, transport, completion, result) = pending(false);
        completion
            .complete(Err(BackendError::new(
                ErrorCode::DeadlineExceeded,
                "preparation execution expired before close admission",
            )))
            .unwrap();
        worker.poll_closes();
        assert!(
            !result
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .1
        );
        assert!(worker.closing_sessions.is_empty());
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
    }
    #[test]
    fn executed_commit_deadline_and_partial_teardown_keep_unknown_custody() {
        for (code, detail) in [
            (
                ErrorCode::DeadlineExceeded,
                "runtime release deadline exceeded",
            ),
            (
                ErrorCode::PartialTeardown,
                "resource release partially completed",
            ),
        ] {
            let (mut worker, transport, completion, result) = pending(true);
            let original = worker.closing_sessions[0].handle.id().clone();
            completion
                .complete(Err(BackendError::new(code, detail)))
                .unwrap();
            worker.poll_closes();
            assert!(
                result
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap_err()
                    .1
            );
            for _ in 0..4 {
                worker.poll_closes();
            }
            assert_eq!(worker.closing_sessions.len(), 1);
            assert!(worker.closing_sessions[0].phase == Phase::Unknown);
            assert_eq!(worker.closing_sessions[0].handle.id(), &original);
            assert_eq!(transport.commands.lock().unwrap().len(), 1);
        }
    }
    #[test]
    fn admission_deadline_does_not_classify_a_resource_scoped_execution_error() {
        let mut error = BackendError::new(
            ErrorCode::DeadlineExceeded,
            "preparation admission deadline exceeded",
        );
        error.resource = Some(Box::new(
            octarium_api::identity::ResourceKey::Session(key()),
        ));
        assert!(terminal_ambiguous(&Phase::Committing, false, &error));
        assert!(!terminal_ambiguous(&Phase::Preparing, false, &error));
        assert!(!terminal_ambiguous(&Phase::Committing, true, &error));
    }
    #[test]
    fn pending_keeps_exact_original_handle() {
        let (mut worker, transport, completion, result) = pending(true);
        let original = worker.closing_sessions[0].handle.id().clone();
        for _ in 0..4 {
            worker.poll_closes();
        }
        assert_eq!(worker.closing_sessions[0].handle.id(), &original);
        assert!(result.lock().unwrap().is_none());
        completion
            .complete(Ok(CommandResult::Applied { revision: 0 }))
            .unwrap();
        worker.poll_closes();
        assert_eq!(*result.lock().unwrap(), Some(Ok(())));
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
    }

    pub(crate) fn prepared(transport: &Transport, session: SessionKey) {
        let completion = transport.next();
        completion.begin_execution().unwrap();
        completion
            .complete(Ok(CommandResult::SessionClosePrepared {
                token: PreparationToken {
                    service: transport.identity(),
                    sequence: 73,
                    revision: 0,
                },
                session,
                lease: None,
            }))
            .unwrap();
    }
    pub(crate) fn finish(transport: &Transport, outcome: Result<CommandResult, BackendError>) {
        let completion = transport.next();
        completion.begin_execution().unwrap();
        completion.complete(outcome).unwrap();
    }
    #[test]
    fn refused_commit_keeps_cleanup_until_original_token_cancel_completes() {
        let old = Transport::new(1);
        let replacement = Transport::new(2);
        let mut h = Harness::new(&old);
        let result = h.queue();
        h.pump(&old);
        *old.refusal.lock().unwrap() = Some(ErrorCode::Busy);
        prepared(&old, key());
        h.pump(&old);
        assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
        assert_eq!(
            h.pending_closes(),
            1,
            "definite failure still owns prepared token cleanup"
        );
        h.worker.retire_close_workspace(&key().workspace);
        h.worker.close_workspaces.insert(
            2,
            CloseAuthority {
                workspace: key().workspace,
                service: replacement.identity(),
                backend: replacement.clone(),
                owner: None,
            },
        );
        // A dismissible UI may drop its receipt; worker cleanup has independent custody.
        drop(result);
        *old.refusal.lock().unwrap() = Some(ErrorCode::Busy);
        h.pump(&old);
        assert_eq!(
            h.pending_closes(),
            1,
            "cancel admission Busy must retain token"
        );
        h.pump(&old);
        let cancel = h.worker.closing_sessions[0].handle.id().clone();
        for _ in 0..4 {
            h.pump(&old);
        }
        assert_eq!(h.worker.closing_sessions[0].handle.id(), &cancel);
        let commands = old.commands.lock().unwrap();
        assert_eq!(
            commands
                .iter()
                .filter(|c| matches!(c, Command::CommitSessionClose { .. }))
                .count(),
            1
        );
        let tokens = commands
            .iter()
            .filter_map(|c| match c {
                Command::CancelSessionClose { token } => Some(token),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            tokens.len(),
            2,
            "one refused cancellation then one admitted original cancellation"
        );
        assert!(
            tokens
                .iter()
                .all(|t| t.sequence == 73 && t.service == old.identity() && t.revision == 0)
        );
        drop(commands);
        assert!(replacement.commands.lock().unwrap().is_empty());
        finish(&old, Ok(CommandResult::Applied { revision: 0 }));
        h.pump(&old);
        assert_eq!(h.pending_closes(), 0);
    }
    #[test]
    fn cleanup_terminal_busy_retries_cancel_only_and_pending_keeps_original_handle() {
        let (mut worker, transport, completion, result) = pending(true);
        completion
            .complete(Err(BackendError::new(
                ErrorCode::Busy,
                "commit not admitted",
            )))
            .unwrap();
        worker.poll_closes();
        assert!(worker.closing_sessions[0].phase == Phase::Cleanup);
        worker.poll_closes();
        let first = transport.next();
        assert!(
            first
                .refuse_before_execution(BackendError::new(
                    ErrorCode::Busy,
                    "cancel queued refusal"
                ))
                .unwrap()
        );
        worker.poll_closes();
        assert!(worker.closing_sessions[0].phase == Phase::Cleanup);
        worker.poll_closes();
        let original = worker.closing_sessions[0].handle.id().clone();
        worker.poll_closes_with(
            |_| Err(BackendError::new(ErrorCode::Busy, "observer contention")),
            |_, _| {},
        );
        for _ in 0..3 {
            worker.poll_closes();
        }
        assert_eq!(worker.closing_sessions[0].handle.id(), &original);
        assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
        let commands = transport.commands.lock().unwrap();
        assert_eq!(commands.len(), 3);
        assert!(commands[1..].iter().all(|c| matches!(c,
        Command::CancelSessionClose { token } if token.sequence == 1 && token.service == transport.identity())));
        drop(commands);
        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        worker.poll_closes();
        assert!(worker.closing_sessions.is_empty());
        assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
    }
    #[test]
    fn ambiguous_cleanup_receipt_retains_token_without_retry_or_ui_rewrite() {
        for code in [
            ErrorCode::UnknownOutcome,
            ErrorCode::DeadlineExceeded,
            ErrorCode::PartialTeardown,
        ] {
            let (mut worker, transport, completion, result) = pending(true);
            completion
                .complete(Err(BackendError::new(
                    ErrorCode::Busy,
                    "commit not admitted",
                )))
                .unwrap();
            worker.poll_closes();
            worker.poll_closes();
            let original = worker.closing_sessions[0].handle.id().clone();
            finish(
                &transport,
                Err(BackendError::new(code, "cancellation receipt lost")),
            );
            worker.poll_closes();
            for _ in 0..4 {
                worker.poll_closes();
            }

            assert!(worker.closing_sessions[0].phase == Phase::Unknown);
            assert_eq!(worker.closing_sessions[0].handle.id(), &original);
            assert_eq!(
                worker.closing_sessions[0].token.as_ref().unwrap().sequence,
                1
            );
            assert_eq!(transport.commands.lock().unwrap().len(), 2);
            assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
        }
    }
    #[test]
    fn service_replacement_before_delayed_admission_never_rebinds() {
        let old = Transport::new(1);
        let replacement = Transport::new(2);
        let mut h = Harness::new(&old);
        let result = h.queue();
        h.worker.retire_close_workspace(&key().workspace);
        h.worker.close_workspaces.insert(
            2,
            CloseAuthority {
                workspace: key().workspace,
                service: replacement.identity(),
                backend: replacement.clone(),
                owner: None,
            },
        );
        h.pump(&old);
        assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
        assert!(old.commands.lock().unwrap().is_empty());
        assert!(replacement.commands.lock().unwrap().is_empty());
    }
    #[test]
    fn invalidation_before_prepared_cancels_exact_original_once_and_retains_receipt() {
        let old = Transport::new(1);
        let mut h = Harness::new(&old);
        let result = h.queue();
        h.pump(&old);
        h.worker.retire_close_workspace(&key().workspace);
        prepared(&old, key());
        h.pump(&old);
        h.pump(&old);
        assert!(
            matches!(&old.commands.lock().unwrap()[1], Command::CancelSessionClose {token} if token.sequence == 73 && token.service == old.identity())
        );
        let original = h.worker.closing_sessions[0].handle.id().clone();
        for _ in 0..4 {
            h.pump(&old);
        }
        assert_eq!(h.worker.closing_sessions[0].handle.id(), &original);
        assert_eq!(old.commands.lock().unwrap().len(), 2);
        finish(&old, Ok(CommandResult::Applied { revision: 0 }));
        h.pump(&old);
        assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
        assert!(h.worker.closing_sessions.is_empty());
    }
    #[test]
    fn unrelated_focus_and_post_commit_revocation_do_not_cancel_original() {
        let old = Transport::new(1);
        let mut h = Harness::new(&old);
        let result = h.queue();
        h.pump(&old);
        let mut other = key().workspace;
        other.workspace = WorkspaceId::parse("other").unwrap();
        h.worker.retire_close_workspace(&other);
        prepared(&old, key());
        h.pump(&old);
        assert!(matches!(
            old.commands.lock().unwrap()[1],
            Command::CommitSessionClose { .. }
        ));
        h.worker.retire_close_workspace(&key().workspace);
        for _ in 0..4 {
            h.pump(&old);
        }
        finish(&old, Ok(CommandResult::Applied { revision: 0 }));
        h.pump(&old);
        assert_eq!(*result.lock().unwrap(), Some(Ok(())));
        assert_eq!(old.commands.lock().unwrap().len(), 2);
    }
    #[test]
    fn outer_busy_retains_exact_handle_then_original_can_complete() {
        let (mut worker, transport, completion, result) = pending(true);
        let original = worker.closing_sessions[0].handle.id().clone();
        worker.poll_closes_with(
            |_| {
                Err(BackendError::new(
                    ErrorCode::Busy,
                    "observation lock contention",
                ))
            },
            |_, _| {},
        );
        assert_eq!(worker.closing_sessions[0].handle.id(), &original);
        assert!(result.lock().unwrap().is_none());
        completion
            .complete(Ok(CommandResult::Applied { revision: 0 }))
            .unwrap();
        worker.poll_closes();
        assert_eq!(*result.lock().unwrap(), Some(Ok(())));
        assert_eq!(transport.commands.lock().unwrap().len(), 1);
    }

    #[test]
    fn revoking_authority_keeps_the_admitted_workspace_lease_until_settlement() {
        let transport = Transport::new(1);
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let mut closes = Closes::default();
        closes.register(
            1,
            CloseAuthority {
                workspace: key().workspace,
                service: transport.identity(),
                backend: transport.clone(),
                owner: Some(lease),
            },
        );
        let result = SessionCloseResult::default();
        closes
            .begin_close_session(
                key().workspace,
                key(),
                1,
                None,
                (1, transport.identity()),
                result.clone(),
            )
            .unwrap();
        prepared(&transport, key());
        closes.poll_closes();
        closes.retire_close_workspace(&key().workspace);
        assert!(weak.upgrade().is_some());

        finish(&transport, Ok(CommandResult::Applied { revision: 0 }));
        closes.poll_closes();
        assert_eq!(*result.lock().unwrap(), Some(Ok(())));
        assert!(weak.upgrade().is_none());
    }
}

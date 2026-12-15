//! Pure original-handle fixtures: no daemon, socket, PTY or native window.
use octarium_api::{
    Backend, BackendError, BackendId, Cancellation, Capabilities, Query, QueryResult, RequestId,
    SnapshotSubscription, Wake,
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
            .refuse_before_execution(BackendError::new(ErrorCode::Busy, "cancel queued refusal"))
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

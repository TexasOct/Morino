//! Pure original-handle fixtures: no daemon, socket, PTY or native window.
use octarium_api::{
    Backend, BackendError, BackendId, Cancellation, Capabilities, Query, QueryResult, RequestId,
    SnapshotSubscription, Wake,
    identity::{PreparationToken, ResourceKey},
    requests::{Completion, RequestQueue, RequestReceiver},
};
use octarium_domain::{SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId};

use crate::runtime::session::closing::*;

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
pub(in crate::runtime) fn worker() -> Worker {
    let (_, inbox) = mailbox::channel();
    Worker {
        terminal: Arc::default(),
        terminals: Arc::default(),
        editors: Arc::default(),
        backend: BackendOwner::new(
            crate::management::LocalProfile::attach(std::path::PathBuf::new()),
            std::path::PathBuf::new(),
        ),
        daemons: daemons::DaemonPool::default(),
        actions: Arc::default(),
        latest: Arc::default(),
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        observation: None,
        model: Snapshot::connecting(1),
        reconnect: ReconnectState::default(),
        retained_service: None,
        retain_content: false,
        inbox,
        warm_readings: Default::default(),
        pending_files_changed: false,
        pane_intents: mpsc::sync_channel(1).1,
        reading_demand: Default::default(),
        git_demand: Default::default(),
        file_creates: files::create::Owner::new(),
        project_roots: mpsc::sync_channel(1).1,
        creation_intents: mpsc::sync_channel(1).1,
        creation: None,
        first_prompts: Vec::new(),
        renames: HashMap::new(),
        session_renames: Default::default(),
        closing_sessions: Vec::new(),
        close_workspaces: HashMap::new(),
        workspace_lanes: Arc::default(),
        session: SessionHandle::default(),
        draft_factory: None,
        viewport_cache: Default::default(),
        bookmarks: Default::default(),
        viewport_handoffs: Default::default(),
        snapshots: HashMap::new(),
        retired_sessions: Vec::new(),
        locale: Arc::new(Mutex::new(SupportedLocale::default())),
        locale_applied: SupportedLocale::default(),
        local_preferences: Arc::default(),
        presentation: Arc::default(),
        files: None,
        git: GitReader::start().unwrap(),
        git_status_cache: Default::default(),
        files_tree_cache: Default::default(),
        files_incarnation: 0,
        files_admission_error: None,
        projected_rows: 0,
        tasks: tasks::TaskRunner::default(),
        task_outcomes: Arc::default(),
        pending_editor: None,
        pending_preferences: None,
        git_probe_key: None,
        git_probe_at: None,
    }
}
fn pending(
    committing: bool,
) -> (
    Worker,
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
    assert!(terminal_ambiguous(&Phase::Committing, &error));
    assert!(!terminal_ambiguous(&Phase::Preparing, &error));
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

pub(crate) struct Harness {
    pub(crate) connection: Connection,
    worker: Worker,
}
impl Harness {
    pub(crate) fn new(transport: &Arc<Transport>) -> Self {
        let mut worker = worker();
        let (panes, pane_intents) = mpsc::sync_channel(16);
        worker.pane_intents = pane_intents;
        worker.close_workspaces.insert(
            1,
            CloseAuthority {
                workspace: key().workspace,
                service: transport.identity(),
                backend: transport.clone(),
                owner: None,
            },
        );
        let (sessions, inbox) = mailbox::channel();
        worker.inbox = inbox;
        let connection = Connection {
            worker_notify: Arc::default(),
            terminal: worker.terminal.clone(),
            terminals: worker.terminals.clone(),
            actions: worker.actions.clone(),
            latest: worker.latest.clone(),
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            local_preferences: worker.local_preferences.clone(),
            presentation: worker.presentation.clone(),
            sessions: Rc::new(sessions),
            locale: worker.locale.clone(),
            panes,
            reading_demand: worker.reading_demand.clone(),
            git_demand: worker.git_demand.clone(),
            registry_refreshes: Default::default(),
            file_creates: worker.file_creates.clone(),
            projects: mpsc::sync_channel(1).0,
            creations: mpsc::sync_channel(1).0,
            editors: worker.editors.clone(),
            workspace_lanes: worker.workspace_lanes.clone(),
        };
        Self { connection, worker }
    }
    pub(crate) fn pump(&mut self) {
        self.worker.pane_commands();
        self.worker.poll_closes();
    }
    pub(crate) fn pending_closes(&self) -> usize {
        self.worker.closing_sessions.len()
    }
    pub(crate) fn add_editor(&self, editor: Editor) {
        self.worker
            .editors
            .lock()
            .unwrap()
            .insert(key().workspace, editor);
    }
    pub(crate) fn detach(&mut self) -> Connection {
        let (sessions, _) = mailbox::channel();
        std::mem::replace(
            &mut self.connection,
            Connection {
                worker_notify: Arc::default(),
                terminal: Arc::default(),
                terminals: Arc::default(),
                actions: Arc::default(),
                latest: Arc::default(),
                request: Arc::new(AtomicU64::new(1)),
                stop: Arc::new(AtomicBool::new(false)),
                local_preferences: Arc::default(),
                presentation: Arc::default(),
                sessions: Rc::new(sessions),
                locale: Arc::default(),
                panes: mpsc::sync_channel(1).0,
                reading_demand: Default::default(),
                git_demand: Default::default(),
                registry_refreshes: Default::default(),
                file_creates: files::create::Owner::new(),
                projects: mpsc::sync_channel(1).0,
                creations: mpsc::sync_channel(1).0,
                editors: Arc::default(),
                workspace_lanes: Arc::default(),
            },
        )
    }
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
    let result = h
        .connection
        .close_session(key().workspace, key(), 1, None, (1, old.identity()))
        .unwrap();
    h.pump();
    *old.refusal.lock().unwrap() = Some(ErrorCode::Busy);
    prepared(&old, key());
    h.pump();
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
    h.pump();
    assert_eq!(
        h.pending_closes(),
        1,
        "cancel admission Busy must retain token"
    );
    h.pump();
    let cancel = h.worker.closing_sessions[0].handle.id().clone();
    for _ in 0..4 {
        h.pump();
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
    h.pump();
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
    worker.poll_closes_with(|_| Err(BackendError::new(ErrorCode::Busy, "observer contention")));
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
    let result = h
        .connection
        .close_session(key().workspace, key(), 1, None, (1, old.identity()))
        .unwrap();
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
    h.pump();
    assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
    assert!(old.commands.lock().unwrap().is_empty());
    assert!(replacement.commands.lock().unwrap().is_empty());
}
#[test]
fn invalidation_before_prepared_cancels_exact_original_once_and_retains_receipt() {
    let old = Transport::new(1);
    let mut h = Harness::new(&old);
    let result = h
        .connection
        .close_session(key().workspace, key(), 1, None, (1, old.identity()))
        .unwrap();
    h.pump();
    h.worker.retire_close_workspace(&key().workspace);
    prepared(&old, key());
    h.pump();
    h.pump();
    assert!(
        matches!(&old.commands.lock().unwrap()[1], Command::CancelSessionClose {token} if token.sequence == 73 && token.service == old.identity())
    );
    let original = h.worker.closing_sessions[0].handle.id().clone();
    for _ in 0..4 {
        h.pump();
    }
    assert_eq!(h.worker.closing_sessions[0].handle.id(), &original);
    assert_eq!(old.commands.lock().unwrap().len(), 2);
    finish(&old, Ok(CommandResult::Applied { revision: 0 }));
    h.pump();
    assert!(matches!(*result.lock().unwrap(), Some(Err((_, false)))));
    assert!(h.worker.closing_sessions.is_empty());
}
#[test]
fn unrelated_focus_and_post_commit_revocation_do_not_cancel_original() {
    let old = Transport::new(1);
    let mut h = Harness::new(&old);
    let result = h
        .connection
        .close_session(key().workspace, key(), 1, None, (1, old.identity()))
        .unwrap();
    h.pump();
    let mut other = key().workspace;
    other.workspace = WorkspaceId::parse("other").unwrap();
    h.worker.retire_close_workspace(&other);
    h.worker.request.store(9, Ordering::Release);
    prepared(&old, key());
    h.pump();
    assert!(matches!(
        old.commands.lock().unwrap()[1],
        Command::CommitSessionClose { .. }
    ));
    h.worker.retire_close_workspace(&key().workspace);
    for _ in 0..4 {
        h.pump();
    }
    finish(&old, Ok(CommandResult::Applied { revision: 0 }));
    h.pump();
    assert_eq!(*result.lock().unwrap(), Some(Ok(())));
    assert_eq!(old.commands.lock().unwrap().len(), 2);
}
#[test]
fn outer_busy_retains_exact_handle_then_original_can_complete() {
    let (mut worker, transport, completion, result) = pending(true);
    let original = worker.closing_sessions[0].handle.id().clone();
    worker.poll_closes_with(|_| {
        Err(BackendError::new(
            ErrorCode::Busy,
            "observation lock contention",
        ))
    });
    assert_eq!(worker.closing_sessions[0].handle.id(), &original);
    assert!(result.lock().unwrap().is_none());
    completion
        .complete(Ok(CommandResult::Applied { revision: 0 }))
        .unwrap();
    worker.poll_closes();
    assert_eq!(*result.lock().unwrap(), Some(Ok(())));
    assert_eq!(transport.commands.lock().unwrap().len(), 1);
}

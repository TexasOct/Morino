//! Pure original-handle fixtures: no daemon, socket, PTY or native window.
use octarium_api::{
    Backend, BackendError, BackendId, Cancellation, Capabilities, Query, QueryResult, RequestId,
    SnapshotSubscription, Wake,
    identity::{PreparationToken, ResourceKey},
    requests::{Completion, RequestQueue, RequestReceiver},
};
use octarium_domain::{SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId};

use octarium_ui_sessions::controller::closing::CloseAuthority;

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
        file_creates: files::create::Owner::default(),
        project_roots: mpsc::sync_channel(1).1,
        creation_intents: mpsc::sync_channel(1).1,
        creations: Default::default(),
        renames: Default::default(),
        session_renames: Default::default(),
        session_closes: Default::default(),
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
        files_registration: octarium_ui_files::browser::workspace::register(),
        git: GitReader::start().unwrap(),
        git_status_cache: Default::default(),
        files_tree_cache: Default::default(),
        files_incarnation: 0,
        files_admission_error: None,
        projected_rows: 0,
        tasks: tasks::TaskRunner::default(),
        task_outcomes: Arc::default(),
        prewarm: Default::default(),
        prewarm_window_ready: Arc::default(),
        pending_editor: None,
        pending_preferences: None,
        git_probe: Default::default(),
    }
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
        worker.session_closes.register(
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
            prewarm_window_ready: Arc::default(),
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
            git_submit: octarium_ui_git::view::git::unavailable_submit(),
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
        self.worker.session_closes.pending_count()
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
                prewarm_window_ready: Arc::default(),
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
                git_submit: octarium_ui_git::view::git::unavailable_submit(),
                registry_refreshes: Default::default(),
                file_creates: files::create::Owner::default(),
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

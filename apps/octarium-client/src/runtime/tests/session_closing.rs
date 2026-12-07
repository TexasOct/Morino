//! Pure original-handle fixtures: no daemon, socket, PTY or native window.
use octarium_api::{
    Backend, BackendError, BackendId, Cancellation, Capabilities, ErrorCode, Query, QueryResult,
    RequestId, SnapshotSubscription, Wake,
    identity::{PreparationToken, ResourceKey},
    requests::{Completion, RequestQueue, RequestReceiver},
};
use octarium_domain::{SessionId, settings::locale::SupportedLocale, workspace::WorkspaceId};
use octarium_ui_sessions::controller::closing::CloseAuthority;

use crate::runtime::*;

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
    let env = octarium_ui_runtime::feature::RuntimeEnv {
        request: Arc::new(AtomicU64::new(1)),
        stop: Arc::new(AtomicBool::new(false)),
        worker_notify: Arc::default(),
        ui_wake: Arc::default(),
        client_directory: std::path::PathBuf::new(),
    };
    let (_, workspace_runtime) = WorkspaceRuntime::install(&env, Default::default());
    Worker {
        backend: BackendOwner::new(
            crate::management::LocalProfile::attach(std::path::PathBuf::new()),
            std::path::PathBuf::new(),
        ),
        daemons: daemons::DaemonPool::default(),
        actions: Arc::default(),
        latest: Arc::default(),
        ui_wake: env.ui_wake,
        request: env.request,
        stop: env.stop,
        observation: None,
        observation_incarnation: 0,
        has_observed_content: false,
        model: Snapshot::connecting(1),
        reconnect: ReconnectState::default(),
        retained_service: None,
        retain_content: false,
        pane_intents: mpsc::sync_channel(1).1,
        project_roots: mpsc::sync_channel(1).1,
        workspace_runtime: Some(workspace_runtime),
        workspace_lanes: Arc::default(),
        locale: Arc::new(Mutex::new(SupportedLocale::default())),
        locale_applied: SupportedLocale::default(),
        presentation: Arc::default(),
        tasks: tasks::TaskRunner::default(),
        task_outcomes: Arc::default(),
        prewarm: Default::default(),
        prewarm_window_ready: Arc::default(),
    }
}

pub(crate) struct Harness {
    pub(crate) connection: Connection,
    worker: Worker,
    files: octarium_ui_files::runtime::FilesHandle<RemoteWorkspace>,
    sessions: octarium_ui_sessions::runtime::SessionsHandle,
}

impl Harness {
    pub(crate) fn new(transport: &Arc<Transport>) -> Self {
        let mut worker = worker();
        let (panes, pane_intents) = mpsc::sync_channel(16);
        worker.pane_intents = pane_intents;
        let worker_notify = Arc::new(tokio::sync::Notify::new());
        let ui_wake = worker.latest.lock().unwrap().model_wake.clone();
        worker.ui_wake = ui_wake.clone();
        let env = octarium_ui_runtime::feature::RuntimeEnv {
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            worker_notify: worker_notify.clone(),
            ui_wake,
            client_directory: std::path::PathBuf::new(),
        };
        let mut feature_handles = octarium_ui_runtime::feature::FeatureHandles::default();
        worker.with_workspace_runtime(|_, ws| {
            octarium_ui_files::runtime::install::<RemoteWorkspace, _>(
                &env,
                &mut feature_handles,
                ws.features_mut(),
                crate::preferences::ClientDraftPersistenceHost,
            );
            octarium_ui_sessions::runtime::install::<RemoteWorkspace>(
                &env,
                &mut feature_handles,
                ws.features_mut(),
                crate::async_runtime::runtime().clone(),
                None,
            );
        });
        let files = feature_handles
            .get::<octarium_ui_files::runtime::FilesHandle<RemoteWorkspace>>()
            .expect("files feature installed")
            .clone();
        let sessions = feature_handles
            .get::<octarium_ui_sessions::runtime::SessionsHandle>()
            .expect("sessions feature installed")
            .clone();
        sessions.register_close_authority_for_test(
            1,
            CloseAuthority {
                workspace: key().workspace,
                service: transport.identity(),
                backend: transport.clone(),
                owner: None,
            },
        );
        let connection = Connection {
            prewarm_window_ready: Arc::default(),
            worker_notify,
            actions: worker.actions.clone(),
            latest: worker.latest.clone(),
            request: worker.request.clone(),
            stop: worker.stop.clone(),
            presentation: worker.presentation.clone(),
            locale: worker.locale.clone(),
            panes,
            features: Arc::new(feature_handles),
            registry_refreshes: Default::default(),
            projects: mpsc::sync_channel(1).0,
            workspace_lanes: worker.workspace_lanes.clone(),
        };
        Self {
            connection,
            worker,
            files,
            sessions,
        }
    }

    pub(crate) fn pump(&mut self) {
        self.worker.pane_commands();
        self.worker.poll_features();
    }

    pub(crate) fn pending_closes(&self) -> usize {
        self.sessions.pending_closes_for_test()
    }

    pub(crate) fn add_editor(&self, editor: octarium_ui_files::editor::Editor) {
        self.files.insert_editor_for_test(key().workspace, editor);
    }

    pub(crate) fn detach(&mut self) -> Connection {
        std::mem::replace(
            &mut self.connection,
            Connection {
                prewarm_window_ready: Arc::default(),
                worker_notify: Arc::default(),
                actions: Arc::default(),
                latest: Arc::default(),
                request: Arc::new(AtomicU64::new(1)),
                stop: Arc::new(AtomicBool::new(false)),
                presentation: Arc::default(),
                locale: Arc::default(),
                panes: mpsc::sync_channel(1).0,
                features: Arc::default(),
                registry_refreshes: Default::default(),
                projects: mpsc::sync_channel(1).0,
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

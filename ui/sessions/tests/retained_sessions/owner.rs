use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use octarium_api::{BackendId, Capabilities, CommandResult, WorkspaceKey};
use octarium_domain::{
    RuntimeState, SessionId, SessionSummary,
    workspace::{WorkspaceDefinition, WorkspaceId},
};
use octarium_service::{LocalBackend, LocalBackendConfig, LocalBackendWorker, allocate_service_id};
use octarium_sessions::service::RuntimeService;
use octarium_sessions::service::WorkerSpawner;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;
use octarium_store::{
    files::{FileServiceAdapter, WorkspaceService},
    persistence::{DraftStore, UiMetadataStore},
    workspaces::WorkspaceRegistryAdapter,
};

#[derive(Default)]
struct Trace {
    starts: usize,
    commands: Vec<serde_json::Value>,
}
pub struct Runtime(Arc<Mutex<Trace>>);
impl RuntimeAdapter for Runtime {
    fn status(&self, _: &SessionId) -> octarium_agent_protocol::AgentStatus {
        octarium_agent_protocol::AgentStatus::NotRunning
    }
    fn start(
        &mut self,
        _request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        self.0.lock().unwrap().starts += 1;
        panic!("opening a fresh retained view must not start a runtime")
    }
    fn send(
        &mut self,
        _: &SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, octarium_agent_protocol::AgentCommandError> {
        self.0
            .lock()
            .unwrap()
            .commands
            .push(octarium_pi::agent::commands::encode_intent(command)?);
        panic!("no-prompt retained view must not dispatch transport commands")
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), octarium_agent_protocol::AgentCommandError> {
        panic!("no extension request was issued")
    }
    fn stop(&mut self, _: &SessionId, _: Duration) -> octarium_agent_protocol::AgentStopOutcome {
        panic!("no runtime was attached")
    }
    fn poll(&mut self) -> Vec<octarium_agent_protocol::AgentEnvelope> {
        vec![]
    }
}

pub struct Fixture {
    pub backend: LocalBackend,
    pub worker: LocalBackendWorker<Runtime>,
    pub workspace: WorkspaceKey,
    pub session: SessionId,
    trace: Arc<Mutex<Trace>>,
    root: PathBuf,
    _directory: tempfile::TempDir,
}
impl Fixture {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let sessions = directory.path().join("sessions");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        let metadata = UiMetadataStore::new(directory.path().join("metadata.json"));
        let drafts = DraftStore::for_metadata_path(metadata.path());
        let backend_id = BackendId::parse("public-feature-owner").unwrap();
        let registry = WorkspaceRegistryAdapter::migrate_and_open(
            &metadata,
            &drafts,
            "feature",
            backend_id.clone(),
        )
        .unwrap();
        let CommandResult::ProjectRegistered(project) = registry
            .register_project(root.clone(), "Feature".into(), None)
            .unwrap()
        else {
            panic!("actual project registration")
        };
        let workspace_id = WorkspaceId::parse("feature").unwrap();
        registry
            .register_workspace(WorkspaceDefinition {
                id: workspace_id.clone(),
                project_id: project.id.clone(),
                checkout: None,
                name: "Feature".into(),
                session_ids: vec![],
            })
            .unwrap();
        let workspace = WorkspaceKey {
            backend: backend_id.clone(),
            workspace: workspace_id,
        };
        let trace = Arc::new(Mutex::new(Trace::default()));
        let runtime = RuntimeService::with_catalog_runtime(
            allocate_service_id(backend_id.clone()),
            Runtime(trace.clone()),
            WorkerSpawner::threaded(),
            sessions,
            std::sync::Arc::new(octarium_pi::agent::catalog::PiCatalog::default()),
        );
        let files = FileServiceAdapter::new(
            WorkspaceService::for_workspace(project.id.as_path(), workspace.workspace.clone())
                .unwrap(),
            workspace.clone(),
        );
        let (backend, worker) = LocalBackend::new(
            LocalBackendConfig {
                backend_id,
                workspace: workspace.clone(),
                capabilities: Capabilities {
                    sessions: true,
                    settings: true,
                    extensions: true,
                    files: true,
                    file_save: true,
                    workspace_registry: true,
                    request_capacity: std::num::NonZeroUsize::new(256).unwrap(),
                    subscription_capacity: std::num::NonZeroUsize::new(256).unwrap(),
                    lifetime: octarium_api::LocalLifetimePolicy::desktop(),
                },
                offline_reader: Arc::new(|_| {
                    serde_json::from_value(serde_json::json!({"models":[],"capabilities":[],"default":{"model":null,"thinking":null}})).map_err(|e| e.to_string())
                }),
            },
            runtime,
            files,
            registry,
        );
        Self {
            backend,
            worker,
            workspace,
            session: SessionId::new("feature-session"),
            trace,
            root,
            _directory: directory,
        }
    }
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.session.clone(),
            session_file: None,
            workspace_root: self.root.clone(),
            name: None,
            first_message: None,
            name_display: None,
            last_activity: 0,
            runtime_state: RuntimeState::Dormant,
            unread_activity: false,
        }
    }
    pub fn starts(&self) -> usize {
        self.trace.lock().unwrap().starts
    }
    pub fn commands_empty(&self) -> bool {
        self.trace.lock().unwrap().commands.is_empty()
    }
}

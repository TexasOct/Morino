//! Headless harness the host unit tests drive.
//!
//! [`Runtime`] is the deterministic [`RuntimeAdapter`] the cases drive and
//! [`stores`] builds the isolated split store they start from. The terminal tree
//! keeps its own copy; each crate owns the fixtures its cases read.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use octarium_api::WorkspaceKey;
use octarium_sync::PoisonExt;

use crate::RuntimeDependencies;
use crate::domain::SessionId;
use crate::domain::workspace::ProjectId;
use crate::domain::workspace::ProjectMetadata;
use crate::domain::workspace::WorkspaceDefinition;
use crate::domain::workspace::WorkspaceId;
use crate::persistence::DraftStore;
use crate::persistence::UiMetadataStore;
use crate::persistence::UiStateV3;
use crate::persistence::paths_for_metadata_store;
use crate::pi::process::RuntimeEvent;
use crate::pi::process::RuntimeEventKind;
use crate::pi::protocol::DecodedRecord;
use crate::pi::protocol::PiEvent;
use crate::pi::protocol::RpcResponse;
use crate::runtime::RuntimeCommandError;
use crate::runtime::RuntimeStatus;
use crate::runtime::RuntimeStopOutcome;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

pub(crate) fn native_identity(
    request: &octarium_agent_protocol::AgentLaunchRequest,
) -> octarium_agent_protocol::NativeSessionIdentity {
    octarium_agent_protocol::NativeSessionIdentity::new(
        request.session.clone(),
        request.resume.clone().unwrap_or_else(|| {
            octarium_agent_protocol::NativeSessionRef::opaque("fixture", &request.session.0)
        }),
    )
}

#[derive(Default)]
pub(crate) struct Trace {
    pub(crate) events: VecDeque<RuntimeEvent>,
    pub(crate) commands: Vec<(SessionId, String, serde_json::Value)>,
    pub(crate) starts: Vec<(SessionId, PathBuf, PathBuf)>,
    pub(crate) stops: Vec<(SessionId, Duration)>,
    pub(crate) running: HashMap<SessionId, u64>,
    pub(crate) hold_commands: bool,
    pub(crate) stop_behavior: u8,
    pub(crate) hold_history: bool,
    pub(crate) held_history: VecDeque<RuntimeEvent>,
    pub(crate) history_reply: Option<serde_json::Value>,
    pub(crate) status_override: Option<RuntimeStatus>,
    pub(crate) status_reads: usize,
    pub(crate) next_generation: Option<u64>,
    pub(crate) native_file: Option<PathBuf>,
}

pub(crate) struct Runtime {
    pub(crate) trace: Arc<Mutex<Trace>>,
    pub(crate) stop_entered: Option<mpsc::SyncSender<SessionId>>,
    pub(crate) stop_gate: Option<mpsc::Receiver<()>>,
}

impl octarium_agent_protocol::QueueCustody for Runtime {
    fn reserve(&mut self, id: &SessionId, generation: u64) -> bool {
        // events/held_history are owned queues, not projections of running;
        // stop does not erase them and poll drains original frames unchanged.
        self.trace.lock_or_recover().running.get(id) == Some(&generation)
    }
    fn drained(&mut self, _: &SessionId, _: u64) -> bool {
        false // This fixture supplies no physical producer join/drain proof.
    }
    fn release(&mut self, _: &SessionId, _: u64) {}
}

impl RuntimeAdapter for Runtime {
    fn queue_custody(&mut self) -> Option<&mut dyn octarium_agent_protocol::QueueCustody> {
        Some(self)
    }
    fn status(&self, id: &SessionId) -> RuntimeStatus {
        {
            let mut trace = self.trace.lock_or_recover();
            if let Some(status) = trace.status_override {
                trace.status_reads += 1;
                return status;
            }
        }
        self.trace.lock_or_recover().running.get(id).map_or(
            RuntimeStatus::NotRunning,
            |generation| RuntimeStatus::Running {
                generation: *generation,
            },
        )
    }
    fn start(
        &mut self,
        request: octarium_agent_protocol::AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, octarium_agent_protocol::AgentStartError>
    {
        let mut native = native_identity(&request);
        if let Some(path) = &self.trace.lock_or_recover().native_file {
            native.locator = octarium_agent_protocol::NativeSessionRef::file(path);
        }
        let id = request.session;
        let root = request.workspace.as_path();
        let sessions = request
            .storage_root
            .as_deref()
            .expect("fixture storage authority");
        let mut trace = self.trace.lock_or_recover();
        trace
            .starts
            .push((id.clone(), root.to_owned(), sessions.to_owned()));
        let generation = trace.next_generation.take().unwrap_or(41);
        trace.running.insert(id, generation);
        Ok(octarium_agent_protocol::AgentStartResult::new(
            generation, native,
        ))
    }
    fn send(
        &mut self,
        id: &SessionId,
        command: octarium_agent_protocol::SessionIntent,
    ) -> Result<octarium_agent_protocol::Receipt, RuntimeCommandError> {
        let command = crate::pi::agent::commands::encode_intent(command)?;

        let mut trace = self.trace.lock_or_recover();
        let request = format!("settled-{}", trace.commands.len() + 1);
        let kind = command["type"].as_str().unwrap().to_owned();
        trace.commands.push((id.clone(), request.clone(), command));
        if !trace.hold_commands {
            let data = match kind.as_str() {
                "get_state" => {
                    serde_json::json!({"sessionId": id.0, "model":{"provider":"isolated","id":"model","name":"Injected","reasoning":false},"thinkingLevel":"off"})
                }
                "get_entries" => trace
                    .history_reply
                    .clone()
                    .unwrap_or_else(|| serde_json::json!({"entries":[]})),
                "get_available_thinking_levels" => serde_json::json!({"levels":["off"]}),
                "get_available_models" => serde_json::json!({"models":[]}),
                _ => serde_json::json!({}),
            };
            let generation = trace.running[id];
            let raw = serde_json::json!({"type":"response","id":request,"command":kind,"success":true,"data":data});
            let response = RuntimeEvent {
                observation: octarium_agent_protocol::AgentObservation::synthetic(),
                session_id: id.clone(),
                generation,
                kind: RuntimeEventKind::Record(DecodedRecord::Response(RpcResponse {
                    id: Some(request.clone()),
                    command: Some(kind.clone()),
                    success: true,
                    data: Some(data),
                    error: None,
                    raw,
                })),
            };
            if kind == "get_entries" && trace.hold_history {
                trace.held_history.push_back(response);
            } else {
                trace.events.push_back(response);
            }
            if kind == "prompt" {
                trace
                    .events
                    .push_back(event(id, generation, PiEvent::AgentStart));
            }
        }
        Ok(octarium_agent_protocol::Receipt::new(request))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: octarium_agent_protocol::ExtensionReply,
    ) -> Result<(), RuntimeCommandError> {
        Ok(())
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> RuntimeStopOutcome {
        self.trace
            .lock_or_recover()
            .stops
            .push((id.clone(), timeout));
        if let Some(entered) = &self.stop_entered {
            entered.send(id.clone()).unwrap();
        }
        if let Some(gate) = &self.stop_gate {
            let _ = gate.recv_timeout(Duration::from_millis(600));
        }
        let mut trace = self.trace.lock_or_recover();
        let generation = trace.running[id];
        match trace.stop_behavior {
            1 => RuntimeStopOutcome::Stopped {
                session_id: SessionId("foreign-stop".into()),
                generation,
                code: Some(0),
            },
            2 => RuntimeStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            },
            3 => RuntimeStopOutcome::TimedOut {
                session_id: id.clone(),
                generation,
            },
            _ => {
                trace.running.remove(id);
                RuntimeStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation,
                    code: Some(0),
                }
            }
        }
    }
    fn poll(&mut self) -> Vec<crate::runtime::RuntimeEvent> {
        let events: Vec<crate::pi::process::RuntimeEvent> =
            self.trace.lock_or_recover().events.drain(..).collect();
        events.into_iter().map(Into::into).collect()
    }
}

pub(crate) fn event(id: &SessionId, generation: u64, kind: PiEvent) -> RuntimeEvent {
    RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: id.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(kind))),
    }
}

pub(crate) fn reader() -> octarium_agent_protocol::ModelCatalogReader {
    Arc::new(|_| {
        serde_json::from_value(serde_json::json!({"models":[{"provider":"isolated","id":"model","name":"Injected","reasoning":false}],"capabilities":[],"default":{"model":{"provider":"isolated","modelId":"model"},"thinking":"off"}})).map_err(|error| error.to_string())
    })
}

pub(crate) struct Stores {
    pub(crate) directory: tempfile::TempDir,
    pub(crate) store: UiMetadataStore,
    pub(crate) drafts: DraftStore,
    pub(crate) root: PathBuf,
    pub(crate) workspace: WorkspaceKey,
    pub(crate) rollback: Vec<u8>,
}

pub(crate) fn stores() -> Stores {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("settled-workspace").unwrap();
    let mut state = UiStateV3::default();
    state.project_order.push(project.clone());
    state.workspace_order.push(workspace.clone());
    state.snapshots.insert(
        workspace.clone(),
        crate::workspaces::dock::WorkspaceSnapshot::for_workspace(workspace.clone(), &root),
    );
    state.projects.insert(
        project.clone(),
        ProjectMetadata {
            id: project.clone(),
            display_name: "Settled".into(),
            description: None,
        },
    );
    state.workspaces.insert(
        workspace.clone(),
        WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project,
            checkout: None,
            name: "Settled".into(),
            session_ids: vec![],
        },
    );
    let store = UiMetadataStore::new(directory.path().join("metadata.json"));
    store.save(&state).unwrap();
    let rollback = std::fs::read(store.path()).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let adopted = crate::activate(&paths_for_metadata_store(&store), &store, &drafts).unwrap();
    Stores {
        directory,
        store,
        drafts,
        root,
        workspace: WorkspaceKey {
            backend: adopted.backend_id,
            workspace,
        },
        rollback,
    }
}

// Deliberate Pi-backed adapter fixtures; never compiled into Backend production.
impl Default for RuntimeDependencies {
    fn default() -> Self {
        Self::from_registration(octarium_pi::test_support::registration()).unwrap()
    }
}
impl RuntimeDependencies {
    pub(crate) fn new<F>(factory: F, reader: octarium_agent_protocol::ModelCatalogReader) -> Self
    where
        F: Fn() -> Box<dyn octarium_agent_protocol::AgentRuntimeHost> + Send + Sync + 'static,
    {
        Self::from_catalog(
            factory,
            Arc::new(octarium_pi::agent::catalog::PiCatalog::with_model_reader(
                reader,
            )),
        )
        .with_profile(Arc::new(octarium_pi::test_support::FixtureProfile))
    }
}

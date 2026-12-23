//! Headless harness shared by the state machine's unit tests.
//!
//! [`Runtime`] is the deterministic [`RuntimeAdapter`] the cases drive and
//! [`stores`] builds the isolated split store they start from. The host and
//! terminal trees keep their own copies.

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use octarium_agent_protocol::{
    AgentLaunchRequest, AgentObservation, AgentRuntimeHost, AgentStartError, AgentStartResult,
    AvailableModel, ExtensionReply, ModelCatalogReader, NativeSessionIdentity, NativeSessionRef,
    QueueCustody, Receipt, SessionIntent, SessionSelection,
};
use octarium_api::{WorkspaceKey, identity::BackendId};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceDefinition, WorkspaceId},
};
use octarium_pi::{
    self as pi,
    process::{RuntimeEvent, RuntimeEventKind},
    protocol::{DecodedRecord, PiEvent, RpcResponse},
};
use octarium_sync::PoisonExt;
use serde_json::Value;

use crate::{
    persistence::{SplitStorePaths, initialize_generation},
    runtime::{AgentCommandError, AgentEnvelope, AgentStatus, AgentStopOutcome},
    workspaces::WorkspaceRegistryAdapter,
};

pub(crate) fn native_identity(request: &AgentLaunchRequest) -> NativeSessionIdentity {
    NativeSessionIdentity::new(
        request.session.clone(),
        request
            .resume
            .clone()
            .unwrap_or_else(|| NativeSessionRef::opaque("fixture", &request.session.0)),
    )
}

#[derive(Default)]
pub(crate) struct Trace {
    pub(crate) events: VecDeque<RuntimeEvent>,
    pub(crate) commands: Vec<(SessionId, String, Value)>,
    pub(crate) starts: Vec<(SessionId, PathBuf, PathBuf)>,
    pub(crate) stops: Vec<(SessionId, Duration)>,
    pub(crate) running: HashMap<SessionId, u64>,
    pub(crate) hold_commands: bool,
    pub(crate) stop_behavior: u8,
    pub(crate) hold_history: bool,
    pub(crate) held_history: VecDeque<RuntimeEvent>,
    pub(crate) history_reply: Option<Value>,
    pub(crate) status_override: Option<AgentStatus>,
    pub(crate) status_reads: usize,
    pub(crate) next_generation: Option<u64>,
    pub(crate) native_file: Option<PathBuf>,
}

pub(crate) struct Runtime {
    pub(crate) trace: Arc<Mutex<Trace>>,
    pub(crate) stop_entered: Option<mpsc::SyncSender<SessionId>>,
    pub(crate) stop_gate: Option<mpsc::Receiver<()>>,
}

impl QueueCustody for Runtime {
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

impl AgentRuntimeHost for Runtime {
    fn queue_custody(&mut self) -> Option<&mut dyn QueueCustody> {
        Some(self)
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        {
            let mut trace = self.trace.lock_or_recover();
            if let Some(status) = trace.status_override {
                trace.status_reads += 1;
                return status;
            }
        }
        self.trace
            .lock_or_recover()
            .running
            .get(id)
            .map_or(AgentStatus::NotRunning, |generation| AgentStatus::Running {
                generation: *generation,
            })
    }
    fn start(&mut self, request: AgentLaunchRequest) -> Result<AgentStartResult, AgentStartError> {
        let mut native = native_identity(&request);
        if let Some(path) = &self.trace.lock_or_recover().native_file {
            native.locator = NativeSessionRef::file(path);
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
        Ok(AgentStartResult::new(generation, native))
    }
    fn send(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let command = pi::agent::commands::encode_intent(command)?;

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
                observation: AgentObservation::synthetic(),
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
        Ok(Receipt::new(request))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Ok(())
    }
    fn stop(&mut self, id: &SessionId, timeout: Duration) -> AgentStopOutcome {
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
            1 => AgentStopOutcome::Stopped {
                session_id: SessionId("foreign-stop".into()),
                generation,
                code: Some(0),
            },
            2 => AgentStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            },
            3 => AgentStopOutcome::TimedOut {
                session_id: id.clone(),
                generation,
            },
            _ => {
                trace.running.remove(id);
                AgentStopOutcome::Stopped {
                    session_id: id.clone(),
                    generation,
                    code: Some(0),
                }
            }
        }
    }
    fn poll(&mut self) -> Vec<AgentEnvelope> {
        let events: Vec<RuntimeEvent> = self.trace.lock_or_recover().events.drain(..).collect();
        events.into_iter().map(Into::into).collect()
    }
}

pub(crate) fn event(id: &SessionId, generation: u64, kind: PiEvent) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: id.clone(),
        generation,
        kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(kind))),
    }
}

pub(crate) fn reader() -> ModelCatalogReader {
    Arc::new(|_| {
        serde_json::from_value(serde_json::json!({"models":[{"provider":"isolated","id":"model","name":"Injected","reasoning":false}],"capabilities":[],"default":{"model":{"provider":"isolated","modelId":"model"},"thinking":"off"}})).map_err(|error| error.to_string())
    })
}

pub(crate) struct Stores {
    pub(crate) directory: tempfile::TempDir,
    pub(crate) paths: SplitStorePaths,
    pub(crate) root: PathBuf,
    pub(crate) workspace: WorkspaceKey,
}

pub(crate) fn stores() -> Stores {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let project = ProjectId::from_persisted_path(&root).unwrap();
    let workspace = WorkspaceId::parse("settled-workspace").unwrap();
    let paths = SplitStorePaths::new(directory.path());
    let backend_id = allocate_backend_id();
    let generation = allocate_generation();
    initialize_generation(&paths, generation.clone(), backend_id.clone()).unwrap();
    let registry =
        WorkspaceRegistryAdapter::open_published(paths.clone(), generation, backend_id.clone())
            .unwrap();
    registry
        .register_project(root.clone(), "Settled".into(), None)
        .unwrap();
    registry
        .register_workspace(WorkspaceDefinition {
            id: workspace.clone(),
            project_id: project,
            checkout: None,
            name: "Settled".into(),
            session_ids: vec![],
        })
        .unwrap();
    Stores {
        directory,
        paths,
        root,
        workspace: WorkspaceKey {
            backend: backend_id,
            workspace,
        },
    }
}

/// A fresh generation name; the migration refuses an existing generation, so a
/// collision can never overwrite a published pair.
fn allocate_generation() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tick = COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("gen-fixture-{tick:x}")
}

/// A stable local backend identity for first activation.
fn allocate_backend_id() -> BackendId {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tick = COUNTER.fetch_add(1, Ordering::SeqCst);
    BackendId::parse(format!("local-fixture-{tick:x}")).expect("generated backend identity")
}

/// Records dropped by the bounded, non-blocking log sink (lock contention or a
/// full queue), as opposed to records removed by a semantic filter.
pub(crate) fn log_sink_dropped(health: &Value) -> u64 {
    let files = &health["files_json"];
    health["control_dropped"].as_u64().unwrap_or(0)
        + files["contention_dropped"].as_u64().unwrap_or(0)
        + files["queue_dropped"]
            .as_array()
            .map(|levels| levels.iter().filter_map(Value::as_u64).sum())
            .unwrap_or(0)
}

/// Semantic settings fixtures; Pi decoding stays behind the implementation.
pub(crate) fn decode_agent_model(value: Value) -> Result<AvailableModel, String> {
    pi::protocol::decode_model(value).map(Into::into)
}
pub(crate) fn decode_agent_selection(value: Value) -> Result<SessionSelection, String> {
    pi::protocol::decode_selection(value).map(Into::into)
}

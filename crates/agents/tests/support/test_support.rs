//! Deterministic agent fakes shared by this crate's tests and by the backend
//! owner test, which composes them through `LocalBackendOwner`.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use octarium_agent_protocol::{
    AgentCapabilities, AgentCatalog, AgentCatalogError, AgentCommandError, AgentEnvelope,
    AgentFactory, AgentIdentity, AgentKey, AgentLaunchRequest, AgentProfile, AgentRegistration,
    AgentRegistry, AgentRuntimeHost, AgentStartError, AgentStatus, AgentStopOutcome,
    AvailableModel, Capability, CapturedHistory, ExtensionReply, ModelCapabilities, ModelCatalog,
    ModelDefaults, NativeSessionIdentity, NativeSessionRef, Receipt, SavedHistory, SavedOpening,
    SavedSession, SessionIntent, SubagentAction, SubagentObserver, ThinkingLevel,
};
use octarium_api::{CommandResult, WorkspaceKey};
use octarium_domain::{
    SessionId, SessionSummary,
    session::history::HistoryBatch,
    workspace::{ProjectId, WorkspaceDefinition, WorkspaceId},
};
use octarium_store::{
    persistence::{DraftStore, SplitStorePaths, UiMetadataStore},
    workspaces::WorkspaceRegistryAdapter,
};
use octarium_sync::PoisonExt;

#[derive(Default)]
pub struct Trace {
    pub launches: Mutex<Vec<(String, AgentLaunchRequest)>>,
    pub validated: Mutex<Vec<(String, SessionId)>>,
    pub discoveries: Mutex<Vec<(String, PathBuf)>>,
    pub catalog_reads: AtomicUsize,
    pub history_reads: Mutex<Vec<(String, NativeSessionIdentity)>>,
    pub native: Mutex<Option<NativeSessionIdentity>>,
    pub before_ready: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub stops: AtomicUsize,
    pub discovery_gate: Mutex<Option<Arc<DiscoveryGate>>>,
}

#[derive(Default)]
pub struct DiscoveryGate {
    state: Mutex<(usize, bool, bool)>,
    ready: Condvar,
}

impl DiscoveryGate {
    /// Block until both registered agents have entered discovery. A sequential
    /// implementation releases the first waiter by timeout and leaves
    /// `overlapped` false.
    pub fn pass(&self) {
        let mut state = self.state.lock_or_recover();
        state.0 += 1;
        if state.0 >= 2 {
            if !state.1 {
                state.2 = true;
            }
            self.ready.notify_all();
            return;
        }
        let (mut state, timeout) = self
            .ready
            .wait_timeout_while(state, Duration::from_secs(5), |state| !state.2 && !state.1)
            .unwrap();
        if timeout.timed_out() && !state.2 {
            state.1 = true;
            self.ready.notify_all();
        }
    }

    pub fn overlapped(&self) -> bool {
        self.state.lock_or_recover().2
    }
}
pub struct Fake {
    pub key: &'static str,
    pub saved: Vec<SessionId>,
    pub trace: Arc<Trace>,
}
impl AgentProfile for Fake {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new(self.key),
            display_name: self.key.into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::OfflineModelCatalog)
            .with(Capability::ThinkingLevels)
    }
}
impl AgentFactory for Fake {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(Host {
            key: self.key,
            trace: self.trace.clone(),
            running: HashMap::new(),
        })
    }
}
impl AgentCatalog for Fake {
    fn open_history_pages(
        &self,
        _: &Path,
        identity: &NativeSessionIdentity,
        _: octarium_agent_protocol::HistoryOpenLimits,
    ) -> Result<
        Box<dyn octarium_agent_protocol::HistoryPageSource>,
        octarium_agent_protocol::HistoryPageError,
    > {
        self.trace
            .history_reads
            .lock_or_recover()
            .push((self.key.into(), identity.clone()));
        struct Empty;
        impl octarium_agent_protocol::HistoryPageSource for Empty {
            fn read(
                &mut self,
                _: Option<&octarium_agent_protocol::HistoryContinuation>,
                _: octarium_agent_protocol::HistoryPageLimits,
            ) -> Result<
                octarium_agent_protocol::HistoryPage,
                octarium_agent_protocol::HistoryPageError,
            > {
                Ok(octarium_agent_protocol::HistoryPage::new(
                    Vec::new(),
                    None,
                    0,
                    0,
                ))
            }
        }
        Ok(Box::new(Empty))
    }
    fn source_identity(
        &self,
        prefix: &[u8],
    ) -> Result<octarium_agent_protocol::catalog::SavedSourceIdentity, AgentCatalogError> {
        if prefix != self.key.as_bytes() {
            return Err(AgentCatalogError::Unsupported);
        }
        Ok(octarium_agent_protocol::catalog::SavedSourceIdentity {
            session: SessionId::new("prefix"),
            workspace: PathBuf::from("/captured"),
            format_version: Some(1),
        })
    }
    fn source_identity_for(
        &self,
        expected: &SessionId,
        prefix: &[u8],
    ) -> Result<octarium_agent_protocol::catalog::SavedSourceIdentity, AgentCatalogError> {
        let mut decoded = self.source_identity(prefix)?;
        decoded.session = expected.clone();
        Ok(decoded)
    }
    fn storage_root(&self, root: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(root.join(self.key))
    }
    fn saved_sessions(
        &self,
        root: &Path,
        storage: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        self.trace
            .discoveries
            .lock_or_recover()
            .push((self.key.into(), storage.into()));
        let gate = self.trace.discovery_gate.lock_or_recover().clone();
        if let Some(gate) = gate {
            gate.pass();
        }
        Ok(self
            .saved
            .iter()
            .map(|id| SavedSession {
                summary: summary(id, root),
                native: NativeSessionRef::opaque(self.key, &id.0),
                binding: None,
            })
            .collect())
    }
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        self.trace.catalog_reads.fetch_add(1, Ordering::SeqCst);
        let model = AvailableModel {
            provider: self.key.into(),
            id: format!("{}-model", self.key),
            name: self.key.into(),
            reasoning: true,
            metadata: Default::default(),
        };
        let thinking = if self.key == "first" {
            ThinkingLevel::Low
        } else {
            ThinkingLevel::High
        };
        Ok(ModelCatalog {
            capabilities: vec![ModelCapabilities {
                model: model.identity(),
                levels: vec![ThinkingLevel::Off, thinking.clone()],
                default_thinking: thinking.clone(),
                continuation_thinking: thinking.clone(),
                virtual_model: false,
            }],
            default: ModelDefaults {
                model: Some(model.identity()),
                thinking: Some(thinking),
            },
            models: vec![model],
            session_options: Vec::new(),
        })
    }
    fn open_saved(
        &self,
        _: &Path,
        id: &SessionId,
        native: &NativeSessionRef,
    ) -> Result<SavedOpening, AgentCatalogError> {
        Ok(SavedOpening {
            session: id.clone(),
            native: native.clone(),
            binding: None,
            history: SavedHistory {
                batch: HistoryBatch {
                    entries: vec![],
                    leaf_id: None,
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                },
                selection: Default::default(),
                observation: Default::default(),
            },
        })
    }
    fn read_captured(
        &self,
        _: &Path,
        _: &SessionId,
        _: &NativeSessionRef,
        _: &[u8],
    ) -> Result<CapturedHistory, AgentCatalogError> {
        Err(AgentCatalogError::Unsupported)
    }
}
struct Host {
    key: &'static str,
    trace: Arc<Trace>,
    running: HashMap<SessionId, u64>,
}
impl AgentRuntimeHost for Host {
    fn status(&self, id: &SessionId) -> AgentStatus {
        self.running
            .get(id)
            .map_or(AgentStatus::NotRunning, |generation| AgentStatus::Running {
                generation: *generation,
            })
    }
    fn start(
        &mut self,
        request: AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, AgentStartError> {
        let native = self
            .trace
            .native
            .lock_or_recover()
            .clone()
            .unwrap_or_else(|| native_identity(&request));
        if let Some(before_ready) = self.trace.before_ready.lock_or_recover().take() {
            before_ready();
        }
        self.running.insert(request.session.clone(), 1);
        self.trace
            .launches
            .lock_or_recover()
            .push((self.key.into(), request));
        Ok(octarium_agent_protocol::AgentStartResult::new(1, native))
    }
    fn send(&mut self, _: &SessionId, _: SessionIntent) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new(self.key))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Ok(())
    }
    fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
        self.trace.stops.fetch_add(1, Ordering::SeqCst);
        self.running.remove(id);
        AgentStopOutcome::NotRunning {
            session_id: id.clone(),
        }
    }
    fn poll(&mut self) -> Vec<AgentEnvelope> {
        vec![]
    }
    fn subagents(&mut self) -> Option<&mut dyn SubagentObserver> {
        Some(self)
    }
}
impl SubagentObserver for Host {
    fn validate(&mut self, id: &SessionId, _: &SubagentAction) -> Result<(), AgentCommandError> {
        self.trace
            .validated
            .lock_or_recover()
            .push((self.key.into(), id.clone()));
        Ok(())
    }
    fn discover(&mut self, _: &SessionId) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new(self.key))
    }
    fn refresh(&mut self, _: &SessionId) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new(self.key))
    }
    fn inspect(
        &mut self,
        _: &SessionId,
        _: octarium_domain::session::subagents::SubagentInspectionRequest,
    ) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new(self.key))
    }
    fn steer(
        &mut self,
        _: &SessionId,
        _: octarium_domain::session::subagents::observation::ObservationSteerRequest,
    ) -> Result<Receipt, AgentCommandError> {
        Ok(Receipt::new(self.key))
    }
}
fn summary(id: &SessionId, root: &Path) -> SessionSummary {
    SessionSummary {
        id: id.clone(),
        session_file: None,
        workspace_root: root.into(),
        name: None,
        name_display: None,
        first_message: None,
        last_activity: 0,
        runtime_state: Default::default(),
        unread_activity: false,
    }
}
pub fn registry(trace: &Arc<Trace>, saves: [&[&str]; 2]) -> AgentRegistry {
    let mut registry = AgentRegistry::new();
    for (key, saved) in ["first", "second"].into_iter().zip(saves) {
        let fake = Arc::new(Fake {
            key,
            saved: saved.iter().map(|id| SessionId::new(*id)).collect(),
            trace: trace.clone(),
        });
        registry
            .register(AgentRegistration::new(fake.clone(), fake.clone()).with_catalog(fake))
            .unwrap();
    }
    registry
}
pub struct Fixture {
    pub _dir: tempfile::TempDir,
    pub root: PathBuf,
    pub registry: WorkspaceRegistryAdapter,
    pub workspace: WorkspaceKey,
    pub project: ProjectId,
    pub paths: SplitStorePaths,
    pub store: UiMetadataStore,
    pub drafts: DraftStore,
}
fn native_identity(
    request: &octarium_agent_protocol::AgentLaunchRequest,
) -> octarium_agent_protocol::NativeSessionIdentity {
    octarium_agent_protocol::NativeSessionIdentity::new(
        request.session.clone(),
        request.resume.clone().unwrap_or_else(|| {
            octarium_agent_protocol::NativeSessionRef::opaque("fixture", &request.session.0)
        }),
    )
}

pub fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let store = UiMetadataStore::new(dir.path().join("metadata.json"));
    let drafts = DraftStore::for_metadata_path(store.path());
    let id = octarium_api::BackendId::parse("multi-agent").unwrap();
    let registry =
        WorkspaceRegistryAdapter::migrate_and_open(&store, &drafts, "agents", id.clone()).unwrap();
    let CommandResult::ProjectRegistered(project) = registry
        .register_project(root.clone(), "Project".into(), None)
        .unwrap()
    else {
        panic!("project")
    };
    let definition = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project.id.clone(),
        checkout: None,
        name: "Workspace".into(),
        session_ids: vec![],
    };
    registry.register_workspace(definition.clone()).unwrap();
    let paths = SplitStorePaths::new(dir.path());
    Fixture {
        _dir: dir,
        root,
        registry,
        workspace: WorkspaceKey {
            backend: id,
            workspace: definition.id,
        },
        project: project.id,
        paths,
        store,
        drafts,
    }
}

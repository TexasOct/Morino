//! End-to-end port proof through the real Owner and its shared ReservedRuntime.
//! No native codec, JSON frame, provider or process is used by this fake.
use octarium_agent_protocol::{
    AgentCapabilities, AgentCatalog, AgentCatalogError, AgentCommandError, AgentEnvelope,
    AgentEvent, AgentFactory, AgentIdentity, AgentKey, AgentLaunchRequest, AgentObservation,
    AgentProfile, AgentRegistration, AgentRegistry, AgentResponse, AgentRuntimeHost,
    AgentStartError, AgentStatus, AgentStopOutcome, AgentWake, Capability, CapturedHistory,
    ExtensionReply, ModelCatalog, NativeSessionRef, Receipt, RecordedSelection, ResponsePayload,
    SavedHistory, SavedOpening, SavedSession, SessionIntent, SessionSelection,
};
use octarium_domain::session::history::HistoryBatch;

use super::*;

struct MemoryCatalog;
impl AgentCatalog for MemoryCatalog {
    fn execution_source(
        &self,
        request: &AgentLaunchRequest,
    ) -> Result<Option<octarium_agent_protocol::catalog::ExecutionSource>, AgentCatalogError> {
        match &request.resume {
            Some(native) if native == &NativeSessionRef::opaque("memory", "one-shared-record") => {
                Ok(Some(
                    octarium_agent_protocol::catalog::ExecutionSource::Opaque {
                        namespace: "memory".into(),
                        key: "one-shared-record".into(),
                    },
                ))
            }
            None => Ok(None),
            _ => Err(AgentCatalogError::Unsupported),
        }
    }
    fn storage_root(&self, workspace: &Path) -> Result<PathBuf, AgentCatalogError> {
        Ok(workspace.join("memory-authority"))
    }
    fn saved_sessions(
        &self,
        workspace: &Path,
        _: &Path,
    ) -> Result<Vec<SavedSession>, AgentCatalogError> {
        Ok(vec![SavedSession {
            summary: crate::domain::SessionSummary {
                id: SessionId::new("record"),
                session_file: None,
                workspace_root: workspace.into(),
                name: None,
                first_message: None,
                name_display: None,
                last_activity: 0,
                runtime_state: crate::domain::RuntimeState::Dormant,
                unread_activity: false,
            },
            native: NativeSessionRef::opaque("memory", "one-shared-record"),
            binding: None,
        }])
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
                    leaf_id: Some("saved-leaf".into()),
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                },
                selection: RecordedSelection::default(),
                observation: Default::default(),
            },
        })
    }
    fn model_catalog(&self, _: &Path) -> Result<ModelCatalog, AgentCatalogError> {
        Ok(ModelCatalog {
            models: vec![],
            capabilities: vec![],
            default: Default::default(),
            session_options: Vec::new(),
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
#[derive(Default)]
struct Trace {
    starts: Vec<AgentLaunchRequest>,
    prompts: Vec<String>,
    stops: usize,
}
struct MemoryAgent(Arc<Mutex<Trace>>);
impl AgentProfile for MemoryAgent {
    fn identity(&self) -> AgentIdentity {
        AgentIdentity {
            key: AgentKey::new("memory"),
            display_name: "Memory".into(),
            version: Default::default(),
        }
    }
    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::none()
            .with(Capability::SavedHistory)
            .with(Capability::OfflineModelCatalog)
    }
}
impl AgentFactory for MemoryAgent {
    fn host(&self) -> Box<dyn AgentRuntimeHost> {
        Box::new(MemoryHost {
            trace: self.0.clone(),
            running: None,
            events: Default::default(),
            wake: None,
            receipt: 0,
            replied: false,
        })
    }
}
struct MemoryHost {
    trace: Arc<Mutex<Trace>>,
    running: Option<(SessionId, u64)>,
    events: std::collections::VecDeque<AgentEnvelope>,
    wake: Option<AgentWake>,
    receipt: u64,
    replied: bool,
}
impl AgentRuntimeHost for MemoryHost {
    fn set_event_ready_wake(&mut self, wake: Option<AgentWake>) {
        self.wake = wake;
    }
    fn status(&self, id: &SessionId) -> AgentStatus {
        match &self.running {
            Some((session, generation)) if session == id => AgentStatus::Running {
                generation: *generation,
            },
            _ => AgentStatus::NotRunning,
        }
    }
    fn start(
        &mut self,
        request: AgentLaunchRequest,
    ) -> Result<octarium_agent_protocol::AgentStartResult, AgentStartError> {
        let native = crate::test_support::native_identity(&request);
        self.running = Some((request.session.clone(), 1));
        self.trace.lock().unwrap().starts.push(request);
        Ok(octarium_agent_protocol::AgentStartResult::new(1, native))
    }
    fn send(
        &mut self,
        id: &SessionId,
        intent: SessionIntent,
    ) -> Result<Receipt, AgentCommandError> {
        let prompt = matches!(&intent, SessionIntent::Prompt { .. });
        let operation = intent.operation();
        self.receipt += 1;
        let receipt = format!("memory:{}", self.receipt);
        let payload = match intent {
            SessionIntent::ReadSelection => ResponsePayload::Selection(Ok(SessionSelection {
                session_id: id.0.clone(),
                session_name: Some("Memory title".into()),
                is_streaming: Some(false),
                is_compacting: Some(false),
                ..Default::default()
            })),
            SessionIntent::ReadHistory { .. } => {
                use octarium_domain::session::{
                    history::{EntryMeta, SessionEntry, SessionEntryKind},
                    message::{ContentBlock, MessageRole, NormalizedMessage},
                };
                let entries = if self.replied {
                    vec![SessionEntry {
                        meta: EntryMeta::new(
                            Some("reply".into()),
                            None,
                            None,
                            serde_json::Value::Null,
                        ),
                        kind: SessionEntryKind::Message(NormalizedMessage::new(
                            MessageRole::Assistant,
                            vec![ContentBlock::Text("neutral reply".into())],
                            Default::default(),
                        )),
                    }]
                } else {
                    vec![]
                };
                ResponsePayload::History(Some(HistoryBatch {
                    entries,
                    leaf_id: self.replied.then(|| "reply".into()),
                    usage: None,
                    hooks: vec![],
                    hook_retention: None,
                }))
            }
            SessionIntent::ReadModels => ResponsePayload::Models(Ok(vec![])),
            SessionIntent::ReadThinkingLevels => ResponsePayload::ThinkingLevels(Ok(vec![])),
            SessionIntent::Prompt { text, .. } => {
                self.trace.lock().unwrap().prompts.push(text);
                ResponsePayload::Prompt { queued: false }
            }
            SessionIntent::DiscoverCommands => ResponsePayload::Commands(Ok(Default::default())),
            _ => ResponsePayload::Ack,
        };
        self.events.push_back(AgentEnvelope {
            session_id: id.clone(),
            generation: 1,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Response(Box::new(AgentResponse {
                id: Some(receipt.clone()),
                command: Some(operation),
                success: true,
                error: None,
                payload,
                selection_metadata: None,
                output: None,
            })),
        });
        if prompt {
            self.replied = true;
            use octarium_domain::session::{
                event::SessionEvent,
                message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
            };
            for event in [
                SessionEvent::AgentStart,
                SessionEvent::MessageStart {
                    message: NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![],
                        Default::default(),
                    ),
                },
                SessionEvent::MessageUpdate {
                    delta: MessageDelta::Text {
                        index: 0,
                        delta: "neutral reply".into(),
                    },
                },
                SessionEvent::MessageEnd {
                    message: NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text("neutral reply".into())],
                        Default::default(),
                    ),
                },
                SessionEvent::AgentSettled,
            ] {
                self.events.push_back(AgentEnvelope {
                    session_id: id.clone(),
                    generation: 1,
                    observation: AgentObservation::synthetic(),
                    kind: AgentEvent::Session(event),
                });
            }
        }
        if let Some(wake) = &self.wake {
            wake();
        }
        Ok(Receipt(receipt))
    }
    fn extension_response_typed(
        &mut self,
        _: &SessionId,
        _: ExtensionReply,
    ) -> Result<(), AgentCommandError> {
        Err(AgentCommandError::InvalidCommand)
    }
    fn stop(&mut self, id: &SessionId, _: Duration) -> AgentStopOutcome {
        self.running = None;
        self.trace.lock().unwrap().stops += 1;
        AgentStopOutcome::Stopped {
            session_id: id.clone(),
            generation: 1,
            code: Some(0),
        }
    }
    fn poll(&mut self) -> Vec<AgentEnvelope> {
        self.events.drain(..).collect()
    }
}

fn wait<T: Clone>(
    request: octarium_api::RequestHandle<T>,
) -> Result<T, octarium_api::BackendError> {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => return result,
            Ok(RequestPoll::Pending) => {}
            Err(error) if error.code == octarium_api::ErrorCode::Busy => {}
            Err(error) => return Err(error),
        }
        assert!(Instant::now() < until, "original Backend request stalled");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn registered_non_pi_opaque_owner_flow_preserves_conflicts_and_releases_after_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = UiStateV3::default();
    let workspaces = ["memory-a", "memory-b"].map(|name| WorkspaceId::parse(name).unwrap());
    for id in &workspaces {
        let root = dir.path().join(id.as_str());
        std::fs::create_dir_all(&root).unwrap();
        let project = ProjectId::from_persisted_path(&root).unwrap();
        state.projects.insert(
            project.clone(),
            ProjectMetadata {
                id: project.clone(),
                display_name: id.as_str().into(),
                description: None,
            },
        );
        state.project_order.push(project.clone());
        state.workspaces.insert(
            id.clone(),
            WorkspaceDefinition {
                id: id.clone(),
                project_id: project,
                checkout: None,
                name: id.as_str().into(),
                session_ids: vec![],
            },
        );
        state.workspace_order.push(id.clone());
        state.snapshots.insert(
            id.clone(),
            crate::workspaces::dock::WorkspaceSnapshot::for_workspace(id.clone(), &root),
        );
    }
    let store = UiMetadataStore::new(dir.path().join("metadata.json"));
    store.save(&state).unwrap();
    let drafts = DraftStore::for_metadata_path(store.path());
    let trace = Arc::new(Mutex::new(Trace::default()));
    let agent = Arc::new(MemoryAgent(trace.clone()));
    let mut registry = AgentRegistry::new();
    registry
        .register(
            AgentRegistration::new(agent.clone(), agent).with_catalog(Arc::new(MemoryCatalog)),
        )
        .unwrap();
    let dependencies = RuntimeDependencies::from_registration(
        registry.registration(&AgentKey::new("memory")).unwrap(),
    )
    .unwrap();
    let mut owner = LocalBackendOwner::open(
        &store,
        &drafts,
        None,
        dependencies,
        NonZeroUsize::new(2).unwrap(),
    )
    .unwrap();
    let mut handles = vec![];
    let mut keys = vec![];
    for workspace in workspaces {
        let key = WorkspaceKey {
            backend: owner.backend_id().clone(),
            workspace,
        };
        let token = owner.acquire_workspace(key.clone()).unwrap();
        let (_, handle) = ready(&mut owner, &token);
        let session = octarium_api::SessionKey {
            workspace: key,
            session: SessionId::new("record"),
        };
        wait(
            handle
                .command(Command::OpenSession {
                    session: session.clone(),
                })
                .unwrap(),
        )
        .unwrap();
        handles.push(handle);
        keys.push(session);
    }
    assert_eq!(
        handles[0]
            .new_subagent_inspection(
                octarium_domain::session::subagents::SubagentInspectionTarget::Observation(serde_json::from_value(serde_json::json!({"ownerSessionUuid":"record","providerId":"memory","runId":"run","nodeId":"child","epoch":"epoch"})).unwrap()),
                10
            )
            .unwrap_err()
            .code,
        octarium_api::ErrorCode::Unsupported
    );
    // Explicit SavedFile cannot be adapted by this catalog and must not create a fresh record.
    let unsupported = wait(
        handles[0]
            .command(Command::OpenSessionAt {
                session: octarium_api::SessionKey {
                    session: SessionId::new("explicit-file"),
                    ..keys[0].clone()
                },
                source: octarium_api::commands::SessionOpenSource::SavedFile(
                    dir.path().join("not-supported"),
                ),
                workspace_root: dir.path().join("memory-a"),
            })
            .unwrap(),
    )
    .unwrap_err();
    assert_eq!(unsupported.code, octarium_api::ErrorCode::Unsupported);
    assert!(unsupported.detail.contains("unsupported"));
    assert!(trace.lock().unwrap().starts.is_empty());
    let prompt = |index: usize| Command::Prompt {
        session: keys[index].clone(),
        text: format!("prompt-{index}"),
        mode: octarium_api::commands::PromptMode::Prompt,
    };
    assert!(matches!(
        wait(handles[0].command(prompt(0)).unwrap()).unwrap(),
        CommandResult::Delivered(_)
    ));
    let failure = wait(handles[1].command(prompt(1)).unwrap()).unwrap_err();
    assert!(failure.detail.contains("reserved"), "{failure:?}");
    assert_eq!(
        trace.lock().unwrap().starts.len(),
        1,
        "conflicting opaque key cannot enter the adapter"
    );
    let until = Instant::now() + Duration::from_secs(3);
    let snapshot = loop {
        let snapshot = handles[0]
            .snapshot_subscribe(vec![], None)
            .unwrap()
            .snapshot;
        if snapshot.sessions.iter().any(|session| session.conversation.timeline.iter().any(|item| matches!(item,
            octarium_domain::session::conversation::TimelineItem::Message(message) | octarium_domain::session::conversation::TimelineItem::HistoryMessage(message) if message.plain_text() == "neutral reply"))) { break snapshot; }
        assert!(
            Instant::now() < until,
            "typed streamed reply never reached the public conversation snapshot"
        );
        thread::sleep(Duration::from_millis(2));
    };
    let session = snapshot
        .sessions
        .iter()
        .find(|session| session.summary.id == keys[0].session)
        .unwrap();
    assert!(session.conversation.timeline.iter().any(|item| matches!(item, octarium_domain::session::conversation::TimelineItem::Message(message) | octarium_domain::session::conversation::TimelineItem::HistoryMessage(message) if message.plain_text() == "neutral reply")), "typed streamed reply must reach the public conversation snapshot: {:?}", session.conversation.timeline);
    let lease = octarium_api::identity::RuntimeLease {
        service: handles[0].identity(),
        session: keys[0].clone(),
        generation: session.generation.unwrap(),
    };
    wait(
        handles[0]
            .command(Command::ReleaseSession { lease })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(trace.lock().unwrap().stops, 1);
    // Retrying the original second opening after physical cleanup reuses the same native key.
    assert!(matches!(
        wait(handles[1].command(prompt(1)).unwrap()).unwrap(),
        CommandResult::Delivered(_)
    ));
    assert_eq!(trace.lock().unwrap().starts.len(), 2);
    for request in &trace.lock().unwrap().starts {
        assert_eq!(
            request.resume,
            Some(NativeSessionRef::opaque("memory", "one-shared-record"))
        );
    }
    assert_eq!(trace.lock().unwrap().prompts, ["prompt-0", "prompt-1"]);
    let fresh = octarium_api::SessionKey {
        session: SessionId::new("explicit-file"),
        ..keys[0].clone()
    };
    wait(
        handles[0]
            .command(Command::OpenSessionAt {
                session: fresh.clone(),
                source: octarium_api::commands::SessionOpenSource::Pathless,
                workspace_root: dir.path().join("memory-a"),
            })
            .unwrap(),
    )
    .unwrap();
    wait(
        handles[0]
            .command(Command::Prompt {
                session: fresh.clone(),
                text: "explicit-fresh".into(),
                mode: octarium_api::commands::PromptMode::Prompt,
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(trace.lock().unwrap().starts.len(), 3);
    assert!(
        trace.lock().unwrap().starts[2].resume.is_none(),
        "only explicit Pathless authorizes fresh launch"
    );
    // Owner retirement fences admission and drains custody; it does not
    // implicitly release either of the two newly attached native sessions.
    for index in [1, 0] {
        let until = Instant::now() + Duration::from_secs(3);
        let lease = loop {
            let query = wait(
                handles[index]
                    .query(Query::Session {
                        session: if index == 0 {
                            fresh.clone()
                        } else {
                            keys[index].clone()
                        },
                    })
                    .unwrap(),
            )
            .unwrap();
            let QueryResult::Session(snapshot) = query else {
                panic!("expected the original session snapshot")
            };
            if !snapshot.settings.pending
                && snapshot.settings.operation.is_none()
                && snapshot.conversation.leaf_id.as_deref() == Some("reply")
                && snapshot.conversation.phase == octarium_domain::ConversationPhase::Settled
            {
                break octarium_api::identity::RuntimeLease {
                    service: handles[index].identity(),
                    session: snapshot.key.clone(),
                    generation: snapshot.generation.expect("retained attached generation"),
                };
            }
            assert!(
                Instant::now() < until,
                "attached synchronization stalled: {snapshot:?}"
            );
            thread::sleep(Duration::from_millis(2));
        };
        let released = wait(
            handles[index]
                .command(Command::ReleaseSession {
                    lease: lease.clone(),
                })
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(released, CommandResult::Released { lease: actual } if actual == lease));
    }
    assert_eq!(trace.lock().unwrap().stops, 3);
    owner.begin_shutdown(Duration::from_secs(2)).unwrap();
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match owner.poll_shutdown().unwrap() {
            OwnerShutdownPoll::Complete => break,
            OwnerShutdownPoll::Pending => {}
            OwnerShutdownPoll::Failed(error) => panic!("{error}"),
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(2));
    }
}
